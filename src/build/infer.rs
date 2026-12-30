//! Arguments inferred through message references.
//!
//! A referenced message is formatted with its caller's arguments, so in
//!
//! ```ftl
//! # $name (String)
//! greeting = Hello, { $name }!
//! welcome = { greeting } Welcome back.
//! ```
//!
//! the accessor of `welcome` has to take `$name` too, typed as in `greeting`.

use std::collections::HashMap;

use crate::build::r#gen::param_name;
use crate::build::typed::{Id, Message, RefKind, Step, VarType, Variable};
use crate::contract::split_reference;

/// Messages by `(message, attribute)`.
pub(crate) type ById<'b> = HashMap<(&'b str, Option<&'b str>), &'b Message>;

/// Index messages by id. The first occurrence wins, which is significant when
/// duplicate keys are allowed.
pub(crate) fn index(messages: &[Message]) -> ById<'_> {
    let mut by_id: ById = HashMap::with_capacity(messages.len());
    for m in messages {
        by_id.entry(m.id.key()).or_insert(m);
    }
    by_id
}

/// A message that is formatted with the arguments of one that references it.
struct Source<'b> {
    message: &'b Message,
    /// Whether its text is discarded: a positional argument of a term is
    /// resolved, but never used. Its variables still have to be passed.
    discarded: bool,
}

/// The messages `msg` references, directly or through other messages, in
/// reference order and without `msg` itself. References that don't resolve are
/// left out, as are those made inside a term, which has its own arguments; the
/// [`Resolver`](crate::contract::Resolver) checks both.
fn sources<'b>(msg: &'b Message, by_id: &ById<'b>) -> Vec<Source<'b>> {
    fn visit<'b>(steps: &[Step], discarded: bool, by_id: &ById<'b>, found: &mut Vec<Source<'b>>) {
        for step in steps {
            match step {
                Step::Message(reference) => {
                    let Some(&message) = by_id.get(&split_reference(reference)) else {
                        continue;
                    };
                    match found.iter_mut().find(|s| s.message.id == message.id) {
                        // Now it's used too, and so is what it references.
                        Some(known) if known.discarded && !discarded => known.discarded = false,
                        Some(_) => continue,
                        None => found.push(Source { message, discarded }),
                    }
                    visit(&message.steps, discarded, by_id, found);
                }
                Step::Term {
                    positional, named, ..
                } => {
                    visit(positional, true, by_id, found);
                    for (_, argument) in named {
                        visit(argument, discarded, by_id, found);
                    }
                }
                Step::Function {
                    positional, named, ..
                } => {
                    visit(positional, discarded, by_id, found);
                    visit(named, discarded, by_id, found);
                }
                Step::Select { selector, variants } => {
                    visit(selector, discarded, by_id, found);
                    for variant in variants {
                        visit(variant, discarded, by_id, found);
                    }
                }
                Step::Variable { .. } | Step::Text => {}
            }
        }
    }
    // `msg` is there from the start, so a cycle doesn't add it.
    let mut found = vec![Source {
        message: msg,
        discarded: false,
    }];
    visit(&msg.steps, false, by_id, &mut found);
    found.remove(0);
    found
}

/// The messages in [`sources`].
pub(crate) fn referenced_messages<'b>(msg: &'b Message, by_id: &ById<'b>) -> Vec<&'b Message> {
    let found = sources(msg, by_id);
    found.into_iter().map(|source| source.message).collect()
}

/// Append to each message's variables the ones that only the messages it
/// references use. A message's own variables, and so the accessors that don't
/// need inference, are left as they are.
///
/// Returns, by message, a description of each inferred variable that can't be
/// one argument: the referenced messages disagree on its type, one of them has
/// it as an `(Element)` gap, or its parameter name is already taken.
pub(crate) fn infer_arguments(messages: &mut [Message]) -> HashMap<Id, Vec<String>> {
    let mut conflicts: HashMap<Id, Vec<String>> = HashMap::new();
    let mut inferred: Vec<(usize, Vec<Variable>)> = Vec::new();

    // Most messages reference no other, and need no work.
    let references = |m: &Message| m.pattern_refs.iter().any(|r| r.kind == RefKind::Message);
    if !messages.iter().any(references) {
        return conflicts;
    }

    let by_id = index(messages);
    for (idx, msg) in messages.iter().enumerate().filter(|(_, m)| references(m)) {
        // Only the first definition of a duplicated key is generated.
        if !std::ptr::eq(by_id[&msg.id.key()], msg) {
            continue;
        }
        let sources = sources(msg, &by_id);
        let mut clashes = Vec::new();
        // Each inferred variable, with the source that decided its type.
        let mut vars: Vec<(&Variable, &Source)> = Vec::new();
        for source in &sources {
            for var in &source.message.variables {
                // Covers its `(Element)` variables too: they are gaps, never
                // passed, so they can't double as arguments.
                if msg.uses_variable(&var.id) {
                    continue;
                }
                let Some(known) = vars.iter_mut().find(|(v, _)| v.id == var.id) else {
                    vars.push((var, source));
                    continue;
                };
                let (known_var, decided_by) = *known;
                // A discarded use doesn't need a type.
                if source.discarded || var.typ == VarType::Any {
                    if decided_by.discarded && !source.discarded {
                        *known = (var, source);
                    }
                } else if decided_by.discarded || known_var.typ == VarType::Any {
                    *known = (var, source);
                } else if var.typ != known_var.typ {
                    clashes.push(format!(
                        "${} is ({:?}) in {} but ({:?}) in {}",
                        var.id,
                        known_var.typ,
                        decided_by.message.describe(),
                        var.typ,
                        source.message.describe(),
                    ));
                }
            }
        }

        for (i, (var, source)) in vars.iter().enumerate() {
            // Passing the variable would fill the gap with text.
            let gap = sources
                .iter()
                .find(|s| !s.discarded && s.message.has_gap(&var.id));
            if let Some(gap) = gap {
                clashes.push(format!(
                    "${} is (Element) in {} but an argument in {}",
                    var.id,
                    gap.message.describe(),
                    source.message.describe(),
                ));
            }
            // `$user-name` and `$user_name` are one Rust name.
            let name = param_name(var);
            let own = msg.variables.iter().map(|v| (v, msg));
            let before = vars[..i].iter().map(|(v, source)| (*v, source.message));
            let taken = own.chain(before).find(|(v, _)| param_name(v) == name);
            if let Some((other, other_source)) = taken {
                clashes.push(format!(
                    "${} in {} and ${} in {} both become the parameter `{name}`",
                    other.id,
                    other_source.describe(),
                    var.id,
                    source.message.describe(),
                ));
            }
        }

        if !clashes.is_empty() {
            conflicts.insert(msg.id.clone(), clashes);
        }
        if !vars.is_empty() {
            inferred.push((idx, vars.into_iter().map(|(v, _)| v.clone()).collect()));
        }
    }

    for (idx, vars) in inferred {
        messages[idx].variables.extend(vars);
    }
    conflicts
}

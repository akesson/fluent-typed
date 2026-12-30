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

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::build::r#gen::param_name;
use crate::build::typed::{Id, Message, Ref, RefKind, Step, VarType, Variable};
use crate::contract::{RefGraph, Resolver, split_reference};
use crate::ftl_refs::refs_and_selectors;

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

/// The patterns of one locale, for the [`Resolver`]: collected while parsing,
/// so following them needs no second parse.
pub(crate) struct Patterns<'b> {
    messages: &'b [Message],
    pub(crate) by_id: ById<'b>,
    /// See [`LangBundle::term_steps`](crate::build::LangBundle).
    term_steps: &'b HashMap<String, Vec<Step>>,
}

impl<'b> Patterns<'b> {
    pub(crate) fn new(messages: &'b [Message], term_steps: &'b HashMap<String, Vec<Step>>) -> Self {
        Self {
            messages,
            by_id: index(messages),
            term_steps,
        }
    }
}

impl RefGraph for Patterns<'_> {
    fn message_steps(&self, message: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>> {
        let m = self.by_id.get(&(message, attribute))?;
        Some(Cow::Borrowed(m.steps.as_slice()))
    }

    fn message_exists(&self, message: &str) -> bool {
        // Only asked when a reference doesn't resolve, so a scan is fine.
        self.messages.iter().any(|m| m.id.message == message)
    }

    fn term_steps(&self, name: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>> {
        let steps = match attribute {
            Some(a) => self.term_steps.get(&format!("{name}.{a}"))?,
            None => self.term_steps.get(name)?,
        };
        Some(Cow::Borrowed(steps.as_slice()))
    }
}

/// The messages `msg` references, directly or through other messages, in
/// reference order and without `msg` itself. References that don't resolve are
/// left out, as are those made inside a term, which has its own arguments; the
/// [`Resolver`] checks both.
pub(crate) fn referenced_messages<'b>(msg: &'b Message, by_id: &ById<'b>) -> Vec<&'b Message> {
    fn visit<'b>(
        msg: &'b Message,
        by_id: &ById<'b>,
        seen: &mut HashSet<&'b Id>,
        found: &mut Vec<&'b Message>,
    ) {
        for r in msg
            .pattern_refs
            .iter()
            .filter(|r| r.kind == RefKind::Message)
        {
            if let Some(&target) = by_id.get(&split_reference(&r.name))
                && seen.insert(&target.id)
            {
                found.push(target);
                visit(target, by_id, seen, found);
            }
        }
    }
    let mut found = Vec::new();
    visit(msg, by_id, &mut HashSet::from([&msg.id]), &mut found);
    found
}

/// The ids of the `generated` messages whose text `msg` shows in any of
/// `locales`: those it references, directly or through terms and messages that
/// aren't generated. What a generated one references in turn is up to that one.
pub(crate) fn shown_messages<'b>(
    msg: &Message,
    locales: &'b [Patterns<'b>],
    generated: &HashSet<&Id>,
) -> HashSet<&'b Id> {
    let mut shown = HashSet::new();
    for patterns in locales {
        let Some(translation) = patterns.by_id.get(&msg.id.key()) else {
            continue;
        };
        let mut seen: HashSet<Ref> = HashSet::new();
        let mut todo = translation.pattern_refs.clone();
        while let Some(reference) = todo.pop() {
            if !seen.insert(reference.clone()) {
                continue;
            }
            let key = split_reference(&reference.name);
            match reference.kind {
                RefKind::Message => match patterns.by_id.get(&key) {
                    Some(m) if m.id == msg.id => {}
                    Some(m) if generated.contains(&m.id) => {
                        shown.insert(&m.id);
                    }
                    Some(m) => todo.extend(m.pattern_refs.iter().cloned()),
                    None => {}
                },
                RefKind::Term | RefKind::TermAttribute => {
                    if let Some(steps) = patterns.term_steps.get(&reference.name) {
                        todo.extend(refs_and_selectors(steps).0);
                    }
                }
                RefKind::Variable | RefKind::Function => {}
            }
        }
    }
    shown
}

/// Append to each message's variables the ones that only the messages it
/// references use. A message's own variables, and so the accessors that don't
/// need inference, are left as they are.
///
/// Returns, by message, a description of each inferred variable that can't be
/// one argument: the referenced messages disagree on its type, one of them has
/// it as an `(Element)` gap, or its parameter name is already taken.
pub(crate) fn infer_arguments(
    messages: &mut [Message],
    term_steps: &HashMap<String, Vec<Step>>,
) -> HashMap<Id, Vec<String>> {
    let mut conflicts: HashMap<Id, Vec<String>> = HashMap::new();
    let mut inferred: Vec<(usize, Vec<Variable>)> = Vec::new();

    // Most messages reference no other, and need no work.
    let references = |m: &Message| m.pattern_refs.iter().any(|r| r.kind == RefKind::Message);
    if !messages.iter().any(references) {
        return conflicts;
    }

    let patterns = Patterns::new(messages, term_steps);
    let by_id = &patterns.by_id;
    let mut resolver = Resolver::new(&patterns);
    for (idx, msg) in messages.iter().enumerate().filter(|(_, m)| references(m)) {
        // Only the first definition of a duplicated key is generated.
        if !std::ptr::eq(by_id[&msg.id.key()], msg) {
            continue;
        }
        let sources = referenced_messages(msg, by_id);
        // Text that is only passed to a term which ignores it is discarded. Its
        // variables have to be passed, but can't be misused.
        let uses = resolver.uses(&msg.id.message, msg.id.attribute.as_deref(), &msg.steps);
        let is_used = |source: &Message, name: &str| {
            uses.iter().any(|u| {
                u.used.is_some()
                    && u.variable == name
                    && split_reference(&u.owner) == source.id.key()
            })
        };
        let mut clashes = Vec::new();
        // Each inferred variable, with the source that decided its type.
        let mut vars: Vec<(&Variable, &Message)> = Vec::new();
        for &source in &sources {
            for var in &source.variables {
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
                let was_used = is_used(decided_by, &var.id);
                if !is_used(source, &var.id) {
                    continue;
                } else if !was_used || known_var.typ == VarType::Any {
                    *known = (var, source);
                } else if var.typ == VarType::Any {
                    continue;
                } else if var.typ != known_var.typ {
                    clashes.push(format!(
                        "${} is ({:?}) in {} but ({:?}) in {}",
                        var.id,
                        known_var.typ,
                        decided_by.describe(),
                        var.typ,
                        source.describe(),
                    ));
                }
            }
        }

        for (i, (var, source)) in vars.iter().enumerate() {
            // Passing the variable would fill the gap with text.
            let gap = sources
                .iter()
                .find(|m| m.has_gap(&var.id) && is_used(m, &var.id));
            if let Some(gap) = gap {
                clashes.push(format!(
                    "${} is (Element) in {} but an argument in {}",
                    var.id,
                    gap.describe(),
                    source.describe(),
                ));
            }
            // `$user-name` and `$user_name` are one Rust name.
            let name = param_name(var);
            let own = msg.variables.iter().map(|v| (v, msg));
            let taken = own
                .chain(vars[..i].iter().copied())
                .find(|(v, _)| param_name(v) == name);
            if let Some((other, other_source)) = taken {
                clashes.push(format!(
                    "${} in {} and ${} in {} both become the parameter `{name}`",
                    other.id,
                    other_source.describe(),
                    var.id,
                    source.describe(),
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

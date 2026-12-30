use std::collections::HashSet;

use std::borrow::Cow;

use crate::build::LangBundle;
use crate::build::infer::{ById, index};
use crate::build::typed::{
    ElementKind, Id, Message, RefKind, VarType, is_number_key, is_plural_category,
};
use crate::contract::{ArgumentUse, RefGraph, Resolver, render_elements, split_reference};
use crate::ftl_refs::{
    RefsIncompat, Route, Selector, Step, Usage, Use, check_refs, refs_and_selectors,
};

/// The build's [`RefGraph`] for one locale: the references collected while
/// parsing, so the check needs no second parse.
struct BuildGraph<'b> {
    lang: &'b LangBundle,
    by_id: ById<'b>,
}

impl<'b> BuildGraph<'b> {
    fn new(lang: &'b LangBundle) -> Self {
        Self {
            lang,
            by_id: index(&lang.messages),
        }
    }
}

impl RefGraph for BuildGraph<'_> {
    fn message_steps(&self, message: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>> {
        let m = self.by_id.get(&(message, attribute))?;
        Some(Cow::Borrowed(m.steps.as_slice()))
    }

    fn message_exists(&self, message: &str) -> bool {
        // Only asked when a reference doesn't resolve, so a scan is fine.
        self.lang.messages.iter().any(|m| m.id.message == message)
    }

    fn term_steps(&self, name: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>> {
        let steps = match attribute {
            Some(a) => self.lang.term_steps.get(&format!("{name}.{a}"))?,
            None => self.lang.term_steps.get(name)?,
        };
        Some(Cow::Borrowed(steps.as_slice()))
    }
}

/// A message's contract in the form [`check_refs`] takes: its argument names,
/// which of those are `(Bool)`, and its `(Element)` marker sequence.
struct Contract<'m> {
    vars: Vec<&'m str>,
    bool_vars: Vec<&'m str>,
    elements: Vec<(&'m str, RefKind)>,
}

impl<'m> Contract<'m> {
    fn of(msg: &'m Message) -> Self {
        Self {
            vars: msg.variables.iter().map(|v| v.id.as_str()).collect(),
            bool_vars: msg
                .variables
                .iter()
                .filter(|v| v.typ == VarType::Bool)
                .map(|v| v.id.as_str())
                .collect(),
            elements: msg
                .elements
                .iter()
                .map(|e| {
                    let kind = match e.kind {
                        ElementKind::Variable => RefKind::Variable,
                        ElementKind::Term => RefKind::Term,
                    };
                    (e.name.as_str(), kind)
                })
                .collect(),
        }
    }

    /// Check `other`'s pattern against this contract. The check is
    /// comment-independent: it uses `pattern_refs`, the raw `$variable`/`-term`
    /// references, never per-locale comment annotations. It is [`check_refs`],
    /// the same check `validate_ftl` applies to external translations at
    /// runtime, so the two can never drift apart.
    fn check(&self, other: &Message) -> Result<(), Vec<RefsIncompat>> {
        check_refs(
            &self.vars,
            &self.bool_vars,
            &self.elements,
            &other.pattern_refs,
            &other.selectors,
        )
    }
}

/// The result of comparing every locale against the default-locale contract.
#[derive(Debug)]
pub struct Analyzed {
    /// The message ids that will be generated: defined in the default locale,
    /// present in every other locale, and structurally compatible everywhere.
    pub common: HashSet<Id>,
    /// Human-readable warnings for messages that could *not* be generated.
    /// Each starts with the `file:line` to fix. Sorted for determinism.
    pub warnings: Vec<String>,
}

impl Analyzed {
    /// Analyze the locales against `default`, the default-language bundle.
    ///
    /// The default locale defines each message's contract (its variables and
    /// `(Element)` layout). A message is generated only when every other locale
    /// defines it too, with a structurally compatible pattern.
    pub fn from(langs: &[LangBundle], default: &LangBundle) -> Self {
        // Every locale with its messages indexed by id, so the per-message
        // checks below are hash lookups rather than linear scans — keeping the
        // whole analysis O(messages · locales).
        let graphs: Vec<BuildGraph> = langs.iter().map(BuildGraph::new).collect();
        let others: Vec<&BuildGraph> = graphs
            .iter()
            .filter(|g| g.lang.language_id != default.language_id)
            .collect();

        let default_by_id = index(&default.messages);
        let mut common = HashSet::new();
        let mut warnings = Vec::new();

        for msg in &default.messages {
            let id = &msg.id;
            // Only the first definition of a duplicated key is generated.
            if !std::ptr::eq(default_by_id[&id.key()], msg) {
                continue;
            }
            let contract = Contract::of(msg);
            let mut missing_in: Vec<&str> = Vec::new();
            let mut compatible = true;

            for graph in &others {
                let lang = graph.lang.language_id.as_str();
                let Some(translation) = graph.by_id.get(&id.key()) else {
                    missing_in.push(lang);
                    continue;
                };
                if let Err(incompatibilities) = contract.check(translation) {
                    compatible = false;
                    let at = msg.location();
                    for incompatibility in incompatibilities {
                        warnings.push(format!(
                            "{}:{}: {id} is not generated — the '{lang}' translation {}",
                            translation.file,
                            translation.line,
                            describe(&incompatibility, &at),
                        ));
                    }
                }
            }

            if !missing_in.is_empty() {
                warnings.push(format!(
                    "{}:{}: {id} is not generated — it is missing from locale(s): {}",
                    msg.file,
                    msg.line,
                    missing_in.join(", "),
                ));
            } else if compatible {
                let problems = match default.arg_conflicts.get(id) {
                    Some(conflicts) => vec![format!(
                        "{}: {id} is not generated — the messages it references \
                         can't share its arguments: {}",
                        msg.location(),
                        conflicts.join("; "),
                    )],
                    None => unresolved_references(msg, &contract, &graphs, default, &default_by_id),
                };
                if problems.is_empty() {
                    common.insert(id.clone());
                }
                warnings.extend(problems);
            }
        }

        warnings.extend(orphan_warnings(&others, default));
        warnings.sort();

        Self { common, warnings }
    }
}

/// Why a translation doesn't fit its contract, as the end of a sentence that
/// starts with "the 'fr' translation". `at` is where the contract is defined.
fn describe(incompatibility: &RefsIncompat, at: &str) -> String {
    match incompatibility {
        RefsIncompat::UnknownVariable { variable } => format!(
            "uses ${variable}, which the default locale's message ({at}) doesn't have, \
             so the accessor never passes it"
        ),
        RefsIncompat::ElementMismatch { expected, found } => format!(
            "has the (Element) markers [{}], but the default locale's message ({at}) has \
             [{}] in that order",
            render_elements(found).join(", "),
            render_elements(expected).join(", "),
        ),
        RefsIncompat::BoolSelectorMismatch { variable, found } => format!(
            "selects on the Boolean ${variable} with the keys [{}] — expected [true] and \
             [false]",
            found.join(", "),
        ),
        RefsIncompat::BoolReferenceOutsideSelector { variable } => format!(
            "uses the Boolean ${variable} outside a [true]/[false] selector, where it would \
             render as the text \"true\" or \"false\""
        ),
    }
}

/// Check, in every locale, that everything `msg`'s pattern references
/// resolves — the same check [`validate_ftl`](crate::validate_ftl) runs on
/// external translations — and fits the types and `(Element)` gaps of the
/// default locale (`default_by_id`). Returns one warning per locale with a problem,
/// starting with that locale's `file:line` and naming every problem found.
fn unresolved_references(
    msg: &Message,
    contract: &Contract,
    graphs: &[BuildGraph],
    default: &LangBundle,
    default_by_id: &ById,
) -> Vec<String> {
    let id = &msg.id;

    let mut warnings = Vec::new();
    for graph in graphs {
        let Some(translation) = graph.by_id.get(&id.key()) else {
            continue; // missing messages are reported by the caller
        };
        let mut resolver = Resolver::new(graph);
        let uses = resolver.check(
            &id.message,
            id.attribute.as_deref(),
            &translation.steps,
            // `(Element)` variables aren't among these: they are never passed.
            &contract.vars,
            &contract.bool_vars,
        );
        let clashes = argument_clashes(msg, &uses, graph, default, default_by_id);
        let violations = resolver.into_violations();
        if violations.is_empty() {
            if !clashes.is_empty() {
                warnings.push(format!(
                    "{}: {id} is not generated — the '{}' translation can't use its \
                     arguments: {}",
                    translation.location(),
                    graph.lang.language_id,
                    clashes.join("; "),
                ));
            }
            continue;
        }
        let violations: Vec<String> = violations.iter().map(ToString::to_string).collect();
        warnings.push(format!(
            "{}:{}: {id} is not generated — the '{}' translation would fail to format: {}",
            translation.file,
            translation.line,
            graph.lang.language_id,
            violations.join("; "),
        ));
    }
    warnings
}

/// Where the inferred arguments of `msg` don't fit what one locale's
/// translation (`graph`) does with them, in `uses`. `infer_arguments` compared
/// the messages the default locale's message references; this covers every
/// pattern that sees the arguments, in any locale.
///
/// The message's own variables are left out, as in `infer_arguments`. Boolean
/// arguments are checked by the [`Resolver`], which knows their type too.
fn argument_clashes(
    msg: &Message,
    uses: &[ArgumentUse],
    graph: &BuildGraph,
    default: &LangBundle,
    default_by_id: &ById,
) -> Vec<String> {
    let mut clashes = Vec::new();
    for used in uses {
        let Some(how) = &used.used else {
            continue; // discarded, so it can't show a wrong text
        };
        let Some(arg) = msg.variables.iter().find(|v| v.id == used.variable) else {
            continue;
        };
        if msg.uses_variable(&arg.id) {
            continue;
        }
        // The default locale decides the types and gaps, if it has the message.
        let key = split_reference(&used.owner);
        let source = default_by_id.get(&key);
        let needed = source.and_then(|s| s.variables.iter().find(|v| v.id == arg.id));
        // The strings the default locale itself selects by there.
        let selectors: Vec<Selector> = match (source, used.owner.strip_prefix('-')) {
            (Some(source), _) => source.selectors.clone(),
            (None, Some(term)) => default
                .term_steps
                .get(term)
                .map(|steps| refs_and_selectors(steps).1)
                .unwrap_or_default(),
            (None, None) => vec![],
        };
        let words: Vec<&str> = selectors
            .iter()
            .filter(|s| s.variable == arg.id)
            .flat_map(|s| s.keys.iter().map(String::as_str))
            .collect();
        let owner = match graph.by_id.get(&key) {
            Some(message) => message.describe(),
            None => format!("term '{}'", used.owner),
        };

        let clash = if let Some(source) = source
            && source.has_gap(&arg.id)
        {
            format!(
                "${} is (Element) in {} but an argument of {}",
                arg.id,
                source.describe(),
                msg.describe(),
            )
        } else if let (Some(source), Some(needed)) = (source, needed)
            && needed.typ != VarType::Any
            && needed.typ != arg.typ
        {
            let typ = match arg.typ {
                VarType::Any => "untyped".to_string(),
                typ => format!("({typ:?})"),
            };
            format!(
                "${} is ({:?}) in {} but {typ} in {}",
                arg.id,
                needed.typ,
                source.describe(),
                msg.describe(),
            )
        } else if let Some(misuse) = misuse(arg.typ, how, &words) {
            format!(
                "${} {misuse} in {owner} but is ({:?}) in {}",
                arg.id,
                arg.typ,
                msg.describe(),
            )
        } else {
            continue;
        };
        if !clashes.contains(&clash) {
            clashes.push(clash);
        }
    }
    clashes
}

/// How `used` misuses an argument of the type `typ`, giving a wrong text but
/// no error: `NUMBER()` shows a string as `NUMBER()`, and a selector always
/// picks its default if the argument can't match another key.
///
/// A plural category such as `[few]` is taken to mean a number, unless it's one
/// of the `words` a string argument is known to be.
fn misuse(typ: VarType, used: &Use, words: &[&str]) -> Option<&'static str> {
    // Whether the value is a number there, if that's known.
    let is_number = match (used.route, typ) {
        (_, VarType::Bool) => return None,
        (Route::Direct, VarType::Any) => return None,
        (Route::Direct, VarType::Number) => true,
        (Route::Direct, VarType::String) | (Route::AsText | Route::InText, _) => false,
    };
    let matches = |key: &str| match (used.route, typ) {
        (Route::Direct, VarType::Number) => is_number_key(key),
        (Route::Direct, _) => {
            !is_number_key(key) || (is_plural_category(key) && words.contains(&key))
        }
        // It's text, so a plural category is a word like any other, but a
        // number is neither.
        (Route::AsText, VarType::Number) | (Route::InText, _) => false,
        (Route::AsText, _) => !is_number_key(key) || is_plural_category(key),
    };
    let fits = match &used.usage {
        Usage::Text => true,
        Usage::Number => is_number,
        // With only a default, no distinction is meant. Of two variants with
        // the same key, the first is picked.
        Usage::Selector { keys, default } => {
            keys.len() == 1
                || keys
                    .iter()
                    .enumerate()
                    .any(|(i, key)| i != *default && matches(key) && !keys[..i].contains(key))
        }
    };
    if fits {
        return None;
    }
    Some(match (used.route, is_number) {
        (Route::Direct, true) => "selects by text",
        (Route::Direct, false) => "is used as a number",
        _ => "is passed on as text that can't be used that way",
    })
}

/// Warn about messages that exist in non-default locales but are absent from
/// the default locale — they have no contract, so no accessor is generated.
fn orphan_warnings(others: &[&BuildGraph], default: &LangBundle) -> Vec<String> {
    let default_ids: HashSet<&Id> = default.messages.iter().map(|m| &m.id).collect();
    others
        .iter()
        .flat_map(|graph| &graph.lang.messages)
        .filter(|msg| !default_ids.contains(&msg.id))
        .map(|msg| {
            format!(
                "{}:{}: {} is not generated — it is missing from the default locale '{}'",
                msg.file, msg.line, msg.id, default.language_id,
            )
        })
        .collect()
}

/// Structural errors in default-locale Boolean contracts. These must fail the
/// build at every lint level: generated accessors would otherwise return
/// silently wrong output.
pub(crate) fn default_contract_errors(default: &LangBundle) -> Vec<String> {
    let mut errors = Vec::new();

    for msg in &default.messages {
        let Err(incompatibilities) = Contract::of(msg).check(msg) else {
            continue;
        };
        for incompatibility in incompatibilities {
            match incompatibility {
                RefsIncompat::BoolSelectorMismatch { variable, found } => errors.push(format!(
                    "{}:{}: Boolean selector ${variable} in {} has keys [{}] — expected [true] and [false]",
                    msg.file,
                    msg.line,
                    msg.id,
                    found.join(", "),
                )),
                RefsIncompat::BoolReferenceOutsideSelector { variable } => errors.push(format!(
                    "{}:{}: Boolean variable ${variable} in {} is referenced outside a [true]/[false] selector",
                    msg.file, msg.line, msg.id,
                )),
                // A message checked against its own parsed contract cannot
                // have unknown variables or mismatched element markers.
                RefsIncompat::UnknownVariable { .. } | RefsIncompat::ElementMismatch { .. } => {}
            }
        }
    }

    errors.sort();
    errors
}

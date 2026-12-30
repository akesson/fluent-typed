use std::collections::HashSet;

use crate::build::LangBundle;
use crate::build::infer::{ById, Patterns};
use crate::build::typed::{
    ElementKind, Id, Message, RefKind, VarType, is_number_key, is_plural_category,
};
use crate::contract::{ArgumentUse, Resolver, render_elements, split_reference};
use crate::ftl_refs::{RefsIncompat, Route, Usage, Use, check_refs};

/// One locale and its indexed patterns.
struct Locale<'b> {
    lang: &'b LangBundle,
    patterns: Patterns<'b>,
}

impl<'b> Locale<'b> {
    fn new(lang: &'b LangBundle) -> Self {
        Self {
            lang,
            patterns: Patterns::new(&lang.messages, &lang.term_steps),
        }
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
        let locales: Vec<Locale> = langs.iter().map(Locale::new).collect();
        let others: Vec<&Locale> = locales
            .iter()
            .filter(|g| g.lang.language_id != default.language_id)
            .collect();

        let default_patterns = Patterns::new(&default.messages, &default.term_steps);
        let mut common = HashSet::new();
        let mut warnings = Vec::new();

        for msg in &default.messages {
            let id = &msg.id;
            // Only the first definition of a duplicated key is generated.
            if !std::ptr::eq(default_patterns.by_id[&id.key()], msg) {
                continue;
            }
            let contract = Contract::of(msg);
            let mut missing_in: Vec<&str> = Vec::new();
            let mut compatible = true;

            for locale in &others {
                let lang = locale.lang.language_id.as_str();
                let Some(translation) = locale.patterns.by_id.get(&id.key()) else {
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
                    None => unresolved_references(
                        msg,
                        &contract,
                        &locales,
                        &default_patterns,
                        &default_patterns.by_id,
                    ),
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
    locales: &[Locale],
    default: &Patterns,
    default_by_id: &ById,
) -> Vec<String> {
    let id = &msg.id;

    // What the default locale's messages select by, as `(variable, key)`: the
    // strings they use for an argument. Terms don't count: nothing says that
    // the author of `[one]` in a term meant a string.
    let default_uses =
        Resolver::new(default).uses(&id.message, id.attribute.as_deref(), &msg.steps);
    let words: HashSet<(&str, &str)> = default_uses
        .iter()
        .filter(|u| !u.owner.starts_with('-'))
        .filter_map(|u| match u.used.as_ref() {
            Some(Use { usage, route }) if *route == Route::Direct => match &**usage {
                Usage::Selector { keys, .. } => Some(keys.iter().map(|k| (&*u.variable, &**k))),
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .collect();

    let mut warnings = Vec::new();
    for locale in locales {
        let Some(translation) = locale.patterns.by_id.get(&id.key()) else {
            continue; // missing messages are reported by the caller
        };
        let mut resolver = Resolver::new(&locale.patterns);
        let uses = resolver.check(
            &id.message,
            id.attribute.as_deref(),
            &translation.steps,
            // `(Element)` variables aren't among these: they are never passed.
            &contract.vars,
            &contract.bool_vars,
            &contract.elements,
        );
        let clashes = argument_clashes(msg, &uses, locale, &words, default_by_id);
        let violations = resolver.into_violations();
        if violations.is_empty() {
            if !clashes.is_empty() {
                warnings.push(format!(
                    "{}: {id} is not generated — the '{}' translation can't use its \
                     arguments: {}",
                    translation.location(),
                    locale.lang.language_id,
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
            locale.lang.language_id,
            violations.join("; "),
        ));
    }
    warnings
}

/// Where the inferred arguments of `msg` don't fit what one locale's
/// translation (`locale`) does with them, in `uses`. `infer_arguments` compared
/// the messages the default locale's message references; this covers every
/// pattern that sees the arguments, in any locale.
///
/// Of the message's own variables, only a text used in `NUMBER()` is reported,
/// which shows `NUMBER()`. Boolean arguments are checked by the [`Resolver`],
/// which knows their type too.
fn argument_clashes(
    msg: &Message,
    uses: &[ArgumentUse],
    locale: &Locale,
    words: &HashSet<(&str, &str)>,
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
        // `NUMBER()` never shows a text. Its other own uses are up to the message.
        let is_own = msg.uses_variable(&arg.id);
        if is_own && *how.usage != Usage::Number {
            continue;
        }
        // The default locale decides the types and gaps, if it has the message.
        let key = split_reference(&used.owner);
        let source = default_by_id.get(&key).filter(|_| !is_own);
        let needed = source.and_then(|s| s.variables.iter().find(|v| v.id == arg.id));
        let is_word = |key: &str| {
            words.contains(&(arg.id.as_str(), key))
                || source.is_some_and(|source| {
                    let mut selectors = source.selectors.iter();
                    selectors.any(|s| s.variable == arg.id && s.keys.iter().any(|k| k == key))
                })
        };
        let owner = match locale.patterns.by_id.get(&key) {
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
        } else if let Some(misuse) = misuse(arg.typ, how, is_word) {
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
/// of the strings the argument is known to be, which `is_word` tells.
fn misuse(typ: VarType, used: &Use, is_word: impl Fn(&str) -> bool) -> Option<&'static str> {
    // Whether the value is a number there, if that's known.
    let is_number = match (used.route, typ) {
        (_, VarType::Bool) => return None,
        (Route::Direct, VarType::Any) => return None,
        (Route::Direct, VarType::Number) => true,
        (Route::Direct, VarType::String)
        | (Route::AsText | Route::InText | Route::Sometimes, _) => false,
    };
    let matches = |key: &str| match (used.route, typ) {
        (Route::Direct, VarType::Number) => is_number_key(key),
        (Route::Direct, _) => !is_number_key(key) || (is_plural_category(key) && is_word(key)),
        // It's text, so a plural category is a word like any other, but a
        // number is neither.
        (Route::AsText, VarType::Number) | (Route::InText, _) => false,
        (Route::AsText, _) => !is_number_key(key) || is_plural_category(key),
        // The other variants' text may match.
        (Route::Sometimes, _) => true,
    };
    let fits = match &*used.usage {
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
fn orphan_warnings(others: &[&Locale], default: &LangBundle) -> Vec<String> {
    let default_ids: HashSet<&Id> = default.messages.iter().map(|m| &m.id).collect();
    others
        .iter()
        .flat_map(|locale| &locale.lang.messages)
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

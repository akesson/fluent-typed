//! Lints over the parsed `.ftl` locales.
//!
//! fluent-typed reads argument types from message comments. A mistake in a
//! comment — a typo'd keyword, a misnamed variable, a comment detached from its
//! message — otherwise fails silently. These lints surface them, with the file
//! and line of every problem. See [`crate::LintLevel`] for how they are
//! reported.

use std::collections::{HashMap, HashSet};

use crate::build::LangBundle;
use crate::build::infer::{index, referenced_messages};
use crate::build::typed::{Annotation, ElementKind, Id, Message, RefKind, VarType, annotation};

/// Every lint diagnostic produced from the parsed locales.
pub struct Lints {
    /// L1/L2/L3 — comment mistakes in the default locale. Reported as warnings
    /// under [`crate::LintLevel::Warn`], as hard errors under
    /// [`crate::LintLevel::Strict`].
    pub mistakes: Vec<String>,
    /// L5 — type annotations in non-default locales, which never affect output.
    /// Always a warning, even in strict mode (it concerns translator files).
    pub ineffective: Vec<String>,
    /// Variables of generated messages that have no concrete type. Used only
    /// under [`crate::LintLevel::Strict`].
    pub untyped: Vec<String>,
}

/// Run every lint. `default` is the default-language bundle (whose comments are
/// the type contract); `common` is the set of message ids that get generated.
pub fn check(langs: &[LangBundle], default: &LangBundle, common: &HashSet<Id>) -> Lints {
    // Group each message's entries (its value and its attributes) by name once,
    // so the per-message comment check is a hash lookup rather than a rescan of
    // all messages — keeping the comment lints O(messages) rather than
    // O(messages²).
    let mut by_name: HashMap<&str, Vec<&Message>> = HashMap::new();
    for m in &default.messages {
        by_name.entry(m.id.message.as_str()).or_default().push(m);
    }

    let mut mistakes = Vec::new();
    for msg in &default.messages {
        mistakes.extend(comment_mistakes(msg, &by_name[msg.id.message.as_str()]));
    }
    mistakes.extend(detached_comments(default));
    mistakes.sort();

    let mut ineffective = Vec::new();
    for lang in langs {
        if lang.language_id != default.language_id {
            ineffective.extend(ineffective_annotations(lang));
        }
    }
    ineffective.sort();

    // Variables a message entry deliberately annotated `(Element)`. They are
    // intentional positional gaps, not "untyped by neglect", so the strict
    // untyped check must not flag them — including where an attribute reuses
    // the same name (attributes keep the variable as a runtime argument).
    let element_vars: HashSet<(&str, &str)> = default
        .messages
        .iter()
        .flat_map(|m| {
            m.elements
                .iter()
                .filter(|e| e.kind == ElementKind::Variable)
                .map(move |e| (m.id.message.as_str(), e.name.as_str()))
        })
        .collect();

    let by_id = index(&default.messages);
    let mut untyped = Vec::new();
    for msg in default.messages.iter().filter(|m| common.contains(&m.id)) {
        let (own, inferred): (Vec<&str>, Vec<&str>) = msg
            .variables
            .iter()
            .filter(|v| v.typ == VarType::Any)
            .map(|v| v.id.as_str())
            .partition(|v| msg.uses_variable(v));
        untyped.extend(untyped_variables(msg, &own, &element_vars));
        // An inferred argument is typed where it's used, so report it there.
        if !inferred.is_empty() {
            for source in referenced_messages(msg, &by_id) {
                untyped.extend(untyped_variables(source, &inferred, &element_vars));
            }
        }
    }
    untyped.sort();
    // The same message can be reached from several others.
    untyped.dedup();

    Lints {
        mistakes,
        ineffective,
        untyped,
    }
}

/// L1 (typo'd keyword) and L2 (annotation of a non-existent variable/term),
/// scanning one message's comment. `entries` are the message's value *and* its
/// attributes, so an annotation pointing at an *attribute*'s variable is seen
/// too.
fn comment_mistakes(msg: &Message, entries: &[&Message]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, line) in msg.comment.iter().enumerate() {
        let Some(a) = annotation(line) else { continue };
        let at = format!("{}:{}", msg.file, msg.comment_line + i);
        if a.is_recognized() {
            if target_exists(&a, entries) {
                continue;
            }
            let inferred = !a.is_term
                && entries
                    .iter()
                    .any(|m| m.variables.iter().any(|v| v.id == a.name));
            if inferred {
                out.push(format!(
                    "{at}: comment annotates ${} but {} only uses it through a message it \
                     references — its type is read there, so annotate it there instead",
                    a.name, msg.id,
                ));
            } else {
                out.push(format!(
                    "{at}: comment annotates {}{} but {} references no such {}",
                    a.sigil(),
                    a.name,
                    msg.id,
                    if a.is_term { "term" } else { "variable" },
                ));
            }
        } else if a.is_type_annotation() {
            // Shaped like a type annotation, keyword is a near-miss typo.
            out.push(format!(
                "{at}: unrecognized type annotation '({})' for {}{} — expected \
                 (String), (Number), (Bool) or (Element)",
                a.keyword,
                a.sigil(),
                a.name,
            ));
        }
        // Otherwise the parentheses are ordinary prose — not an annotation.
    }
    out
}

fn target_exists(a: &Annotation, entries: &[&Message]) -> bool {
    let kind = if a.is_term {
        RefKind::Term
    } else {
        RefKind::Variable
    };
    entries
        .iter()
        .flat_map(|m| &m.pattern_refs)
        .any(|r| r.kind == kind && r.name == a.name)
}

/// L3 — a standalone comment in the default locale shaped like a type
/// annotation: a blank line has detached it from its message, so it is inert.
fn detached_comments(default: &LangBundle) -> Vec<String> {
    default
        .standalone_comments
        .iter()
        .filter_map(|c| {
            let a = annotation(&c.text)?;
            if !a.is_type_annotation() {
                return None;
            }
            Some(format!(
                "{}:{}: type annotation '{}{} ({})' is detached from its message \
                 by a blank line and has no effect",
                c.file,
                c.line,
                a.sigil(),
                a.name,
                a.keyword,
            ))
        })
        .collect()
}

/// L5 — type annotations in a non-default locale, which never affect output.
fn ineffective_annotations(lang: &LangBundle) -> Vec<String> {
    let report = |file: &str, line: usize, a: &Annotation| {
        format!(
            "{file}:{line}: type annotation '{}{} ({})' in non-default locale \
             '{}' has no effect — type comments only apply to the default locale",
            a.sigil(),
            a.name,
            a.keyword,
            lang.language_id,
        )
    };

    let mut out = Vec::new();
    for msg in &lang.messages {
        for (i, line) in msg.comment.iter().enumerate() {
            if let Some(a) = annotation(line).filter(|a| a.is_type_annotation()) {
                out.push(report(&msg.file, msg.comment_line + i, &a));
            }
        }
    }
    for c in &lang.standalone_comments {
        if let Some(a) = annotation(&c.text).filter(|a| a.is_type_annotation()) {
            out.push(report(&c.file, c.line, &a));
        }
    }
    out
}

/// Strict-only — the variables named in `untyped` that `msg` itself uses must
/// resolve to a concrete type. An attribute's variables are typed via the
/// parent message's comment, so they are checked here too. Variables annotated
/// `(Element)` (listed in `element_vars` as `(message, variable)` pairs) are
/// skipped.
fn untyped_variables(
    msg: &Message,
    untyped: &[&str],
    element_vars: &HashSet<(&str, &str)>,
) -> Vec<String> {
    msg.variables
        .iter()
        .filter(|v| v.typ == VarType::Any && msg.uses_variable(&v.id))
        .filter(|v| untyped.contains(&v.id.as_str()))
        .filter(|v| !element_vars.contains(&(msg.id.message.as_str(), v.id.as_str())))
        .map(|v| {
            format!(
                "{}:{}: variable ${} in {} has no type — add a \
                 '# ${} (String)', '# ${} (Number)' or '# ${} (Bool)' comment",
                msg.file, msg.line, v.id, msg.id, v.id, v.id, v.id,
            )
        })
        .collect()
}

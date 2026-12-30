//! Runtime validation of external `.ftl` translations.
//!
//! The build step compiles a [`MessageContract`] for every generated accessor
//! into the generated file (the `MESSAGE_CONTRACTS` static). [`validate_ftl`]
//! checks external `.ftl` bytes — a translation read from disk or downloaded
//! at runtime — against those contracts: every generated message and attribute
//! is defined, uses only variables its accessor passes (the same rule the
//! build applies to every locale), keeps its `(Element)` markers, and
//! references only messages and terms that exist (transitively, without
//! cycles), and calls no function but `NUMBER()`, the only one the runtime
//! registers. The build runs the same reference check on every locale.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;

use fluent_syntax::{ast, parser};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::error::L10nError;
use crate::ftl_refs::{
    RefKind, RefsIncompat, Route, Step, Usage, Use, check_refs, find_steps, refs_and_selectors,
};
use crate::nesting::check_nesting;

/// The functions the runtime registers: fluent-bundle's builtins. Calling any
/// other function fails to format.
const KNOWN_FUNCTIONS: &[&str] = &["NUMBER"];

/// How many placeables (`{ … }`) an accessor's text can have, counting those of
/// the messages and terms it references. fluent-bundle gives up after that.
const MAX_PLACEABLES: usize = 100;

/// How many patterns deep references can go below the accessor's own. Nested
/// selects count too: each level takes a placeable, so nothing deeper formats.
/// Together with the same limit for nested call arguments, it keeps the
/// [`Resolver`]'s recursion bounded.
const MAX_REFERENCE_DEPTH: usize = MAX_PLACEABLES;

/// How many findings the [`Resolver`] handles, plus how many more for each
/// accessor. What an accessor can format has a few hundred at most, but a small
/// file can be made to combine into billions.
const MAX_FINDINGS: usize = 1_000_000;
const MAX_FINDINGS_PER_ACCESSOR: usize = 1_000;

/// The compiled contract of one generated message accessor: which message (or
/// attribute) it resolves, which arguments it fills, and — for structured
/// messages — the exact `(Element)` marker sequence it splits on.
///
/// Instances are emitted by the build step into the generated file's
/// `MESSAGE_CONTRACTS` static; there is no reason to construct one by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageContract {
    /// The Fluent message id.
    pub message: &'static str,
    /// The attribute of the message, for an attribute accessor.
    pub attribute: Option<&'static str>,
    /// The argument names the accessor fills (`$variable` names).
    pub vars: &'static [&'static str],
    /// Variables encoded from Rust `bool` as Fluent `"true"` / `"false"`.
    pub bool_vars: &'static [&'static str],
    /// The `(Element)` markers, in pattern order. Empty for plain messages.
    pub elements: &'static [ElementContract],
}

/// One `(Element)` marker of a structured message contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementContract {
    /// The variable or term name (without the `$` / `-` sigil).
    pub name: &'static str,
    /// `true` for a term element (`-name`), `false` for a variable element.
    pub is_term: bool,
}

/// One way an external `.ftl` failed to satisfy a [`MessageContract`].
///
/// Carried by [`L10nError::Validation`]. Each variant describes a mistake
/// that would otherwise surface later as a panic or formatting error in a
/// generated accessor.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ContractViolation {
    /// A contract message is missing from the `.ftl` entirely.
    MissingMessage {
        /// The message id.
        message: String,
    },
    /// The message exists but has no value of its own, and the contract
    /// expects one (the message defines only attributes).
    MissingValue {
        /// The message id.
        message: String,
    },
    /// The message exists but lacks a required attribute.
    MissingAttribute {
        /// The message id.
        message: String,
        /// The missing attribute.
        attribute: String,
    },
    /// The pattern references a variable that is not a contract argument.
    /// The generated accessor would leave it unfilled, which fails to format.
    UnknownVariable {
        /// The message id.
        message: String,
        /// The attribute, for an attribute accessor.
        attribute: Option<String>,
        /// The unknown `$variable` name.
        variable: String,
    },
    /// The `(Element)` marker sequence does not match the contract, so the
    /// structured-message split would not produce the expected slots.
    /// The entries are rendered as `$variable` / `-term`.
    ElementMismatch {
        /// The message id.
        message: String,
        /// The contract's marker sequence.
        expected: Vec<String>,
        /// The sequence found in the `.ftl`.
        found: Vec<String>,
    },
    /// A Boolean variable's selector does not contain exactly `[true]` and
    /// `[false]` branches, or, in a referenced message or term, picks the same
    /// one for both values.
    BoolSelectorMismatch {
        /// The message id, or `-term` when it's in a term.
        message: String,
        /// The attribute, for an attribute accessor.
        attribute: Option<String>,
        /// The Boolean variable driving the selector.
        variable: String,
        /// Variant keys found in the translation.
        found: Vec<String>,
    },
    /// A Boolean variable is referenced outside its selector, which would
    /// render its encoded `true` / `false` string directly.
    BoolReferenceOutsideSelector {
        /// The message id, or `-term` when it's in a term.
        message: String,
        /// The attribute, for an attribute accessor.
        attribute: Option<String>,
        /// The Boolean variable referenced directly.
        variable: String,
    },
    /// A referenced term is not defined in the `.ftl`. Resolving it would
    /// fail to format at runtime.
    UnknownTerm {
        /// The referenced `-term` name.
        term: String,
        /// Where the reference was found: a message id, `message.attribute`,
        /// or another term rendered as `-term`.
        referenced_from: String,
    },
    /// A referenced message (`{ other }`) or attribute (`{ other.title }`) is
    /// not defined. Resolving it would fail to format at runtime.
    UnknownMessageReference {
        /// The reference, rendered as `message` or `message.attribute`.
        reference: String,
        /// Where the reference was found, rendered like
        /// [`ContractViolation::UnknownTerm::referenced_from`].
        referenced_from: String,
    },
    /// A referenced message (`{ other }`) exists but has only attributes, no
    /// value of its own. Resolving it would fail to format at runtime.
    ReferencedMessageHasNoValue {
        /// The referenced message.
        reference: String,
        /// Where the reference was found.
        referenced_from: String,
    },
    /// A referenced term attribute (`{ -brand.case -> … }`) is not defined.
    /// Resolving it would fail to format at runtime.
    UnknownTermAttribute {
        /// The reference, rendered as `-term.attribute`.
        reference: String,
        /// Where the reference was found.
        referenced_from: String,
    },
    /// A term uses a variable after referencing another term, directly or
    /// through a message that references one. fluent-bundle then looks the variable up in the accessor's arguments instead of the
    /// term's own, even ones passed explicitly (`{ -term(x: 1) }`); the
    /// accessor doesn't pass it, so formatting fails at runtime. Moving the
    /// variable before the nested term avoids it.
    TermVariableAfterNestedTerm {
        /// The term, rendered as `-term` or `-term.attribute`.
        term: String,
        /// The `$variable` name.
        variable: String,
        /// The accessor's message, rendered as `message` or
        /// `message.attribute`.
        message: String,
    },
    /// A function other than `NUMBER()` is called. The runtime registers only
    /// `NUMBER`, so any other function fails to format.
    UnknownFunction {
        /// The function name, such as `DATETIME`.
        function: String,
        /// Where the call was found.
        referenced_from: String,
    },
    /// Messages or terms reference each other in a loop, which fails to
    /// format at runtime.
    CyclicReference {
        /// The loop, starting and ending with the same entry, such as
        /// `["a", "b", "a"]`. Terms are rendered as `-term`.
        cycle: Vec<String>,
    },
    /// The message can have more than 100 placeables, which fluent-bundle refuses
    /// to format, or references others in too many combinations to check.
    ///
    /// The placeables of the messages and terms it references count too. Of each
    /// select, the variant with the most counts, even if two selects never pick
    /// those at the same time.
    TooComplex {
        /// The accessor's message, rendered as `message` or
        /// `message.attribute`.
        message: String,
    },
    /// A referenced message uses a variable the accessor doesn't pass. A
    /// referenced message sees the caller's arguments, so it would be unfilled
    /// and fail to format.
    UnknownVariableInReference {
        /// The accessor's message, rendered as `message` or
        /// `message.attribute`.
        message: String,
        /// The referenced message that uses the variable.
        reference: String,
        /// The `$variable` name.
        variable: String,
    },
}

impl fmt::Display for ContractViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingMessage { message } => {
                write!(f, "message '{message}' is missing")
            }
            Self::MissingValue { message } => {
                write!(f, "message '{message}' has no value of its own")
            }
            Self::MissingAttribute { message, attribute } => {
                write!(f, "message '{message}' has no attribute '{attribute}'")
            }
            Self::UnknownVariable {
                message,
                attribute,
                variable,
            } => {
                write_owner(f, message, attribute.as_deref())?;
                write!(f, " references unknown variable '${variable}'")
            }
            Self::ElementMismatch {
                message,
                expected,
                found,
            } => write!(
                f,
                "message '{message}' has element markers [{}] but the contract expects [{}]",
                found.join(", "),
                expected.join(", "),
            ),
            Self::BoolSelectorMismatch {
                message,
                attribute,
                variable,
                found,
            } => {
                write_owner(f, message, attribute.as_deref())?;
                write!(
                    f,
                    " has Boolean selector ${variable} with keys [{}]; expected [true, false]",
                    found.join(", "),
                )
            }
            Self::BoolReferenceOutsideSelector {
                message,
                attribute,
                variable,
            } => {
                write_owner(f, message, attribute.as_deref())?;
                write!(
                    f,
                    " references Boolean variable '${variable}' outside a [true]/[false] selector",
                )
            }
            Self::UnknownTerm {
                term,
                referenced_from,
            } => write!(
                f,
                "'{referenced_from}' references term '-{term}', which is not defined",
            ),
            Self::UnknownMessageReference {
                reference,
                referenced_from,
            } => write!(
                f,
                "'{referenced_from}' references message '{reference}', which is not defined",
            ),
            Self::ReferencedMessageHasNoValue {
                reference,
                referenced_from,
            } => write!(
                f,
                "'{referenced_from}' references message '{reference}', which has only \
                 attributes and no value of its own",
            ),
            Self::UnknownTermAttribute {
                reference,
                referenced_from,
            } => write!(
                f,
                "'{referenced_from}' references term attribute '{reference}', which is not \
                 defined",
            ),
            Self::TermVariableAfterNestedTerm {
                term,
                variable,
                message,
            } => write!(
                f,
                "term '{term}' uses '${variable}' after referencing another term (directly or \
                 through a message), where '${variable}' is looked up in the arguments of '{message}', which doesn't \
                 pass it; move '${variable}' before that reference",
            ),
            Self::UnknownFunction {
                function,
                referenced_from,
            } => write!(
                f,
                "'{referenced_from}' calls function {function}(), which is not available \
                 (only NUMBER() is)",
            ),
            Self::CyclicReference { cycle } => {
                write!(f, "references form a cycle: {}", cycle.join(" -> "))
            }
            Self::TooComplex { message } => write!(
                f,
                "'{message}' can be too complex to format: at most {MAX_PLACEABLES} placeables are \
                 allowed, counting those of the messages and terms it references, and the \
                 variant of each select that has the most",
            ),
            Self::UnknownVariableInReference {
                message,
                reference,
                variable,
            } => write!(
                f,
                "'{message}' references message '{reference}', which uses variable \
                 '${variable}' that '{message}' doesn't pass",
            ),
        }
    }
}

/// Write whose pattern a violation is in: a message, or a term (`-term`).
fn write_owner(f: &mut fmt::Formatter<'_>, owner: &str, attribute: Option<&str>) -> fmt::Result {
    let kind = if owner.starts_with('-') {
        "term"
    } else {
        "message"
    };
    match attribute {
        Some(a) => write!(f, "attribute '{a}' of {kind} '{owner}'"),
        None => write!(f, "{kind} '{owner}'"),
    }
}

/// Validate external `.ftl` bytes against the compiled message contracts.
///
/// This is the check behind the generated `L10nLanguage::new_external`. It
/// verifies that:
///
/// - the bytes are valid UTF-8 and parse as Fluent
///   ([`L10nError::InvalidUtf8`] / [`L10nError::ResourceParse`] otherwise);
/// - every contract message (and attribute) is defined;
/// - no validated pattern references a variable outside its contract
///   arguments;
/// - selectors driven by Boolean arguments keep exactly `[true]` and `[false]`
///   variants;
/// - structured messages keep the exact `(Element)` marker sequence;
/// - every message and term referenced from a validated pattern
///   (transitively) is defined, with no reference cycles;
/// - no accessor's text can have more than 100 placeables, all that fluent-bundle
///   formats;
/// - every function called is `NUMBER()`, the only one the runtime registers;
/// - a referenced message uses only variables the accessor passes (it sees the
///   caller's arguments), and Boolean ones only as selectors that pick different
///   variants for `true` and `false`.
///
/// Contract violations are *collected* — the returned
/// [`L10nError::Validation`] lists every problem, not just the first — so a
/// translator can fix a rejected file in one pass.
pub fn validate_ftl(bytes: &[u8], contracts: &[MessageContract]) -> Result<(), L10nError> {
    // Borrow the bytes as `&str` without copying; only on invalid UTF-8 is a
    // copy made, because `L10nError::InvalidUtf8` carries a `FromUtf8Error`.
    let ftl = std::str::from_utf8(bytes)
        .map_err(|_| L10nError::InvalidUtf8(String::from_utf8(bytes.to_vec()).unwrap_err()))?;
    check_nesting(ftl)?;
    let resource = match parser::parse(ftl) {
        Ok(resource) => resource,
        Err((_, errors)) => {
            return Err(L10nError::ResourceParse(
                errors.iter().map(|e| format!("{e:?}")).collect(),
            ));
        }
    };

    let (messages, terms) = index_entries(&resource);

    let mut violations = Vec::new();
    // One resolver for all contracts, so a broken entry reached from several
    // messages is reported once.
    let graph = AstGraph { messages, terms };
    let mut resolver = Resolver::new(&graph);

    for contract in contracts {
        let Some(message) = graph.messages.get(contract.message) else {
            violations.push(ContractViolation::MissingMessage {
                message: contract.message.to_string(),
            });
            continue;
        };

        let pattern = if let Some(attribute) = contract.attribute {
            match message.attributes.iter().find(|a| a.id.name == attribute) {
                Some(attr) => &attr.value,
                None => {
                    violations.push(ContractViolation::MissingAttribute {
                        message: contract.message.to_string(),
                        attribute: attribute.to_string(),
                    });
                    continue;
                }
            }
        } else {
            match message.value.as_ref() {
                Some(value) => value,
                None => {
                    violations.push(ContractViolation::MissingValue {
                        message: contract.message.to_string(),
                    });
                    continue;
                }
            }
        };

        let steps = find_steps(pattern);
        let (refs, selectors) = refs_and_selectors(&steps);
        let elements: Vec<(&str, RefKind)> = contract
            .elements
            .iter()
            .map(|e| {
                let kind = if e.is_term {
                    RefKind::Term
                } else {
                    RefKind::Variable
                };
                (e.name, kind)
            })
            .collect();
        if let Err(incompatibilities) = check_refs(
            contract.vars,
            contract.bool_vars,
            &elements,
            &refs,
            &selectors,
        ) {
            violations.extend(
                incompatibilities
                    .into_iter()
                    .map(|incompat| match incompat {
                        RefsIncompat::UnknownVariable { variable } => {
                            ContractViolation::UnknownVariable {
                                message: contract.message.to_string(),
                                attribute: contract.attribute.map(str::to_string),
                                variable,
                            }
                        }
                        RefsIncompat::ElementMismatch { expected, found } => {
                            ContractViolation::ElementMismatch {
                                message: contract.message.to_string(),
                                expected: render_elements(&expected),
                                found: render_elements(&found),
                            }
                        }
                        RefsIncompat::BoolSelectorMismatch { variable, found } => {
                            ContractViolation::BoolSelectorMismatch {
                                message: contract.message.to_string(),
                                attribute: contract.attribute.map(str::to_string),
                                variable,
                                found,
                            }
                        }
                        RefsIncompat::BoolReferenceOutsideSelector { variable } => {
                            ContractViolation::BoolReferenceOutsideSelector {
                                message: contract.message.to_string(),
                                attribute: contract.attribute.map(str::to_string),
                                variable,
                            }
                        }
                    }),
            );
        }

        // Nothing to resolve: the common case, kept cheap.
        let refers = refs.iter().any(|r| r.kind != RefKind::Variable);
        if refers || Step::count(&steps) > MAX_PLACEABLES {
            resolver.check(
                contract.message,
                contract.attribute,
                &steps,
                contract.vars,
                contract.bool_vars,
                &elements,
            );
        }
    }
    // A misused Boolean is found both in the message's own contract and through
    // a message that references it.
    let known: FxHashSet<ContractViolation> = violations.iter().cloned().collect();
    let found = resolver.into_violations().into_iter();
    violations.extend(found.filter(|violation| !known.contains(violation)));

    if violations.is_empty() {
        Ok(())
    } else {
        Err(L10nError::Validation { violations })
    }
}

/// The messages and terms of a parsed resource, by id. The first definition
/// wins, as in fluent-bundle.
pub(crate) type Messages<'a> = FxHashMap<&'a str, &'a ast::Message<&'a str>>;
/// See [`Messages`].
pub(crate) type Terms<'a> = FxHashMap<&'a str, &'a ast::Term<&'a str>>;

/// Index a parsed resource's messages and terms by id.
pub(crate) fn index_entries<'a>(resource: &'a ast::Resource<&'a str>) -> (Messages<'a>, Terms<'a>) {
    // Pre-sized so the maps never rehash while they fill (entries is an upper
    // bound for both).
    let capacity = resource.body.len();
    let mut messages: Messages = FxHashMap::with_capacity_and_hasher(capacity, Default::default());
    let mut terms: Terms = FxHashMap::with_capacity_and_hasher(capacity, Default::default());
    for entry in &resource.body {
        match entry {
            ast::Entry::Message(m) => {
                messages.entry(m.id.name).or_insert(m);
            }
            ast::Entry::Term(t) => {
                terms.entry(t.id.name).or_insert(t);
            }
            _ => {}
        }
    }
    (messages, terms)
}

/// The pattern of `message`, or of its `attribute`, if defined.
pub(crate) fn find_pattern<'a>(
    messages: &Messages<'a>,
    message: &str,
    attribute: Option<&str>,
) -> Option<&'a ast::Pattern<&'a str>> {
    let m = messages.get(message)?;
    match attribute {
        Some(a) => m
            .attributes
            .iter()
            .find(|x| x.id.name == a)
            .map(|x| &x.value),
        None => m.value.as_ref(),
    }
}

/// What the [`Resolver`] needs to know about a translation: the steps in
/// resolving each message pattern and term, and whether they exist.
pub(crate) trait RefGraph {
    /// The steps of `message`'s value, or of its `attribute`; `None` when that
    /// pattern isn't defined.
    fn message_steps(&self, message: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>>;
    /// Whether `message` is defined at all (with or without a value).
    fn message_exists(&self, message: &str) -> bool;
    /// The steps of the term `name` (without `-`), or of its `attribute`;
    /// `None` when that pattern isn't defined.
    fn term_steps(&self, name: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>>;
}

/// A [`RefGraph`] over a parsed resource, as [`validate_ftl`] has. Steps are
/// collected when a pattern is walked.
pub(crate) struct AstGraph<'a> {
    messages: Messages<'a>,
    terms: Terms<'a>,
}

impl RefGraph for AstGraph<'_> {
    fn message_steps(&self, message: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>> {
        let pattern = find_pattern(&self.messages, message, attribute)?;
        Some(Cow::Owned(find_steps(pattern)))
    }

    fn message_exists(&self, message: &str) -> bool {
        self.messages.contains_key(message)
    }

    fn term_steps(&self, name: &str, attribute: Option<&str>) -> Option<Cow<'_, [Step]>> {
        let term = self.terms.get(name)?;
        let pattern = match attribute {
            Some(a) => &term.attributes.iter().find(|x| x.id.name == a)?.value,
            None => &term.value,
        };
        Some(Cow::Owned(find_steps(pattern)))
    }
}

/// Checks that everything a generated accessor's pattern references resolves:
/// messages, attributes and terms exist (transitively, without cycles), every
/// function is one the runtime registers, and variables that end up looked up
/// in the accessor's arguments are ones it passes, used as their type allows.
///
/// Used by [`validate_ftl`] and by the build, for every locale, so both hold
/// translations to the same rules. Only entries reachable from the checked
/// patterns are followed, so an unused, broken message or term doesn't count.
pub(crate) struct Resolver<'g, G: RefGraph> {
    graph: &'g G,
    violations: Vec<ContractViolation>,
    reported: FxHashSet<ContractViolation>,
    /// The patterns being resolved, starting with the accessor's own.
    stack: Vec<String>,
    /// How many patterns and selects are being resolved.
    level: usize,
    /// How many call arguments are being resolved.
    argument_level: usize,
    /// The patterns already followed, by whose arguments they saw at first.
    /// Each is followed only once, whatever happens to its text.
    followed: FxHashMap<(String, Sees), Rc<Findings>>,
    /// How many more findings to handle (see [`MAX_FINDINGS`]).
    budget: usize,
}

/// A variable that fluent-bundle looks up in the accessor's arguments.
pub(crate) struct ArgumentUse {
    /// The pattern that uses it: `message`, `message.attribute` or `-term`.
    pub(crate) owner: String,
    pub(crate) variable: String,
    /// What it's used for, or `None` if the result is discarded: a positional
    /// argument of a term is resolved, but never used.
    pub(crate) used: Option<Use>,
}

/// Whose arguments a pattern sees at some point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Sees {
    /// Those of the term being resolved. A variable missing from them renders
    /// as `{$x}`, without an error.
    Term,
    Accessor,
    /// It depends on which variant of an earlier select is resolved.
    Either,
}

/// A variable in a pattern.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Variable {
    /// Whether it's an argument of the term being resolved, rather than of the
    /// accessor.
    of_term: bool,
    /// See [`ArgumentUse::owner`].
    owner: Rc<str>,
    name: Rc<str>,
}

/// What following (a part of) a pattern found out, apart from what happens to
/// its text. That's up to what references it.
#[derive(Debug, Clone)]
struct Findings {
    /// What the variables are used for; `None` if the result is discarded.
    uses: BTreeSet<(Variable, Option<Use>)>,
    /// The variables whose value is in the text, and how it gets there.
    shown: BTreeSet<(Variable, Route)>,
    /// Whose arguments are seen afterwards.
    sees: Sees,
    /// How many levels deep the references and nested selects go.
    depth: usize,
    /// How many placeables fluent-bundle counts at most, whichever variants it
    /// picks.
    placeables: usize,
}

impl Findings {
    fn new(sees: Sees) -> Self {
        Self {
            uses: BTreeSet::new(),
            shown: BTreeSet::new(),
            sees,
            depth: 0,
            placeables: 0,
        }
    }

    fn len(&self) -> usize {
        self.uses.len() + self.shown.len()
    }

    /// Add the uses in `other`, but not its text.
    fn add_uses(&mut self, other: &Self) {
        self.uses.extend(other.uses.iter().cloned());
        self.depth = self.depth.max(other.depth);
    }

    /// Add `other`, whose text is part of this one's: all of it, or with other
    /// text around it.
    fn add(&mut self, other: &Self, is_all: bool) {
        self.add_uses(other);
        let at_least = if is_all { Route::Direct } else { Route::InText };
        self.add_shown(other, at_least);
    }

    /// Add the variants of a select, of which one is resolved.
    fn add_variants(&mut self, variants: &[Self]) {
        // How often each variable is shown, and by which route if always the
        // same.
        let mut shown: BTreeMap<&Variable, (usize, Route)> = BTreeMap::new();
        for variant in variants {
            self.add_uses(variant);
            for (variable, route) in &variant.shown {
                let (count, known) = shown.entry(variable).or_insert((0, *route));
                *count += 1;
                if known != route {
                    *known = Route::Sometimes;
                }
            }
        }
        for (variable, (count, route)) in shown {
            let always = count == variants.len();
            let route = if always { route } else { Route::Sometimes };
            self.shown.insert((variable.clone(), route));
        }
        self.depth += 1;
    }

    fn add_shown(&mut self, other: &Self, at_least: Route) {
        let shown = other.shown.iter();
        self.shown
            .extend(shown.map(|(v, route)| (v.clone(), (*route).max(at_least))));
    }

    /// Add `other`, whose text is discarded: nothing in it matters, but its
    /// variables are still looked up.
    fn add_discarded(&mut self, other: &Self) {
        let used = other.uses.iter().map(|(v, _)| v);
        let shown = other.shown.iter().map(|(v, _)| v);
        self.uses
            .extend(used.chain(shown).map(|v| (v.clone(), None)));
        self.depth = self.depth.max(other.depth);
    }

    /// Add `other`, whose text is used for `usage`, having come by `route`.
    fn add_used(&mut self, other: &Self, usage: &Rc<Usage>, route: Route) {
        self.add_uses(other);
        for (variable, by) in &other.shown {
            let used = Use {
                usage: usage.clone(),
                route: route.max(*by).max(Route::AsText),
            };
            self.uses.insert((variable.clone(), Some(used)));
        }
    }

    /// How many findings [`Self::add_argument`] handles.
    fn argument_len(argument: &Self, term: &Self, parameter: &str) -> usize {
        let is_it = |v: &Variable| v.of_term && &*v.name == parameter;
        let uses = term.uses.iter().filter(|(v, _)| is_it(v)).count();
        let shown = term.shown.iter().filter(|(v, _)| is_it(v)).count();
        argument.len().saturating_mul((uses + shown).max(1))
    }

    /// Add `argument`, passed to `term` as `parameter`. What happens to it is
    /// what the term does with that.
    fn add_argument(&mut self, argument: &Self, term: &Self, parameter: &str) {
        let is_it = |v: &Variable| v.of_term && &*v.name == parameter;
        let mut is_used = false;
        for (_, used) in term.uses.iter().filter(|(v, _)| is_it(v)) {
            if let Some(used) = used {
                self.add_used(argument, &used.usage, used.route);
                is_used = true;
            }
        }
        for (_, route) in term.shown.iter().filter(|(v, _)| is_it(v)) {
            self.add_uses(argument);
            self.add_shown(argument, (*route).max(Route::AsText));
            is_used = true;
        }
        if !is_used {
            self.add_discarded(argument);
        }
    }

    /// Every use of the accessor's arguments, once its pattern is resolved.
    fn into_uses(self) -> Vec<ArgumentUse> {
        let text = Rc::new(Usage::Text);
        let shown = self.shown.into_iter().map(|(variable, route)| {
            let usage = text.clone();
            (variable, Some(Use { usage, route }))
        });
        self.uses
            .into_iter()
            .chain(shown)
            .map(|(variable, used)| ArgumentUse {
                owner: variable.owner.to_string(),
                variable: variable.name.to_string(),
                used,
            })
            .collect()
    }

    /// Add to the count of placeables. It can double at each level of references,
    /// so it saturates.
    fn add_placeables(&mut self, placeables: usize) {
        self.placeables = self.placeables.saturating_add(placeables);
    }

    /// Without the arguments of the term that was resolved.
    fn without_term_arguments(&self) -> Self {
        let uses = self.uses.iter().filter(|(v, _)| !v.of_term);
        let shown = self.shown.iter().filter(|(v, _)| !v.of_term);
        Self {
            uses: uses.cloned().collect(),
            shown: shown.cloned().collect(),
            ..*self
        }
    }
}

impl<'g, G: RefGraph> Resolver<'g, G> {
    pub(crate) fn new(graph: &'g G) -> Self {
        Self {
            graph,
            violations: Vec::new(),
            reported: FxHashSet::default(),
            stack: Vec::new(),
            level: 1,
            argument_level: 0,
            followed: FxHashMap::default(),
            budget: MAX_FINDINGS,
        }
    }

    /// Check the pattern of `message` (or its `attribute`), which resolves in
    /// `steps` and whose accessor passes the variables in `allowed`, its
    /// arguments. `(Element)` variables are not arguments: they're never
    /// passed, so a referenced message can't use them. `bool_vars` are the
    /// arguments that are `(Bool)`, `elements` the `(Element)` markers.
    ///
    /// The pattern's own variables are not checked here; that's [`check_refs`].
    ///
    /// Returns [`Self::uses`], for the build to compare with the types.
    pub(crate) fn check(
        &mut self,
        message: &str,
        attribute: Option<&str>,
        steps: &[Step],
        allowed: &[&str],
        bool_vars: &[&str],
        elements: &[(&str, RefKind)],
    ) -> Vec<ArgumentUse> {
        let accessor = render_reference(message, attribute);
        let found = self.resolve(&accessor, steps);
        // A structured message is formatted in parts, split at its markers.
        let placeables = if elements.is_empty() {
            found.placeables
        } else {
            self.most_placeables(&accessor, steps, elements)
        };
        if placeables > MAX_PLACEABLES {
            self.too_complex();
        }
        let uses = found.into_uses();
        for used in uses.iter().filter(|u| u.owner != accessor) {
            if !allowed.contains(&used.variable.as_str()) {
                self.report(not_passed(used, &accessor));
            } else if bool_vars.contains(&used.variable.as_str())
                && let Some(how) = &used.used
                && !how.suits_bool()
                // The violation has a copy of the keys.
                && self.spend(how.usage.size())
            {
                self.report(misused_bool(used, &how.usage));
            }
        }
        uses
    }

    /// Every use of the accessor's arguments by the pattern of `message` (or
    /// its `attribute`) and what it references.
    #[cfg(feature = "build")]
    pub(crate) fn uses(
        &mut self,
        message: &str,
        attribute: Option<&str>,
        steps: &[Step],
    ) -> Vec<ArgumentUse> {
        let accessor = render_reference(message, attribute);
        self.resolve(&accessor, steps).into_uses()
    }

    /// Resolve the whole pattern of `accessor`.
    fn resolve(&mut self, accessor: &str, steps: &[Step]) -> Findings {
        self.stack = vec![accessor.to_string()];
        self.budget += MAX_FINDINGS_PER_ACCESSOR;
        self.pattern(steps, &accessor.into(), Sees::Accessor)
    }

    /// How many placeables the largest part of a structured message has, which is
    /// split at its `(Element)` markers.
    fn most_placeables(
        &mut self,
        accessor: &str,
        steps: &[Step],
        elements: &[(&str, RefKind)],
    ) -> usize {
        let is_marker = |step: &Step| match step {
            Step::Variable { name, .. } => elements.contains(&(name.as_str(), RefKind::Variable)),
            Step::Term { name, .. } => elements.contains(&(name.as_str(), RefKind::Term)),
            _ => false,
        };
        let owner = accessor.into();
        steps
            .chunk_by(|a, b| !is_marker(a) && !is_marker(b))
            .map(|part| self.pattern(part, &owner, Sees::Accessor).placeables)
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn into_violations(self) -> Vec<ContractViolation> {
        self.violations
    }

    fn report(&mut self, violation: ContractViolation) {
        if self.reported.insert(violation.clone()) {
            self.violations.push(violation);
        }
    }

    /// Whether there's budget to handle `findings` more. If not, that's reported
    /// and nothing more is handled: the file is rejected anyway.
    fn spend(&mut self, findings: usize) -> bool {
        if let Some(left) = self.budget.checked_sub(findings) {
            self.budget = left;
            return true;
        }
        self.budget = 0;
        self.too_complex();
        false
    }

    fn too_complex(&mut self) {
        self.report(ContractViolation::TooComplex {
            message: self.stack[0].clone(),
        });
    }

    /// [`Self::follow`] the steps of a call argument.
    fn argument(&mut self, steps: &[Step], owner: &Rc<str>, sees: Sees) -> Findings {
        if self.argument_level >= MAX_REFERENCE_DEPTH {
            self.too_complex();
            return Findings::new(sees);
        }
        self.argument_level += 1;
        let found = self.follow(steps, owner, sees);
        self.argument_level -= 1;
        found
    }

    /// [`Self::follow`] the steps of a whole pattern, or of a part that is
    /// formatted on its own.
    fn pattern(&mut self, steps: &[Step], owner: &Rc<str>, sees: Sees) -> Findings {
        let mut found = self.follow(steps, owner, sees);
        // What's nested in a placeable or passed as an argument doesn't count.
        let own = steps.iter().filter(|step| **step != Step::Text).count();
        found.add_placeables(own);
        found
    }

    /// Follow `steps` in `owner`'s pattern like fluent-bundle does, where it
    /// `sees` those arguments at first.
    fn follow(&mut self, steps: &[Step], owner: &Rc<str>, sees: Sees) -> Findings {
        let mut found = Findings::new(sees);
        for step in steps {
            let part = self.step(step, owner, found.sees);
            found.sees = part.sees;
            found.add_placeables(part.placeables);
            if self.spend(part.len()) {
                found.add(&part, steps.len() == 1);
            }
        }
        found
    }

    fn step(&mut self, step: &Step, owner: &Rc<str>, sees: Sees) -> Findings {
        let mut found = Findings::new(sees);
        match step {
            Step::Text | Step::Literal => {}
            Step::Variable { name, usage } => {
                for of_term in [true, false] {
                    if sees == if of_term { Sees::Accessor } else { Sees::Term } {
                        continue;
                    }
                    let variable = Variable {
                        of_term,
                        owner: owner.clone(),
                        name: name.as_str().into(),
                    };
                    let route = Route::Direct;
                    if *usage == Usage::Text {
                        found.shown.insert((variable, route));
                    } else {
                        let usage = Rc::new(usage.clone());
                        found.uses.insert((variable, Some(Use { usage, route })));
                    }
                }
            }
            Step::Message(name) => {
                let message = self.message(name, owner, sees);
                if self.spend(message.len()) {
                    found.add(&message, true);
                }
                found.sees = message.sees;
                found.placeables = message.placeables;
            }
            Step::Function {
                name,
                positional,
                named,
            } => {
                if !KNOWN_FUNCTIONS.contains(&name.as_str()) {
                    self.report(ContractViolation::UnknownFunction {
                        function: name.clone(),
                        referenced_from: owner.to_string(),
                    });
                }
                for (i, argument) in positional.iter().enumerate() {
                    let argument = self.argument(std::slice::from_ref(argument), owner, found.sees);
                    found.sees = argument.sees;
                    found.add_placeables(argument.placeables);
                    // `NUMBER()` only uses its first argument.
                    match (name.as_str(), i) {
                        ("NUMBER", 0) => {
                            found.add_used(&argument, &Rc::new(Usage::Number), Route::AsText)
                        }
                        ("NUMBER", _) => found.add_discarded(&argument),
                        _ => found.add(&argument, false),
                    }
                }
                let named = self.argument(named, owner, found.sees);
                found.sees = named.sees;
                found.add_placeables(named.placeables);
                found.add(&named, false);
            }
            Step::Term {
                name,
                positional,
                named,
                ..
            } => {
                let discarded = self.argument(positional, owner, sees);
                found.add_discarded(&discarded);
                let term = self.term(name, owner);
                found.add_placeables(discarded.placeables);
                found.add_placeables(term.placeables);
                if self.spend(term.len()) {
                    found.add(&term.without_term_arguments(), true);
                }
                let mut sees = discarded.sees;
                for (parameter, argument) in named {
                    let argument = self.argument(argument, owner, sees);
                    sees = argument.sees;
                    found.add_placeables(argument.placeables);
                    if self.spend(Findings::argument_len(&argument, &term, parameter)) {
                        found.add_argument(&argument, &term, parameter);
                    }
                }
                // This is where fluent-bundle forgets a term's arguments.
                found.sees = Sees::Accessor;
            }
            Step::Select {
                usage,
                selector,
                variants,
            } => {
                let selector = self.follow(selector, owner, sees);
                found.add_used(&selector, &Rc::new(usage.clone()), Route::AsText);
                found.sees = selector.sees;
                if self.level > MAX_REFERENCE_DEPTH {
                    self.too_complex();
                    return found;
                }
                self.level += 1;
                // Only one variant is resolved, so a term in one doesn't
                // affect the others.
                let variants: Vec<Findings> = variants
                    .iter()
                    .map(|variant| self.pattern(variant, owner, selector.sees))
                    .collect();
                self.level -= 1;
                if self.spend(variants.iter().map(Findings::len).sum()) {
                    found.add_variants(&variants);
                }
                let most = variants.iter().map(|variant| variant.placeables).max();
                found.add_placeables(selector.placeables);
                found.add_placeables(most.unwrap_or(0));
                let sees = variants.iter().map(|variant| variant.sees);
                found.sees = sees
                    .reduce(|a, b| if a == b { a } else { Sees::Either })
                    .unwrap_or(selector.sees);
            }
        }
        found
    }

    fn term(&mut self, reference: &str, owner: &str) -> Rc<Findings> {
        let (name, attribute) = split_reference(reference);
        let graph = self.graph;
        let key = format!("-{reference}");
        if let Some(found) = self.enter(&key, Sees::Term, || graph.term_steps(name, attribute)) {
            return found;
        }
        self.report(
            if attribute.is_some() && graph.term_steps(name, None).is_some() {
                ContractViolation::UnknownTermAttribute {
                    reference: key,
                    referenced_from: owner.to_string(),
                }
            } else {
                ContractViolation::UnknownTerm {
                    term: name.to_string(),
                    referenced_from: owner.to_string(),
                }
            },
        );
        Rc::new(Findings::new(Sees::Term))
    }

    /// A referenced message sees what the pattern that references it sees.
    fn message(&mut self, reference: &str, owner: &str, sees: Sees) -> Rc<Findings> {
        let (id, attribute) = split_reference(reference);
        let graph = self.graph;
        if let Some(found) = self.enter(reference, sees, || graph.message_steps(id, attribute)) {
            return found;
        }
        self.report(if attribute.is_none() && graph.message_exists(id) {
            ContractViolation::ReferencedMessageHasNoValue {
                reference: reference.to_string(),
                referenced_from: owner.to_string(),
            }
        } else {
            ContractViolation::UnknownMessageReference {
                reference: reference.to_string(),
                referenced_from: owner.to_string(),
            }
        });
        Rc::new(Findings::new(sees))
    }

    /// Follow the pattern `key`, unless that was done before, would close a
    /// reference cycle or goes too deep; the last two are reported. `None` if
    /// it isn't defined, so has no `steps`.
    fn enter<'s>(
        &mut self,
        key: &str,
        sees: Sees,
        steps: impl FnOnce() -> Option<Cow<'s, [Step]>>,
    ) -> Option<Rc<Findings>> {
        if let Some(start) = self.stack.iter().position(|k| k == key) {
            let mut cycle = self.stack[start..].to_vec();
            cycle.push(key.to_string());
            self.report(ContractViolation::CyclicReference { cycle });
            return Some(Rc::new(Findings::new(sees)));
        }
        let state = (key.to_string(), sees);
        let known = self.followed.get(&state).cloned();
        if self.level + known.as_ref().map_or(0, |f| f.depth - 1) > MAX_REFERENCE_DEPTH {
            self.too_complex();
            return Some(Rc::new(Findings::new(sees)));
        }
        if known.is_some() {
            return known;
        }
        let steps = steps()?;
        self.stack.push(key.to_string());
        self.level += 1;
        let mut found = self.pattern(&steps, &key.into(), sees);
        self.level -= 1;
        self.stack.pop();
        found.depth += 1;
        let found = Rc::new(found);
        self.followed.insert(state, found.clone());
        Some(found)
    }
}

/// The violation of using a variable `accessor` doesn't pass.
fn not_passed(used: &ArgumentUse, accessor: &str) -> ContractViolation {
    if used.owner.starts_with('-') {
        ContractViolation::TermVariableAfterNestedTerm {
            term: used.owner.clone(),
            variable: used.variable.clone(),
            message: accessor.to_string(),
        }
    } else {
        ContractViolation::UnknownVariableInReference {
            message: accessor.to_string(),
            reference: used.owner.clone(),
            variable: used.variable.clone(),
        }
    }
}

/// The violation of using a Boolean argument as something else: as text it
/// would render "true" or "false", and a selector has to pick different
/// variants for the two values (see [`Use::suits_bool`]).
fn misused_bool(used: &ArgumentUse, usage: &Usage) -> ContractViolation {
    let (message, attribute) = split_reference(&used.owner);
    let message = message.to_string();
    let attribute = attribute.map(str::to_string);
    let variable = used.variable.clone();
    match usage {
        Usage::Selector { keys, .. } => ContractViolation::BoolSelectorMismatch {
            message,
            attribute,
            variable,
            found: keys.clone(),
        },
        Usage::Text | Usage::Number => ContractViolation::BoolReferenceOutsideSelector {
            message,
            attribute,
            variable,
        },
    }
}

/// Split `name` or `name.attribute`.
pub(crate) fn split_reference(reference: &str) -> (&str, Option<&str>) {
    match reference.split_once('.') {
        Some((name, attribute)) => (name, Some(attribute)),
        None => (reference, None),
    }
}

/// Render a reference as `message` or `message.attribute`.
fn render_reference(message: &str, attribute: Option<&str>) -> String {
    match attribute {
        Some(a) => format!("{message}.{a}"),
        None => message.to_string(),
    }
}

/// Render an element marker sequence as `$variable` / `-term` names.
pub(crate) fn render_elements(elements: &[(String, RefKind)]) -> Vec<String> {
    elements
        .iter()
        .map(|(name, kind)| match kind {
            RefKind::Variable => format!("${name}"),
            RefKind::Term => format!("-{name}"),
            // Elements are only ever variables or terms.
            RefKind::TermAttribute | RefKind::Message | RefKind::Function => name.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTRACTS: &[MessageContract] = &[
        MessageContract {
            message: "hello",
            attribute: None,
            vars: &["name"],
            bool_vars: &[],
            elements: &[],
        },
        MessageContract {
            message: "login",
            attribute: Some("placeholder"),
            vars: &[],
            bool_vars: &[],
            elements: &[],
        },
        MessageContract {
            message: "notice",
            attribute: None,
            vars: &["count"],
            bool_vars: &[],
            elements: &[
                ElementContract {
                    name: "icon",
                    is_term: false,
                },
                ElementContract {
                    name: "privacy-link",
                    is_term: true,
                },
            ],
        },
    ];

    const VALID: &str = r#"
hello = Hej { $name }
login = Logga in
    .placeholder = Ange din e-post
notice = { $icon } Du har { $count } olästa, se { -privacy-link }.
-privacy-link = vår integritetspolicy
"#;

    fn violations(ftl: &str) -> Vec<ContractViolation> {
        match validate_ftl(ftl.as_bytes(), CONTRACTS) {
            Err(L10nError::Validation { violations }) => violations,
            other => panic!("expected Validation error, got {other:?}"),
        }
    }

    #[test]
    fn a_complete_translation_passes() {
        validate_ftl(VALID.as_bytes(), CONTRACTS).unwrap();
    }

    #[test]
    fn fewer_variables_than_the_contract_is_allowed() {
        // A locale that does not need an argument is fine — build-time
        // locales are held to the same rule.
        let ftl = VALID.replace("Hej { $name }", "Hej!");
        validate_ftl(ftl.as_bytes(), CONTRACTS).unwrap();
    }

    #[test]
    fn a_missing_message_is_a_violation() {
        let ftl = VALID.replace("hello", "helo");
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::MissingMessage {
                message: "hello".to_string()
            }]
        );
    }

    #[test]
    fn a_missing_attribute_is_a_violation() {
        let ftl = VALID.replace(".placeholder", ".placeholdr");
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::MissingAttribute {
                message: "login".to_string(),
                attribute: "placeholder".to_string(),
            }]
        );
    }

    #[test]
    fn a_message_without_a_value_is_a_violation() {
        let ftl = VALID.replace(
            "hello = Hej { $name }",
            "hello =\n    .other = Hej { $name }",
        );
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::MissingValue {
                message: "hello".to_string()
            }]
        );
    }

    #[test]
    fn an_unknown_variable_is_a_violation() {
        // `$nom` is not a contract argument: the accessor would leave it
        // unfilled. This is the typo that used to panic at accessor time.
        let ftl = VALID.replace("{ $name }", "{ $nom }");
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::UnknownVariable {
                message: "hello".to_string(),
                attribute: None,
                variable: "nom".to_string(),
            }]
        );
    }

    #[test]
    fn an_unknown_variable_in_a_selector_is_a_violation() {
        let ftl = VALID.replace(
            "hello = Hej { $name }",
            "hello = { $other ->\n    [one] En\n   *[other] Hej\n}",
        );
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::UnknownVariable {
                message: "hello".to_string(),
                attribute: None,
                variable: "other".to_string(),
            }]
        );
    }

    #[test]
    fn boolean_selector_keys_are_validated() {
        const BOOL_CONTRACT: &[MessageContract] = &[MessageContract {
            message: "feature",
            attribute: None,
            vars: &["enabled"],
            bool_vars: &["enabled"],
            elements: &[],
        }];
        let valid = "feature = { $enabled ->\n    [true] On\n   *[false] Off\n}\n";
        validate_ftl(valid.as_bytes(), BOOL_CONTRACT).unwrap();

        let invalid = "feature = { $enabled ->\n    [yes] On\n   *[no] Off\n}\n";
        match validate_ftl(invalid.as_bytes(), BOOL_CONTRACT) {
            Err(L10nError::Validation { violations }) => assert_eq!(
                violations,
                vec![ContractViolation::BoolSelectorMismatch {
                    message: "feature".to_string(),
                    attribute: None,
                    variable: "enabled".to_string(),
                    found: vec!["yes".to_string(), "no".to_string()],
                }]
            ),
            other => panic!("expected Validation error, got {other:?}"),
        }
    }

    #[test]
    fn boolean_variable_must_not_be_interpolated_directly() {
        const BOOL_CONTRACT: &[MessageContract] = &[MessageContract {
            message: "feature",
            attribute: None,
            vars: &["enabled"],
            bool_vars: &["enabled"],
            elements: &[],
        }];
        let invalid = "feature = Feature: { $enabled }\n";

        match validate_ftl(invalid.as_bytes(), BOOL_CONTRACT) {
            Err(L10nError::Validation { violations }) => assert_eq!(
                violations,
                vec![ContractViolation::BoolReferenceOutsideSelector {
                    message: "feature".to_string(),
                    attribute: None,
                    variable: "enabled".to_string(),
                }]
            ),
            other => panic!("expected Validation error, got {other:?}"),
        }
    }

    #[test]
    fn independent_reference_violations_are_collected() {
        const BOOL_CONTRACT: &[MessageContract] = &[MessageContract {
            message: "feature",
            attribute: None,
            vars: &["enabled"],
            bool_vars: &["enabled"],
            elements: &[],
        }];
        let invalid = "feature = { $enabled ->\n    [yes] { $extra }\n   *[no] Off\n}\n";

        match validate_ftl(invalid.as_bytes(), BOOL_CONTRACT) {
            Err(L10nError::Validation { violations }) => assert_eq!(
                violations,
                vec![
                    ContractViolation::UnknownVariable {
                        message: "feature".to_string(),
                        attribute: None,
                        variable: "extra".to_string(),
                    },
                    ContractViolation::BoolSelectorMismatch {
                        message: "feature".to_string(),
                        attribute: None,
                        variable: "enabled".to_string(),
                        found: vec!["yes".to_string(), "no".to_string()],
                    },
                ]
            ),
            other => panic!("expected Validation error, got {other:?}"),
        }
    }

    #[test]
    fn a_reordered_element_sequence_is_a_violation() {
        let ftl = VALID.replace(
            "{ $icon } Du har { $count } olästa, se { -privacy-link }.",
            "Se { -privacy-link } { $icon } för { $count } olästa.",
        );
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::ElementMismatch {
                message: "notice".to_string(),
                expected: vec!["$icon".to_string(), "-privacy-link".to_string()],
                found: vec!["-privacy-link".to_string(), "$icon".to_string()],
            }]
        );
    }

    #[test]
    fn a_dropped_element_is_a_violation() {
        let ftl = VALID.replace("{ $icon } ", "");
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::ElementMismatch {
                message: "notice".to_string(),
                expected: vec!["$icon".to_string(), "-privacy-link".to_string()],
                found: vec!["-privacy-link".to_string()],
            }]
        );
    }

    #[test]
    fn an_undefined_term_is_a_violation() {
        let ftl = VALID.replace("-privacy-link = vår integritetspolicy", "");
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::UnknownTerm {
                term: "privacy-link".to_string(),
                referenced_from: "notice".to_string(),
            }]
        );
    }

    #[test]
    fn an_undefined_term_behind_another_term_is_a_violation() {
        let ftl = VALID.replace(
            "-privacy-link = vår integritetspolicy",
            "-privacy-link = vår { -policy }",
        );
        assert_eq!(
            violations(&ftl),
            vec![ContractViolation::UnknownTerm {
                term: "policy".to_string(),
                referenced_from: "-privacy-link".to_string(),
            }]
        );
    }

    #[test]
    fn all_violations_are_collected() {
        let ftl = "notice = Bara { $typo } kvar\n";
        let found = violations(ftl);
        // Violations are collected both across and within messages: hello and
        // login are missing; notice dropped its markers and added `$typo`.
        assert_eq!(found.len(), 4, "got: {found:?}");
        assert!(found.iter().any(
            |v| matches!(v, ContractViolation::MissingMessage { message } if message == "hello")
        ));
        assert!(found.iter().any(
            |v| matches!(v, ContractViolation::ElementMismatch { message, .. } if message == "notice")
        ));
        assert!(found.iter().any(
            |v| matches!(v, ContractViolation::UnknownVariable { variable, .. } if variable == "typo")
        ));
    }

    #[test]
    fn a_parse_error_is_a_resource_parse_error() {
        let err = validate_ftl(b"hello = { $unclosed\n", CONTRACTS).unwrap_err();
        assert!(matches!(err, L10nError::ResourceParse(_)), "got: {err:?}");
    }

    #[test]
    fn invalid_utf8_is_an_utf8_error() {
        let err = validate_ftl(&[0xff, 0xfe], CONTRACTS).unwrap_err();
        assert!(matches!(err, L10nError::InvalidUtf8(_)), "got: {err:?}");
    }

    /// `VALID`, with `hello`'s value replaced and extra entries appended.
    fn with_hello(value: &str, extra: &str) -> String {
        VALID.replace("hello = Hej { $name }", &format!("hello = {value}")) + extra
    }

    #[test]
    fn a_reference_to_a_missing_message_is_rejected() {
        let ftl = with_hello("{ $name }, se { inbox-link }", "");
        assert_eq!(
            violations(&ftl),
            [ContractViolation::UnknownMessageReference {
                reference: "inbox-link".into(),
                referenced_from: "hello".into(),
            }]
        );
    }

    #[test]
    fn a_reference_to_a_missing_attribute_or_value_is_rejected() {
        let ftl = with_hello(
            "{ $name } { other.title } { attrs-only }",
            "other = Other\nattrs-only =\n    .a = A\n",
        );
        assert_eq!(
            violations(&ftl),
            [
                ContractViolation::UnknownMessageReference {
                    reference: "other.title".into(),
                    referenced_from: "hello".into(),
                },
                ContractViolation::ReferencedMessageHasNoValue {
                    reference: "attrs-only".into(),
                    referenced_from: "hello".into(),
                },
            ]
        );
    }

    #[test]
    fn a_referenced_message_cannot_use_element_variables() {
        // `$icon` is an `(Element)` slot of `notice`, never passed as an
        // argument, so `help` can't resolve it.
        let ftl = VALID.replace("se { -privacy-link }", "se { -privacy-link } { help }")
            + "help = Klicka { $icon }\n";
        assert_eq!(
            violations(&ftl),
            [ContractViolation::UnknownVariableInReference {
                message: "notice".into(),
                reference: "help".into(),
                variable: "icon".into(),
            }]
        );
    }

    #[test]
    fn term_attributes_must_exist_and_resolve() {
        let selector = |attr: &str| {
            with_hello(
                &format!("{{ $name }} {{ -brand.{attr} ->\n   *[x] y\n}}"),
                "-brand = B\n    .gen = { DATETIME(1) }\n",
            )
        };
        assert_eq!(
            violations(&selector("case")),
            [ContractViolation::UnknownTermAttribute {
                reference: "-brand.case".into(),
                referenced_from: "hello".into(),
            }]
        );
        assert_eq!(
            violations(&selector("gen")),
            [ContractViolation::UnknownFunction {
                function: "DATETIME".into(),
                referenced_from: "-brand.gen".into(),
            }]
        );
    }

    #[test]
    fn a_term_variable_after_a_nested_term_must_be_an_accessor_argument() {
        // fluent-bundle looks `$x` up in the accessor's arguments once `-inner`
        // has been resolved, even though `-outer` is called with `x`.
        let ftl = with_hello(
            "{ $name } { -outer(x: 1) }",
            "-inner = hi\n-outer = { -inner } { $x }\n",
        );
        assert_eq!(
            violations(&ftl),
            [ContractViolation::TermVariableAfterNestedTerm {
                term: "-outer".into(),
                variable: "x".into(),
                message: "hello".into(),
            }]
        );
        // Before the nested term, or when the accessor passes it, it's fine.
        let before = with_hello(
            "{ $name } { -outer(x: 1) }",
            "-inner = hi\n-outer = { $x } { -inner }\n",
        );
        validate_ftl(before.as_bytes(), CONTRACTS).unwrap();
        let passed = with_hello(
            "{ $name } { -outer }",
            "-inner = hi\n-outer = { -inner } { $name }\n",
        );
        validate_ftl(passed.as_bytes(), CONTRACTS).unwrap();
    }

    #[test]
    fn a_term_variable_after_a_message_reaching_a_term_is_rejected() {
        // Direct message -> term hop inside a term.
        let direct = with_hello(
            "{ $name } { -t(x: 1) }",
            "-n = N
m = { -n }
-t = { m } { $x }
",
        );
        assert_eq!(
            violations(&direct),
            [ContractViolation::TermVariableAfterNestedTerm {
                term: "-t".into(),
                variable: "x".into(),
                message: "hello".into(),
            }]
        );

        // Transitive message -> message -> term hop inside a term.
        let transitive = with_hello(
            "{ $name } { -t(x: 1) }",
            "-n = N
m2 = { -n }
m1 = { m2 }
-t = { m1 } { $x }
",
        );
        assert_eq!(
            violations(&transitive),
            [ContractViolation::TermVariableAfterNestedTerm {
                term: "-t".into(),
                variable: "x".into(),
                message: "hello".into(),
            }]
        );

        // Re-using an already-visited message that reaches a term in a second term.
        let reused = with_hello(
            "{ $name } { -t1 } { -t2(x: 1) }",
            "-n = N
m = { -n }
-t1 = { m }
-t2 = { m } { $x }
",
        );
        assert_eq!(
            violations(&reused),
            [ContractViolation::TermVariableAfterNestedTerm {
                term: "-t2".into(),
                variable: "x".into(),
                message: "hello".into(),
            }]
        );

        // A message that does NOT reach any term does not clobber the term's local args.
        let plain = with_hello(
            "{ $name } { -t(x: 1) }",
            "m = plain
-t = { m } { $x }
",
        );
        validate_ftl(plain.as_bytes(), CONTRACTS).unwrap();
    }

    #[test]
    fn a_missing_message_is_found_through_a_chain_of_references() {
        let ftl = with_hello(
            "{ $name } { a }",
            "a = { b }\nb = { -t }\n-t = { missing }\n",
        );
        assert_eq!(
            violations(&ftl),
            [ContractViolation::UnknownMessageReference {
                reference: "missing".into(),
                referenced_from: "-t".into(),
            }]
        );
    }

    #[test]
    fn a_function_other_than_number_is_rejected() {
        let ftl = with_hello("{ $name } { DATETIME($name) } { NUMBER(3) }", "");
        assert_eq!(
            violations(&ftl),
            [ContractViolation::UnknownFunction {
                function: "DATETIME".into(),
                referenced_from: "hello".into(),
            }]
        );
    }

    #[test]
    fn reference_cycles_are_rejected() {
        let ftl = with_hello("{ $name } { a }", "a = { b }\nb = { a }\n");
        assert_eq!(
            violations(&ftl),
            [ContractViolation::CyclicReference {
                cycle: vec!["a".into(), "b".into(), "a".into()],
            }]
        );

        let ftl = with_hello("{ $name } { -a }", "-a = { -b }\n-b = { -a }\n");
        assert_eq!(
            violations(&ftl),
            [ContractViolation::CyclicReference {
                cycle: vec!["-a".into(), "-b".into(), "-a".into()],
            }]
        );
    }

    #[test]
    fn a_referenced_message_may_only_use_the_accessors_variables() {
        // `greeting` sees `hello`'s arguments: `$name` is passed, `$title` isn't.
        let ftl = with_hello("{ greeting }", "greeting = Hi { $title } { $name }\n");
        assert_eq!(
            violations(&ftl),
            [ContractViolation::UnknownVariableInReference {
                message: "hello".into(),
                reference: "greeting".into(),
                variable: "title".into(),
            }]
        );
        // A term's variables are its own arguments, not the accessor's.
        let ftl = with_hello("{ $name } { -t(x: 1) }", "-t = { $x }\n");
        validate_ftl(ftl.as_bytes(), CONTRACTS).unwrap();
    }

    #[test]
    fn working_references_and_unused_broken_entries_pass() {
        let ftl = with_hello(
            "{ greeting } { other.title } { NUMBER(2) }",
            "greeting = Hi { $name }\nother = O\n    .title = T\n\
             unused = { missing } { DATETIME(1) }\n",
        );
        validate_ftl(ftl.as_bytes(), CONTRACTS).unwrap();
    }

    #[test]
    fn a_bool_misused_in_a_referenced_message_is_reported_once() {
        let contract = |message| MessageContract {
            message,
            attribute: None,
            vars: &["on"],
            bool_vars: &["on"],
            elements: &[],
        };
        // Found through `status` and in `state`'s own contract.
        let contracts = [contract("status"), contract("state")];
        let err = validate_ftl(b"status = { state }\nstate = Is { $on }\n", &contracts);
        let Err(L10nError::Validation { violations }) = err else {
            panic!("expected a Validation error, got {err:?}");
        };
        assert_eq!(
            violations,
            [ContractViolation::BoolReferenceOutsideSelector {
                message: "state".into(),
                attribute: None,
                variable: "on".into(),
            }]
        );
        let ok = "status = { state }\nstate = { $on ->\n    [true] on\n   *[false] off\n}\n";
        validate_ftl(ok.as_bytes(), &contracts).unwrap();
    }

    /// The violations of a `status` accessor with the `(Bool)` argument `$on`.
    fn bool_violations(ftl: &str) -> Vec<ContractViolation> {
        let contract = MessageContract {
            message: "status",
            attribute: None,
            vars: &["on"],
            bool_vars: &["on"],
            elements: &[],
        };
        match validate_ftl(ftl.as_bytes(), &[contract]) {
            Ok(()) => vec![],
            Err(L10nError::Validation { violations }) => violations,
            Err(other) => panic!("expected a Validation error, got {other:?}"),
        }
    }

    #[test]
    fn a_bool_after_a_nested_term_must_be_a_selector() {
        // After `-n`, fluent-bundle looks `$on` up in the accessor's arguments.
        let outside = |message: &str| {
            vec![ContractViolation::BoolReferenceOutsideSelector {
                message: message.into(),
                attribute: None,
                variable: "on".into(),
            }]
        };
        let found = bool_violations("status = { -t }\n-n = N\n-t = { -n } { $on }\n");
        assert_eq!(found, outside("-t"));
        assert!(
            found[0].to_string().starts_with("term '-t' "),
            "{}",
            found[0]
        );
        // Also through a message the term references.
        assert_eq!(
            bool_violations("status = { -t }\n-n = N\n-t = { -n } { m }\nm = { $on }\n"),
            outside("m"),
        );
        // Before `-n` it's the term's own argument, and a selector is fine.
        for t in [
            "{ $on } { -n }",
            "{ -n } { $on ->\n    [true] on\n   *[false] off\n}",
        ] {
            let ftl = format!("status = {{ -t }}\n-n = N\n-t = {t}\n");
            assert_eq!(bool_violations(&ftl), [], "{t}");
        }
    }

    #[test]
    fn a_message_after_a_nested_term_sees_the_accessors_arguments() {
        let ftl = "status = { -t(x: 1) }\n-n = N\n-t = { -n } { m }\nm = { $x }\n";
        // Formatting really fails, so rejecting it is right.
        let bundle = crate::prelude::L10nBundle::new("en", ftl).unwrap();
        assert!(bundle.msg("status", None).is_err());
        assert_eq!(
            bool_violations(ftl),
            [ContractViolation::UnknownVariableInReference {
                message: "status".into(),
                reference: "m".into(),
                variable: "x".into(),
            }]
        );
    }

    #[test]
    fn a_nested_term_only_affects_what_follows_it_in_its_own_variant() {
        // `m` is reached without resolving `-n`, so it sees the term's `$x`.
        let ftl = "status = { -t(c: \"b\", x: \"X\") }\n-n = N\nm = { $x }\n\
                   -t = { $c ->\n    [a] { -n }\n   *[b] { m }\n}\n";
        let bundle = crate::prelude::L10nBundle::new_without_isolation("en", ftl).unwrap();
        assert_eq!(bundle.msg("status", None).unwrap(), "X");
        assert_eq!(bool_violations(ftl), []);

        // After the whole select, `-n` may have been resolved.
        let after = ftl.replace("*[b] { m }\n}", "*[b] b\n} { m }");
        assert_eq!(bool_violations(&after).len(), 1);
    }

    #[test]
    fn a_term_may_use_its_own_variable_before_a_nested_term() {
        // The first `$on` is the term's own, the second the accessor's.
        let ftl = "status = { -t(on: \"own\") }\n-n = N\n\
                   -t = { $on } { -n } { $on ->\n    [true] on\n   *[false] off\n}\n";
        let bundle = crate::prelude::L10nBundle::new_without_isolation("en", ftl).unwrap();
        let mut args = crate::prelude::FluentArgs::new();
        args.set("on", "true");
        assert_eq!(bundle.msg("status", Some(args)).unwrap(), "own N on");
        assert_eq!(bool_violations(ftl), []);
    }

    #[test]
    fn a_referenced_bool_selector_needs_only_one_of_the_keys() {
        let with_keys = |a: &str, b: &str| {
            bool_violations(&format!(
                "status = {{ state }}\nstate = {{ $on ->\n    [{a}] A\n   *[{b}] B\n}}\n"
            ))
        };
        // The default variant covers the other value.
        assert_eq!(with_keys("true", "other"), []);
        assert_eq!(with_keys("false", "other"), []);
        // Both values pick the default: neither matches a key, or the one that
        // does matches the default's.
        for (a, b) in [("yes", "no"), ("off", "false"), ("off", "true")] {
            assert_eq!(
                with_keys(a, b),
                [ContractViolation::BoolSelectorMismatch {
                    message: "state".into(),
                    attribute: None,
                    variable: "on".into(),
                    found: vec![a.into(), b.into()],
                }]
            );
        }
    }

    /// What `status` renders in `ftl` with the given argument.
    fn render(ftl: &str, name: &'static str, value: &'static str) -> Result<String, L10nError> {
        let bundle = crate::prelude::L10nBundle::new_without_isolation("en", ftl).unwrap();
        let mut args = crate::prelude::FluentArgs::new();
        args.set(name, value);
        bundle.msg("status", Some(args))
    }

    #[test]
    fn bool_selectors_are_accepted_exactly_when_fluent_tells_the_values_apart() {
        const KEYS: [&str; 4] = ["true", "false", "on", "other"];
        // Every selector with one to three variants and every choice of default.
        let mut key_lists: Vec<Vec<&str>> = vec![vec![]];
        let mut selects = Vec::new();
        for _ in 0..3 {
            key_lists = key_lists
                .iter()
                .flat_map(|keys| KEYS.map(|key| [keys.as_slice(), &[key]].concat()))
                .collect();
            for keys in &key_lists {
                for default in 0..keys.len() {
                    let variants: String = keys
                        .iter()
                        .enumerate()
                        .map(|(i, key)| {
                            let star = if i == default { "*" } else { "" };
                            format!("    {star}[{key}] V{i}\n")
                        })
                        .collect();
                    selects.push(format!("{{ $on ->\n{variants}}}"));
                }
            }
        }
        // The ways a pattern other than the accessor's own sees its arguments.
        for (shape, before) in [
            ("a message", "status = { m }\nm = "),
            ("two messages", "status = { a }\na = { m }\nm = "),
            (
                "a message after a nested term",
                "status = { -t }\n-n = N\n-t = { -n } { m }\nm = ",
            ),
            (
                "a term after a message with a nested term",
                "status = { -t }\n-n = N\nhidden = { -n }\n-t = { hidden } ",
            ),
            (
                "a term after a nested term",
                "status = { -t }\n-n = N\n-t = { -n } ",
            ),
        ] {
            for select in &selects {
                let ftl = format!("{before}{select}\n");
                let differs =
                    render(&ftl, "on", "true").unwrap() != render(&ftl, "on", "false").unwrap();
                // With only a default, no distinction is meant.
                let single = select.matches('[').count() == 1;
                assert_eq!(
                    bool_violations(&ftl).is_empty(),
                    single || differs,
                    "{shape}: {ftl}"
                );
            }
        }
    }

    #[test]
    fn violations_render_readably() {
        let ftl = VALID.replace("{ $name }", "{ $nom }");
        let err = validate_ftl(ftl.as_bytes(), CONTRACTS).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("message 'hello' references unknown variable '$nom'"),
            "got: {text}"
        );
    }
}

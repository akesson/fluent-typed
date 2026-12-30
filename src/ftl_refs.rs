//! Shared FTL pattern-reference utilities.
//!
//! Used by both the build-time cross-locale analysis (every locale is checked
//! against the default locale's contract) and the runtime validation of
//! external `.ftl` translations ([`validate_ftl`](crate::validate_ftl)).
//! Keeping a single reference walker and a single compatibility check
//! guarantees the two checks cannot drift apart: an external translation is
//! held to exactly the rules a build-time locale is held to.

use std::collections::HashSet;
use std::rc::Rc;

use fluent_syntax::ast;

/// A reference in a message pattern: a `$variable`, a `-term`, another
/// message, or a function call.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
pub struct Ref {
    /// The name, without sigil. For a message reference to an attribute it is
    /// `message.attribute` (message ids can't contain `.`).
    pub name: String,
    pub kind: RefKind,
}

#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
pub enum RefKind {
    Variable,
    Term,
    /// `{ -term.attribute }` (name `term.attribute`). Term attributes can
    /// only be selectors, as in `{ -brand.case -> … }`.
    TermAttribute,
    /// `{ other }` or `{ other.attribute }`.
    Message,
    /// `{ NUMBER($x) }`: the function name.
    Function,
}

/// A select expression driven directly by a `$variable`.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
pub struct Selector {
    pub variable: String,
    pub keys: Vec<String>,
}

impl Selector {
    /// Whether this selector exposes exactly the two keys accepted by a
    /// Boolean argument's `"true"` / `"false"` string encoding.
    pub fn has_bool_keys(&self) -> bool {
        self.keys.len() == 2
            && self.keys.iter().any(|key| key == "true")
            && self.keys.iter().any(|key| key == "false")
    }
}

/// One step in resolving a pattern, in the order fluent-bundle takes them.
///
/// The order matters inside a term: fluent-bundle forgets the term's own
/// arguments once another term has been resolved, and looks later variables up
/// in the accessor's arguments. The [`Resolver`](crate::contract::Resolver)
/// follows the steps to know whose arguments a variable is.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Step {
    /// Text outside braces.
    Text,
    /// A string or number in braces.
    Literal,
    Variable {
        name: String,
        usage: Usage,
    },
    /// A term reference; the name is as for [`Ref`]. Its arguments are
    /// resolved first: the positional ones, which are then discarded, and the
    /// named ones, which can be messages and function calls too.
    Term {
        name: String,
        is_attribute: bool,
        positional: Vec<Step>,
        named: Vec<(String, Vec<Step>)>,
    },
    /// A message reference; the name is as for [`Ref`].
    Message(String),
    Function {
        name: String,
        positional: Vec<Step>,
        named: Vec<Step>,
    },
    /// The selector, then *one* of the variants.
    Select {
        /// How the selector's text is used: [`Usage::Selector`].
        usage: Usage,
        selector: Vec<Step>,
        variants: Vec<Vec<Step>>,
    },
}

impl Step {
    /// How many steps `steps` have, with those inside them.
    pub fn count(steps: &[Step]) -> usize {
        let inside = |step: &Step| match step {
            Step::Text | Step::Literal | Step::Variable { .. } | Step::Message(_) => 0,
            Step::Term {
                positional, named, ..
            } => Self::count(positional) + named.iter().map(|(_, s)| Self::count(s)).sum::<usize>(),
            Step::Function {
                positional, named, ..
            } => Self::count(positional) + Self::count(named),
            Step::Select {
                selector, variants, ..
            } => Self::count(selector) + variants.iter().map(|v| Self::count(v)).sum::<usize>(),
        };
        steps.iter().map(|step| 1 + inside(step)).sum()
    }
}

/// What a pattern uses a variable for.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone)]
pub enum Usage {
    /// Shown as it is.
    Text,
    /// Formatted by `NUMBER()`.
    Number,
    /// Selecting a variant, by the variants' keys.
    Selector {
        keys: Vec<String>,
        /// The index in `keys` of the default variant.
        default: usize,
    },
}

impl Usage {
    /// How many keys it has to be described with, at least one.
    pub fn size(&self) -> usize {
        match self {
            Self::Selector { keys, .. } => keys.len(),
            Self::Text | Self::Number => 1,
        }
    }
}

/// How a value gets to where it's used.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy)]
pub enum Route {
    /// As the variable itself.
    Direct,
    /// As the text of a message or term, as in `-t(x: m)` with `m = { $n }`,
    /// which makes even a number a string.
    AsText,
    /// With other text around it, as in `m = the { $n }`.
    InText,
    /// In some variants of a select, so the text can also be something else.
    Sometimes,
}

/// What a variable is used for, and how its value gets there.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone)]
pub struct Use {
    pub usage: Rc<Usage>,
    pub route: Route,
}

impl Use {
    /// Whether a Boolean argument can be used like this: only in a selector,
    /// where its two values pick different variants. One key is enough, unless
    /// it's the default's: that variant is also what the other value picks.
    pub fn suits_bool(&self) -> bool {
        let Usage::Selector { keys, default } = &*self.usage else {
            return false;
        };
        let picked = |value: &str| keys.iter().position(|k| k == value).unwrap_or(*default);
        // With only a default, no distinction is meant.
        match self.route {
            Route::Direct | Route::AsText => keys.len() == 1 || picked("true") != picked("false"),
            Route::InText => keys.len() == 1,
            Route::Sometimes => true,
        }
    }
}

/// Every step in resolving `pattern`, **independent of comments**. Walks
/// selects (selector and every variant body), call arguments and nested
/// placeables.
pub fn find_steps(pattern: &ast::Pattern<&str>) -> Vec<Step> {
    let mut steps = Vec::new();
    pattern_steps(pattern, &mut steps);
    steps
}

/// The references in `steps` (`$variable`, `-term`, message, function), in
/// document order, together with the selectors. The references are
/// intentionally not deduplicated, so a repeated reference (e.g. the same
/// `(Element)` used twice) is preserved.
pub fn refs_and_selectors(steps: &[Step]) -> (Vec<Ref>, Vec<Selector>) {
    fn visit(steps: &[Step], refs: &mut Vec<Ref>, selectors: &mut Vec<Selector>) {
        for step in steps {
            let (name, kind) = match step {
                Step::Variable { name, usage } => {
                    if let Usage::Selector { keys, .. } = usage {
                        selectors.push(Selector {
                            variable: name.clone(),
                            keys: keys.clone(),
                        });
                    }
                    (name, RefKind::Variable)
                }
                Step::Term {
                    name,
                    is_attribute: true,
                    ..
                } => (name, RefKind::TermAttribute),
                Step::Term { name, .. } => (name, RefKind::Term),
                Step::Message(name) => (name, RefKind::Message),
                Step::Function { name, .. } => (name, RefKind::Function),
                Step::Text | Step::Literal => continue,
                Step::Select {
                    selector, variants, ..
                } => {
                    visit(selector, refs, selectors);
                    for variant in variants {
                        visit(variant, refs, selectors);
                    }
                    continue;
                }
            };
            refs.push(Ref {
                name: name.clone(),
                kind,
            });
            match step {
                Step::Term {
                    positional, named, ..
                } => {
                    visit(positional, refs, selectors);
                    for (_, argument) in named {
                        visit(argument, refs, selectors);
                    }
                }
                Step::Function {
                    positional, named, ..
                } => {
                    visit(positional, refs, selectors);
                    visit(named, refs, selectors);
                }
                _ => {}
            }
        }
    }
    let (mut refs, mut selectors) = (Vec::new(), Vec::new());
    visit(steps, &mut refs, &mut selectors);
    (refs, selectors)
}

fn pattern_steps(pattern: &ast::Pattern<&str>, steps: &mut Vec<Step>) {
    for element in &pattern.elements {
        match element {
            ast::PatternElement::Placeable { expression } => expression_steps(expression, steps),
            ast::PatternElement::TextElement { .. } => steps.push(Step::Text),
        }
    }
}

fn expression_steps(expression: &ast::Expression<&str>, steps: &mut Vec<Step>) {
    match expression {
        ast::Expression::Inline(inline) => inline_steps(inline, Usage::Text, steps),
        ast::Expression::Select { selector, variants } => {
            let usage = Usage::Selector {
                keys: variants
                    .iter()
                    .map(|variant| match variant.key {
                        ast::VariantKey::Identifier { name } => name.to_owned(),
                        ast::VariantKey::NumberLiteral { value } => value.to_owned(),
                    })
                    .collect(),
                // The parser guarantees that there is one.
                default: variants.iter().position(|v| v.default).unwrap_or(0),
            };
            let mut selector_steps = Vec::new();
            match selector_variable(selector) {
                Some(variable) => selector_steps.push(Step::Variable {
                    name: variable.to_owned(),
                    usage: usage.clone(),
                }),
                None => inline_steps(selector, Usage::Text, &mut selector_steps),
            }
            steps.push(Step::Select {
                usage,
                selector: selector_steps,
                variants: variants.iter().map(|v| find_steps(&v.value)).collect(),
            });
        }
    }
}

/// `usage` is what a variable found directly here is used for.
fn inline_steps(inline: &ast::InlineExpression<&str>, usage: Usage, steps: &mut Vec<Step>) {
    match inline {
        ast::InlineExpression::VariableReference { id } => steps.push(Step::Variable {
            name: id.name.to_owned(),
            usage,
        }),
        ast::InlineExpression::TermReference {
            id,
            attribute,
            arguments,
        } => {
            let (mut positional, mut named) = (Vec::new(), Vec::new());
            if let Some(arguments) = arguments {
                for argument in &arguments.positional {
                    inline_steps(argument, Usage::Text, &mut positional);
                }
                for argument in &arguments.named {
                    let mut steps = Vec::new();
                    inline_steps(&argument.value, Usage::Text, &mut steps);
                    named.push((argument.name.name.to_owned(), steps));
                }
            }
            steps.push(Step::Term {
                name: reference_name(id, attribute.as_ref()),
                is_attribute: attribute.is_some(),
                positional,
                named,
            });
        }
        ast::InlineExpression::FunctionReference { id, arguments } => {
            let (mut positional, mut named) = (Vec::new(), Vec::new());
            let usage = if id.name == "NUMBER" {
                Usage::Number
            } else {
                Usage::Text
            };
            for argument in &arguments.positional {
                inline_steps(argument, usage.clone(), &mut positional);
            }
            // The named ones are options.
            for argument in &arguments.named {
                inline_steps(&argument.value, Usage::Text, &mut named);
            }
            steps.push(Step::Function {
                name: id.name.to_owned(),
                positional,
                named,
            });
        }
        ast::InlineExpression::MessageReference { id, attribute } => {
            steps.push(Step::Message(reference_name(id, attribute.as_ref())));
        }
        ast::InlineExpression::Placeable { expression } => expression_steps(expression, steps),
        ast::InlineExpression::StringLiteral { .. }
        | ast::InlineExpression::NumberLiteral { .. } => steps.push(Step::Literal),
    }
}

fn reference_name(id: &ast::Identifier<&str>, attribute: Option<&ast::Identifier<&str>>) -> String {
    match attribute {
        Some(a) => format!("{}.{}", id.name, a.name),
        None => id.name.to_owned(),
    }
}

fn selector_variable<'a>(inline: &'a ast::InlineExpression<&'a str>) -> Option<&'a str> {
    match inline {
        ast::InlineExpression::VariableReference { id } => Some(id.name),
        ast::InlineExpression::Placeable { expression } => match expression.as_ref() {
            ast::Expression::Inline(inline) => selector_variable(inline),
            ast::Expression::Select { .. } => None,
        },
        _ => None,
    }
}

/// Why a candidate pattern is incompatible with a message contract.
#[derive(Debug, PartialEq, Eq)]
pub enum RefsIncompat {
    /// The pattern references a variable that is not a contract argument.
    /// Such a variable would be unfilled at runtime and fail to format.
    UnknownVariable { variable: String },
    /// The `(Element)` marker sequence of the pattern does not match the
    /// contract's, so the segment split would not line up.
    ElementMismatch {
        expected: Vec<(String, RefKind)>,
        found: Vec<(String, RefKind)>,
    },
    /// A Boolean variable drives a selector without exactly the `true` and
    /// `false` keys expected by its string encoding.
    BoolSelectorMismatch {
        variable: String,
        found: Vec<String>,
    },
    /// A Boolean variable is referenced outside a select expression. Its
    /// string encoding would otherwise render as an untranslated literal.
    BoolReferenceOutsideSelector { variable: String },
}

/// Check a candidate pattern's references against a message contract.
///
/// `vars` are the contract's argument names and `elements` its exact
/// `(Element)` marker sequence (empty for a plain message); `refs` are the
/// candidate pattern's references as returned by [`refs_and_selectors`].
///
/// A plain message is compatible when every variable it references is a known
/// contract argument (referencing *fewer* is fine — a translation may not need
/// every argument). An element message additionally requires the element
/// markers to appear exactly as in the contract, in name, kind and order, so
/// that the runtime segment split produces the same slots.
pub fn check_refs(
    vars: &[&str],
    bool_vars: &[&str],
    elements: &[(&str, RefKind)],
    refs: &[Ref],
    selectors: &[Selector],
) -> Result<(), Vec<RefsIncompat>> {
    let mut incompatibilities = Vec::new();

    if !elements.is_empty() {
        let element_names: Vec<&str> = elements.iter().map(|(n, _)| *n).collect();
        let found: Vec<(String, RefKind)> = refs
            .iter()
            .filter(|r| matches!(r.kind, RefKind::Variable | RefKind::Term))
            .filter(|r| element_names.contains(&r.name.as_str()))
            .map(|r| (r.name.clone(), r.kind))
            .collect();
        let expected: Vec<(String, RefKind)> =
            elements.iter().map(|(n, k)| (n.to_string(), *k)).collect();
        if expected != found {
            incompatibilities.push(RefsIncompat::ElementMismatch { expected, found });
        }
        // Non-element variables fall through to the argument check below.
        let mut unknown = HashSet::new();
        for r in refs {
            if r.kind == RefKind::Variable
                && !element_names.contains(&r.name.as_str())
                && !vars.contains(&r.name.as_str())
                && unknown.insert(r.name.as_str())
            {
                incompatibilities.push(RefsIncompat::UnknownVariable {
                    variable: r.name.clone(),
                });
            }
        }
    } else {
        let mut unknown = HashSet::new();
        for r in refs {
            if r.kind == RefKind::Variable
                && !vars.contains(&r.name.as_str())
                && unknown.insert(r.name.as_str())
            {
                incompatibilities.push(RefsIncompat::UnknownVariable {
                    variable: r.name.clone(),
                });
            }
        }
    }

    for variable in bool_vars {
        let reference_count = refs
            .iter()
            .filter(|r| r.kind == RefKind::Variable && r.name == *variable)
            .count();
        let selector_count = selectors
            .iter()
            .filter(|selector| selector.variable == *variable)
            .count();
        if reference_count != selector_count {
            incompatibilities.push(RefsIncompat::BoolReferenceOutsideSelector {
                variable: (*variable).to_owned(),
            });
        }
    }

    for selector in selectors
        .iter()
        .filter(|selector| bool_vars.contains(&selector.variable.as_str()))
    {
        if !selector.has_bool_keys() {
            incompatibilities.push(RefsIncompat::BoolSelectorMismatch {
                variable: selector.variable.clone(),
                found: selector.keys.clone(),
            });
        }
    }

    if incompatibilities.is_empty() {
        Ok(())
    } else {
        Err(incompatibilities)
    }
}

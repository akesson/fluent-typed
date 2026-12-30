//! A check on how deeply an `.ftl` file nests, before it is parsed.
//!
//! fluent-syntax's parser recurses once per nested `{` and `(`. A small file can
//! nest thousands, and the stack overflow aborts the process.

use crate::error::L10nError;

/// How deeply `{` and `(` can nest. Nothing useful comes near: fluent-bundle
/// formats at most 100 placeables in one message.
pub(crate) const MAX_NESTING: usize = 100;

/// The 1-based line where the first message or term starts that nests deeper
/// than [`MAX_NESTING`].
///
/// This follows the parser as far as nesting goes. After a syntax error, the
/// parser continues at the next line that looks like an entry, whatever came
/// before. So each such line is scanned on its own, up to where the parser is
/// done with the entry or gives up on it, which keeps this linear.
pub(crate) fn find_too_deep(ftl: &str) -> Option<usize> {
    let ftl = ftl.as_bytes();
    let is_too_deep = |start: usize| {
        entry_pattern(&ftl[start..]).is_some_and(|p| depth(p, MAX_NESTING) > MAX_NESTING)
    };
    line_starts(ftl).position(is_too_deep).map(|i| i + 1)
}

/// Reject `ftl` if parsing it could overflow the stack.
pub(crate) fn check_nesting(ftl: &str) -> Result<(), L10nError> {
    let Some(line) = find_too_deep(ftl) else {
        return Ok(());
    };
    Err(L10nError::ResourceParse(vec![format!(
        "{} (in the entry starting at line {line})",
        too_deep_message()
    )]))
}

/// What's wrong with an entry that [`find_too_deep`] finds.
pub(crate) fn too_deep_message() -> String {
    format!("Braces or parentheses are nested more than {MAX_NESTING} levels deep")
}

/// The offset of every line.
fn line_starts(ftl: &[u8]) -> impl Iterator<Item = usize> {
    let newlines = ftl.iter().enumerate().filter(|(_, b)| **b == b'\n');
    std::iter::once(0).chain(newlines.map(|(i, _)| i + 1))
}

/// What follows the `=` of the message or term that `line` starts, if any.
fn entry_pattern(line: &[u8]) -> Option<&[u8]> {
    let id = line.strip_prefix(b"-").unwrap_or(line);
    if !id.first()?.is_ascii_alphabetic() {
        return None;
    }
    let is_id = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    let after_id = &id[id.iter().position(|b| !is_id(b))?..];
    let after_blank = &after_id[after_id.iter().position(|b| *b != b' ')?..];
    after_blank.strip_prefix(b"=")
}

/// How deeply the entry whose pattern starts here nests, counting to just past
/// `limit`.
fn depth(pattern: &[u8], limit: usize) -> usize {
    let mut deepest = 0;
    // For each open `{` or `(`, whether text follows rather than an expression:
    // the variants after a `->`.
    let mut open: Vec<bool> = Vec::new();
    let mut i = 0;
    while let Some(&byte) = pattern.get(i) {
        i += 1;
        let next = pattern.get(i);
        if open.last().copied().unwrap_or(true) {
            match byte {
                b'{' => open.push(false),
                b'}' if open.pop().is_none() => return deepest,
                // The parser skips newlines around a variant's key.
                b'[' if !open.is_empty() => i += key_len(&pattern[i..]),
                // Text on a further line is indented, so this is the next entry.
                b'\n' if next.is_some_and(|b| b.is_ascii_alphabetic() || b"-#".contains(b)) => {
                    return deepest;
                }
                _ => {}
            }
        } else {
            match byte {
                b'{' | b'(' => open.push(false),
                b'}' | b')' => {
                    open.pop();
                }
                b'-' if next == Some(&b'>') => {
                    open.pop();
                    open.push(true);
                }
                b'"' => match string_len(&pattern[i..]) {
                    Some(len) => i += len,
                    None => return deepest,
                },
                // Not in an expression: the next entry or comment.
                b'=' | b'#' => return deepest,
                _ => {}
            }
        }
        deepest = deepest.max(open.len());
        if deepest > limit {
            break;
        }
    }
    deepest
}

/// The length of what can be a variant's key after its `[`, or 0 if it isn't
/// closed.
fn key_len(key: &[u8]) -> usize {
    let is_key = |b: &u8| b.is_ascii_alphanumeric() || b"-_. \r\n".contains(b);
    let len = key.iter().position(|b| !is_key(b)).unwrap_or(0);
    if key.get(len) == Some(&b']') { len } else { 0 }
}

/// The length of a string literal after its opening quote, with the closing
/// one. `None` if it isn't closed on the same line.
fn string_len(string: &[u8]) -> Option<usize> {
    let mut i = 0;
    loop {
        match string.get(i)? {
            b'"' => return Some(i + 1),
            b'\n' => return None,
            b'\\' if string.get(i + 1) != Some(&b'\n') => i += 2,
            _ => i += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluent_syntax::ast::{
        Entry, Expression, InlineExpression as Inline, Pattern, PatternElement,
    };
    use fluent_syntax::parser;

    fn is_rejected(ftl: &str) -> bool {
        find_too_deep(ftl).is_some()
    }

    fn select(depth: usize, inner: &str) -> String {
        let open = "{ $x ->\n    [a] text \"\n   *[b] ( ".repeat(depth);
        format!("{open}{inner}{}", "\n}".repeat(depth))
    }

    #[test]
    fn the_limit_is_on_nesting() {
        for (open, close) in [("{ ", " }"), ("{", "}"), ("{\n", "\n}"), ("{\r\n ", "}")] {
            let nest = |n: usize| format!("a = {}$x{}\n", open.repeat(n), close.repeat(n));
            assert!(parser::parse(nest(100).as_str()).is_ok());
            assert!(!is_rejected(&nest(100)), "{open:?}");
            assert!(is_rejected(&nest(101)), "{open:?}");
        }
        // Calls, also with names at the start of a line.
        for call in ["NUMBER(", "NUMBER(\n", "NUMBER (\n"] {
            let nest = |n: usize| format!("a = {{ {}1{} }}\n", call.repeat(n), ")".repeat(n));
            assert!(parser::parse(nest(99).as_str()).is_ok());
            assert!(!is_rejected(&nest(99)), "{call:?}");
            assert!(is_rejected(&nest(100)), "{call:?}");
        }
        let nested = |n: usize| format!("a =\n    .b = {}\n", select(n, "x"));
        assert!(parser::parse(nested(100).as_str()).is_ok());
        assert!(!is_rejected(&nested(100)));
        assert!(is_rejected(&nested(101)));
    }

    #[test]
    fn braces_that_do_not_nest_are_fine() {
        let ftl = [
            "a = { \"{\" }{ \"(\" } ( ( \n".repeat(200),
            format!("# {}\n", "{".repeat(200)),
            format!("b = {{ \"{{\" }}(\n    {}\n", "( { $x }".repeat(200)),
            format!("c = {{ \"{}\\\"{{\" }}\n", "{(".repeat(200)),
        ]
        .concat();
        assert!(parser::parse(ftl.as_str()).is_ok());
        assert!(!is_rejected(&ftl));
    }

    /// The parser skips newlines around a variant's key.
    #[test]
    fn a_variant_key_can_be_on_its_own_line() {
        for key in ["\na", "\n\r\n a\n", "\n-1.5", "\n1\n"] {
            let nest = |n: usize| {
                format!(
                    "a = {{ $x ->\n *[{key}] {}1{}\n}}\n",
                    "{".repeat(n),
                    "}".repeat(n)
                )
            };
            assert!(parser::parse(nest(99).as_str()).is_ok(), "{key:?}");
            assert!(!is_rejected(&nest(99)), "{key:?}");
            assert!(is_rejected(&nest(100)), "{key:?}");
        }
    }

    /// The parser recovers from an error at the next entry, so nothing before
    /// it may hide what's nested there.
    #[test]
    fn a_syntax_error_does_not_hide_nesting() {
        let deep = format!("b = {}\n", "{".repeat(101));
        for broken in [
            "a = { $x\n",
            "a = { \"\n",
            "a = { \"\\\n",
            "a = { $x ->\n",
            "a = { $x ->\n    [a] x \"\n",
            "a = }\n",
            "a = { FOO(\n",
            "a = { ) } (\n",
            "a\n",
            "- = x\n",
            "a = { b\n",
            "# \"{\n",
            "   .x = {\n",
            "a = x\r\n",
        ] {
            assert!(is_rejected(&format!("{broken}{deep}")), "{broken:?}");
            assert_eq!(
                find_too_deep(&format!("{broken}{deep}")),
                Some(broken.matches('\n').count() + 1),
                "{broken:?}"
            );
            assert!(!is_rejected(&broken.repeat(500)), "{broken:?}");
        }
    }

    fn parsed_depth(pattern: &Pattern<&str>) -> usize {
        fn inline(e: &Inline<&str>) -> usize {
            match e {
                Inline::Placeable { expression: e } => 1 + expression(e),
                Inline::FunctionReference { arguments: a, .. }
                | Inline::TermReference {
                    arguments: Some(a), ..
                } => {
                    let named = a.named.iter().map(|n| inline(&n.value));
                    1 + a
                        .positional
                        .iter()
                        .map(inline)
                        .chain(named)
                        .max()
                        .unwrap_or(0)
                }
                _ => 0,
            }
        }
        fn expression(e: &Expression<&str>) -> usize {
            match e {
                Expression::Inline(e) => inline(e),
                Expression::Select { selector, variants } => {
                    let variants = variants.iter().map(|v| parsed_depth(&v.value));
                    inline(selector).max(variants.max().unwrap_or(0))
                }
            }
        }
        let elements = pattern.elements.iter().map(|e| match e {
            PatternElement::Placeable { expression: e } => 1 + expression(e),
            PatternElement::TextElement { .. } => 0,
        });
        elements.max().unwrap_or(0)
    }

    /// Generated files, valid or not, against the depth the parser reaches.
    #[test]
    fn it_agrees_with_the_parser() {
        const PARTS: &[&str] = &[
            "{",
            "}",
            "{ ",
            " }",
            "(",
            ")",
            "\"",
            "\\\"",
            "$x",
            " -> \n",
            "\n   *[a] ",
            "\n",
            "\n  ",
            "NUMBER(",
            "-t(x: 1)",
            "a",
            "a = ",
            "\nb = ",
            "\n-t = ",
            "\n#",
            "\n  .c = ",
            "{ { $x } }",
            "{ NUMBER($x) }",
            "{ -t(x: 1) }",
            "{ NUMBER(-t(1), ",
            "$x) }",
            "{ { ",
            " } }",
            "{ $x }",
            "{ $x ->\n   *[a] ",
            "{ $x ->\n *[\na] ",
            "[\n-1.5\n] ",
            "[",
            "]",
            "*",
            "-",
            "->",
            "1",
            ", ",
            "\r\n",
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let (mut valid, mut nested, mut entered) = (0, 0, 0);
        for _ in 0..40_000 {
            let mut ftl = "a = ".to_string();
            for _ in 0..random(14) {
                ftl.push_str(PARTS[random(PARTS.len())]);
            }
            let (resource, is_valid) = match parser::parse(ftl.as_str()) {
                Ok(resource) => (resource, true),
                Err((resource, _)) => (resource, false),
            };
            let patterns = resource.body.iter().flat_map(|entry| {
                let (value, attributes) = match entry {
                    Entry::Message(m) => (m.value.as_ref(), &m.attributes[..]),
                    Entry::Term(t) => (Some(&t.value), &t.attributes[..]),
                    _ => (None, &[][..]),
                };
                value.into_iter().chain(attributes.iter().map(|a| &a.value))
            });
            let reached = patterns.map(parsed_depth).max().unwrap_or(0);
            let bytes = ftl.as_bytes();
            let entries = line_starts(bytes).filter_map(|start| entry_pattern(&bytes[start..]));
            let found = entries.map(|p| depth(p, usize::MAX)).max().unwrap_or(0);
            assert!(found >= reached, "{found} < {reached}: {ftl:?}");
            if is_valid {
                assert_eq!(found, reached, "{ftl:?}");
                valid += 1;
                nested += usize::from(reached > 1);
            }

            // What the parser gives up on isn't in its result, but the position of
            // the error shows whether it went into these braces.
            let deep = format!("{ftl}{}1 ", "{".repeat(MAX_NESTING + 1));
            let errors =
                parser::parse(format!("{deep}2 \n").as_str()).map_or_else(|e| e.1, |_| vec![]);
            if errors.iter().any(|e| e.pos.start == deep.len()) {
                assert!(is_rejected(&deep), "{ftl:?}");
                entered += 1;
            }
        }
        assert!(
            valid > 1000 && nested > 50 && entered > 10_000,
            "{valid} {nested} {entered}"
        );
    }
}

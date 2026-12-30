use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use fluent_syntax::ast::{Entry, Resource};
use fluent_syntax::parser::{self, ParserError};

use super::{BuildError, Message};
use crate::build::LineIndex;
use crate::build::infer::infer_arguments;
use crate::build::typed::Id;
use crate::build::utils::ftl_files;
use crate::ftl_refs::{Step, find_steps};
use crate::nesting::{find_too_deep, too_deep_message};

/// A single line of a standalone `#` comment — one that is *not* attached to a
/// message. Used by the linter to flag type annotations detached from their
/// message by a blank line.
#[derive(Debug, Clone)]
pub struct CommentLine {
    pub file: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug)]
pub struct LangBundle {
    pub language_name: Option<String>,
    pub language_id: String,
    pub messages: Vec<Message>,
    pub standalone_comments: Vec<CommentLine>,
    pub ftl: String,
    /// The steps in resolving every term, by name (without `-`), and every term
    /// attribute, by `name.attribute`, for checking that a message's
    /// references resolve. The first definition wins.
    pub term_steps: HashMap<String, Vec<Step>>,
    /// Messages that can't take the arguments of the messages they reference,
    /// with a description of each conflict (see `infer_arguments`).
    pub arg_conflicts: HashMap<Id, Vec<String>>,
}

impl LangBundle {
    #[cfg(any(test, feature = "bench-internals"))]
    pub fn from_ftl(
        ftl: &str,
        name: &str,
        lang: &str,
        deny_duplicate_keys: bool,
    ) -> Result<Self, BuildError> {
        let path = PathBuf::from(name);
        let ast = parse_ftl(ftl, &path)?;
        let lines = LineIndex::new(ftl);
        let mut seen = SeenIds::default();
        let mut errors = Vec::new();
        let mut term_steps = HashMap::new();
        let (mut messages, output) = to_messages(
            &ast,
            deny_duplicate_keys,
            &mut seen,
            &mut term_steps,
            &path,
            &lines,
            &mut errors,
        );
        if !errors.is_empty() {
            return Err(BuildError::collapse(errors));
        }
        let arg_conflicts = infer_arguments(&mut messages, &term_steps);
        Ok(LangBundle {
            language_name: lang_name(&ast),
            language_id: lang.to_string(),
            messages,
            standalone_comments: standalone_comments(&ast, &lines, &path.display().to_string()),
            ftl: output,
            term_steps,
            arg_conflicts,
        })
    }

    /// Load every `.ftl` file of one locale folder. Parse errors, unreadable
    /// files and duplicate keys are *collected* across all files rather than
    /// failing on the first, so a single rebuild surfaces them all.
    pub fn from_folder(
        folder: &Path,
        lang: &str,
        deny_duplicate_keys: bool,
    ) -> Result<Self, Vec<BuildError>> {
        let mut bundle = LangBundle {
            language_name: None,
            language_id: lang.to_string(),
            messages: Vec::new(),
            standalone_comments: Vec::new(),
            ftl: String::new(),
            term_steps: HashMap::new(),
            arg_conflicts: HashMap::new(),
        };
        let mut errors: Vec<BuildError> = Vec::new();

        let mut paths = ftl_files(folder).map_err(|source| {
            vec![BuildError::FtlRead {
                path: folder.to_path_buf(),
                source,
            }]
        })?;
        paths.sort();

        let mut seen = SeenIds::default();

        for path in paths {
            let ftl = match fs::read_to_string(&path) {
                Ok(ftl) => ftl,
                Err(e) => {
                    errors.push(BuildError::FtlRead {
                        path: path.clone(),
                        source: e,
                    });
                    continue;
                }
            };
            let ast = match parse_ftl(&ftl, &path) {
                Ok(ast) => ast,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            let lines = LineIndex::new(&ftl);

            if let Some(lang_name) = lang_name(&ast)
                && bundle.language_name.is_none()
            {
                bundle.language_name = Some(lang_name);
            }
            let name = path.file_stem().unwrap_or_default().to_string_lossy();

            bundle.ftl.push_str(&format!(
                "\n## ########## Resource: {name} ###############\n\n"
            ));
            let file = path.display().to_string();
            bundle
                .standalone_comments
                .extend(standalone_comments(&ast, &lines, &file));

            let (messages, ftl) = to_messages(
                &ast,
                deny_duplicate_keys,
                &mut seen,
                &mut bundle.term_steps,
                &path,
                &lines,
                &mut errors,
            );
            bundle.messages.extend(messages);
            bundle.ftl.push_str(&ftl);
            bundle.ftl.push('\n');
        }

        if errors.is_empty() {
            // Only now: a reference can point into another file.
            bundle.arg_conflicts = infer_arguments(&mut bundle.messages, &bundle.term_steps);
            Ok(bundle)
        } else {
            Err(errors)
        }
    }
}

/// Parse an FTL string, turning any parse errors into a [`BuildError::FtlParse`]
/// that names the file, line and column of each error.
fn parse_ftl<'a>(ftl: &'a str, path: &Path) -> Result<Resource<&'a str>, BuildError> {
    if let Some(line) = find_too_deep(ftl) {
        return Err(BuildError::FtlParse {
            path: path.to_path_buf(),
            errors: vec![format!("{}:{line}: {}", path.display(), too_deep_message())],
        });
    }
    parser::parse(ftl).map_err(|(_, errors)| {
        let lines = LineIndex::new(ftl);
        BuildError::FtlParse {
            path: path.to_path_buf(),
            errors: errors
                .iter()
                .map(|e| format_parse_error(ftl, &lines, path, e))
                .collect(),
        }
    })
}

/// `path:line:column: what went wrong`. The parser reports where it gave up,
/// which can be a line or more after the actual mistake (an unclosed `{` is
/// noticed at the next line), so when the broken entry starts on an earlier
/// line, that line is quoted too.
fn format_parse_error(ftl: &str, lines: &LineIndex, path: &Path, error: &ParserError) -> String {
    // `error.kind` is formatted with `Display` (a human-readable sentence from
    // fluent-syntax), not `Debug`. Positions are raw byte offsets that may land
    // inside a multi-byte character; `LineIndex` handles that.
    let (line, col) = lines.line_col_at_byte(error.pos.start);
    let mut out = format!("{}:{line}:{col}: {}", path.display(), error.kind);
    // The entry's range begins after the previous entry, blank lines included.
    let entry_start = error.slice.as_ref().map(|slice| {
        let text = &ftl.as_bytes()[slice.start.min(ftl.len())..];
        let blank = text.iter().take_while(|b| b.is_ascii_whitespace()).count();
        lines.line_at_byte(slice.start + blank)
    });
    if let Some(start) = entry_start
        && start < line
    {
        out.push_str(&format!(
            " (in the entry starting at line {start}: `{}`)",
            lines.line_text(start).trim()
        ));
    }
    out
}

/// Cross-file bookkeeping for one locale's parse pass: where every term and
/// message was first defined, to detect duplicates and names used for both.
#[derive(Default)]
struct SeenIds {
    term_names: HashMap<String, (PathBuf, usize)>,
    message_names: HashMap<String, (PathBuf, usize)>,
}

/// Parse the messages of one resource file, and return them with the file's
/// contents. A second definition of a message or term is left out of both:
/// fluent-bundle ignores it, attributes included, and refuses the file. With
/// `deny_duplicate_keys`, each is pushed onto `errors` too, rather than aborting,
/// so every duplicate in the locale is reported.
///
/// `seen.term_names` and `seen.message_names` track the bare names seen across
/// every file of the locale so far, so a term and message that share a name
/// can be reported with both source locations. This collision is always an
/// error — fluent-bundle stores terms and messages under the same key and
/// would crash at resource-load time.
fn to_messages(
    ast: &Resource<&str>,
    deny_duplicate_keys: bool,
    seen: &mut SeenIds,
    term_steps: &mut HashMap<String, Vec<Step>>,
    path: &Path,
    lines: &LineIndex,
    errors: &mut Vec<BuildError>,
) -> (Vec<Message>, String) {
    let file = path.display().to_string();
    let mut messages = Vec::new();
    let mut duplicates: Vec<Range<usize>> = Vec::new();
    for (i, entry) in ast.body.iter().enumerate() {
        let mut is_duplicate = |first: Option<&(PathBuf, usize)>, key: String, line: usize| {
            let Some((original, original_line)) = first else {
                return false;
            };
            if deny_duplicate_keys {
                errors.push(BuildError::DuplicateKey {
                    key,
                    original: original.clone(),
                    original_line: *original_line,
                    duplicate: path.to_path_buf(),
                    duplicate_line: line,
                });
            }
            let next = ast.body.get(i + 1).map(|next| first_line(next, lines));
            duplicates.push(line..next.unwrap_or(usize::MAX));
            true
        };
        let m = match entry {
            Entry::Term(t) => {
                let line = lines.line_of(t.id.name);
                let first = seen.term_names.get(t.id.name);
                if is_duplicate(first, format!("-{}", t.id.name), line) {
                    continue;
                }
                if let Some((msg_path, msg_line)) = seen.message_names.get(t.id.name) {
                    errors.push(BuildError::TermMessageCollision {
                        name: t.id.name.to_owned(),
                        term_file: path.to_path_buf(),
                        term_line: line,
                        message_file: msg_path.clone(),
                        message_line: *msg_line,
                    });
                }
                seen.term_names
                    .insert(t.id.name.to_owned(), (path.to_path_buf(), line));
                term_steps.insert(t.id.name.to_owned(), find_steps(&t.value));
                for a in &t.attributes {
                    // The first one is used, if it's repeated.
                    let name = format!("{}.{}", t.id.name, a.id.name);
                    term_steps
                        .entry(name)
                        .or_insert_with(|| find_steps(&a.value));
                }
                continue;
            }
            Entry::Message(m) => m,
            _ => continue,
        };
        let m_line = lines.line_of(m.id.name);
        let first = seen.message_names.get(m.id.name);
        if is_duplicate(first, m.id.name.to_owned(), m_line) {
            continue;
        }
        if let Some((term_path, term_line)) = seen.term_names.get(m.id.name) {
            errors.push(BuildError::TermMessageCollision {
                name: m.id.name.to_owned(),
                term_file: term_path.clone(),
                term_line: *term_line,
                message_file: path.to_path_buf(),
                message_line: m_line,
            });
        }
        seen.message_names
            .insert(m.id.name.to_owned(), (path.to_path_buf(), m_line));
        // fluent-bundle accepts a repeated attribute, but uses the first one.
        let mut parsed: Vec<Message> = Vec::new();
        for msg in Message::parse(m, lines, &file) {
            let Some(first) = parsed.iter().find(|known| known.id == msg.id) else {
                parsed.push(msg);
                continue;
            };
            if deny_duplicate_keys {
                errors.push(BuildError::DuplicateKey {
                    key: msg.id.message.clone(),
                    original: path.to_path_buf(),
                    original_line: first.line,
                    duplicate: path.to_path_buf(),
                    duplicate_line: msg.line,
                });
            }
        }
        messages.extend(parsed);
    }
    (messages, lines.text_without(&duplicates))
}

/// The line `entry` starts at, with its comment.
fn first_line(entry: &Entry<&str>, lines: &LineIndex) -> usize {
    let (comment, name) = match entry {
        Entry::Message(m) => (m.comment.as_ref(), m.id.name),
        Entry::Term(t) => (t.comment.as_ref(), t.id.name),
        Entry::Comment(c) | Entry::GroupComment(c) | Entry::ResourceComment(c) => (Some(c), ""),
        Entry::Junk { content } => (None, *content),
    };
    match comment.map(|c| c.content.first()) {
        Some(Some(first)) => lines.line_of(first),
        // The parser only leaves out the content of a bare `#` that ends the file.
        Some(None) => lines.line_at_byte(usize::MAX),
        None => lines.line_of(name),
    }
}

/// Collect the lines of every standalone `#` comment (an `Entry::Comment` — a
/// comment not attached to a message).
fn standalone_comments(ast: &Resource<&str>, lines: &LineIndex, file: &str) -> Vec<CommentLine> {
    let mut out = Vec::new();
    for entry in &ast.body {
        if let Entry::Comment(comment) = entry {
            for line in &comment.content {
                out.push(CommentLine {
                    file: file.to_owned(),
                    line: lines.line_of(line),
                    text: (*line).to_owned(),
                });
            }
        }
    }
    out
}

fn lang_name(ast: &Resource<&str>) -> Option<String> {
    use fluent_syntax::ast::PatternElement::TextElement;
    ast.body
        .iter()
        .filter_map(|entry| match entry {
            Entry::Message(m) => {
                if m.id.name != "language-name" || !m.attributes.is_empty() {
                    return None;
                }
                let Some(value) = &m.value else { return None };

                if let Some(TextElement { value }) = value.elements.first() {
                    Some(value.to_string())
                } else {
                    None
                }
            }
            _ => None,
        })
        .next()
}

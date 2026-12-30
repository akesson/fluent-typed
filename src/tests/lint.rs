//! Tests for comment linting, strict mode, the contract-based cross-locale
//! analysis, and the file/line detail of build errors.

use crate::build::typed::Id;
use crate::build::{Analyzed, Builder, LangBundle, lint};
use crate::{BuildError, BuildOptions, FtlOutputOptions, LintLevel};

fn bundle(ftl: &str, file: &str, lang: &str) -> LangBundle {
    LangBundle::from_ftl(ftl, file, lang, true).expect("ftl should parse")
}

/// Run the linter over a single default-locale bundle.
fn lints_of(ftl: &str) -> lint::Lints {
    let langs = vec![bundle(ftl, "main.ftl", "en")];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    lint::check(&langs, &langs[0], &analyzed.common)
}

/// Run the full build of a single `en` locale at the given lint level.
fn build_at(dir: &str, level: LintLevel, ftl: &str) -> Result<(), BuildError> {
    let dir = format!("target/test-lint/{dir}");
    std::fs::create_dir_all(&dir).unwrap();
    let opts = BuildOptions::default()
        .with_lint_level(level)
        .without_format()
        .with_output_file_path(&format!("{dir}/l10n.rs"))
        .with_ftl_output(FtlOutputOptions::SingleFile {
            output_ftl_file: format!("{dir}/t.ftl"),
            compressor: None,
        });
    Builder::load_one(opts, "test", "en", ftl)?.generate()
}

// ----------------------------------------------------------------------------
// L1–L3: comment mistakes in the default locale.
// ----------------------------------------------------------------------------

#[test]
fn l1_unrecognized_keyword() {
    let lints = lints_of("# $count (Numbr) - how many\nfoo = You have { $count }\n");
    assert_eq!(
        lints.mistakes,
        [
            "main.ftl:1: unrecognized type annotation '(Numbr)' for $count — \
          expected (String), (Number), (Bool) or (Element)"
        ],
    );
}

#[test]
fn l2_annotation_of_missing_variable() {
    let lints = lints_of("# $nme (String) - the name\nhello = Hello { $name }\n");
    assert_eq!(
        lints.mistakes,
        [
            "main.ftl:1: comment annotates $nme but message 'hello' references no \
          such variable"
        ],
    );
}

#[test]
fn l3_detached_annotation_comment() {
    // The blank line detaches the comment from `hello`.
    let lints = lints_of("# $name (String) - the name\n\nhello = Hello { $name }\n");
    assert_eq!(
        lints.mistakes,
        [
            "main.ftl:1: type annotation '$name (String)' is detached from its \
          message by a blank line and has no effect"
        ],
    );
}

#[test]
fn a_correct_comment_produces_no_mistakes() {
    let lints = lints_of("# $name (String) - the name\nhello = Hello { $name }\n");
    assert!(lints.mistakes.is_empty(), "{:?}", lints.mistakes);
}

// ----------------------------------------------------------------------------
// L5: annotations in a non-default locale have no effect.
// ----------------------------------------------------------------------------

#[test]
fn l5_annotation_in_non_default_locale() {
    let langs = vec![
        bundle("hello = Hello { $name }\n", "en.ftl", "en"),
        bundle(
            "# $name (String) - le nom\nhello = Bonjour { $name }\n",
            "fr.ftl",
            "fr",
        ),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    let lints = lint::check(&langs, &langs[0], &analyzed.common);

    assert!(lints.mistakes.is_empty(), "{:?}", lints.mistakes);
    assert_eq!(
        lints.ineffective,
        [
            "fr.ftl:1: type annotation '$name (String)' in non-default locale 'fr' \
          has no effect — type comments only apply to the default locale"
        ],
    );
}

// ----------------------------------------------------------------------------
// Strict mode.
// ----------------------------------------------------------------------------

#[test]
fn strict_rejects_an_untyped_variable() {
    let err = build_at("untyped", LintLevel::Strict, "hello = Hello { $name }\n")
        .expect_err("an untyped variable must fail strict mode");
    match err {
        BuildError::Lint { messages } => assert_eq!(
            messages,
            [
                "test:1: variable $name in message 'hello' has no type — add a \
              '# $name (String)', '# $name (Number)' or '# $name (Bool)' comment"
            ],
        ),
        other => panic!("expected BuildError::Lint, got {other:?}"),
    }
}

#[test]
fn strict_accepts_a_fully_typed_message() {
    build_at(
        "typed",
        LintLevel::Strict,
        "# $name (String) - the name\nhello = Hello { $name }\n",
    )
    .expect("a fully typed message must pass strict mode");
}

#[test]
fn strict_accepts_a_bool_variable() {
    build_at(
        "bool",
        LintLevel::Strict,
        "# $enabled (Bool) - feature state\nfeature = { $enabled ->\n    [true] On\n   *[false] Off\n}\n",
    )
    .expect("a Boolean variable must count as typed");
}

#[test]
fn invalid_default_bool_selector_fails_at_warn_level() {
    let err = build_at(
        "bool-keys-warn",
        LintLevel::Warn,
        "# $enabled (Bool) - feature state\nfeature = { $enabled ->\n    [yes] On\n   *[no] Off\n}\n",
    )
    .expect_err("invalid Boolean contract must fail independently of lint level");
    match err {
        BuildError::InvalidContract { messages } => assert_eq!(
            messages,
            [
                "test:2: Boolean selector $enabled in message 'feature' has keys [yes, no] — expected [true] and [false]"
            ],
        ),
        other => panic!("expected BuildError::InvalidContract, got {other:?}"),
    }
}

#[test]
fn directly_interpolated_default_bool_fails_the_build() {
    let err = build_at(
        "bool-direct",
        LintLevel::Off,
        "# $enabled (Bool) - feature state\nfeature = Feature: { $enabled }\n",
    )
    .expect_err("direct Boolean interpolation must fail even with linting off");
    assert!(matches!(err, BuildError::InvalidContract { .. }), "{err:?}");
}

#[test]
fn strict_promotes_comment_mistakes_to_errors() {
    let err = build_at("typo", LintLevel::Strict, "# $x (Strng)\nhi = Hi { $x }\n")
        .expect_err("a typo'd keyword must fail strict mode");
    assert!(matches!(err, BuildError::Lint { .. }), "{err:?}");
}

#[test]
fn lint_level_off_silences_everything() {
    // A typo'd keyword and an untyped variable — both ignored when Off.
    build_at("off", LintLevel::Off, "# $x (Strng)\nhi = Hi { $x }\n")
        .expect("LintLevel::Off must not fail the build");
}

#[test]
fn warn_level_does_not_fail_the_build() {
    // The default level: a typo is only a warning, the build still succeeds.
    build_at("warn", LintLevel::Warn, "# $x (Strng)\nhi = Hi { $x }\n")
        .expect("LintLevel::Warn must not fail the build");
}

#[test]
fn deny_fails_on_a_comment_mistake() {
    let err = build_at(
        "deny-typo",
        LintLevel::Deny,
        "# $x (Strng)\nhi = Hi { $x }\n",
    )
    .expect_err("Deny must fail on a comment mistake");
    assert!(matches!(err, BuildError::Lint { .. }), "{err:?}");
}

#[test]
fn deny_allows_an_untyped_variable() {
    // `$name` is untyped — allowed under Deny, unlike Strict.
    build_at("deny-untyped", LintLevel::Deny, "hello = Hello { $name }\n")
        .expect("Deny must allow an untyped variable");
}

// ----------------------------------------------------------------------------
// Source locations: the file and line in a diagnostic must be exact, including
// for an annotation partway down a multi-line comment block.
// ----------------------------------------------------------------------------

#[test]
fn a_diagnostic_points_at_the_right_line_of_a_multi_line_comment() {
    // line 1: (blank)
    // line 2: # greeting shown on login   <- prose, not an annotation
    // line 3: # $nam (String) - the name  <- the mistake (typo'd variable)
    // line 4: # $count (Number) - count
    // line 5: welcome = ...
    let ftl = "\n# greeting shown on login\n# $nam (String) - the name\n\
               # $count (Number) - count\nwelcome = Hi { $name }, { $count } new\n";
    let lints = lints_of(ftl);
    assert_eq!(
        lints.mistakes,
        [
            "main.ftl:3: comment annotates $nam but message 'welcome' references no \
          such variable"
        ],
        "the annotation is the 2nd comment line, so it must be reported at line 3",
    );
}

#[test]
fn the_untyped_error_points_at_the_message_line() {
    // The leading comment is detached by a blank line, so `hello` (line 4) has
    // no comment and `$name` is untyped.
    let err = build_at(
        "untyped-line",
        LintLevel::Strict,
        "# a comment\n# another\n\nhello = Hello { $name }\n",
    )
    .expect_err("an untyped variable must fail strict mode");
    match err {
        BuildError::Lint { messages } => assert_eq!(
            messages,
            [
                "test:4: variable $name in message 'hello' has no type — add a \
              '# $name (String)', '# $name (Number)' or '# $name (Bool)' comment"
            ],
        ),
        other => panic!("expected BuildError::Lint, got {other:?}"),
    }
}

#[test]
fn diagnostics_are_per_resource_file_in_a_multi_resource_locale() {
    // A locale folder with two `.ftl` files. The mistake is on line 2 of the
    // *second* file — its diagnostic must name that file and that line, not an
    // offset into the concatenated bundle.
    let dir = "target/test-lint/multi-resource";
    let en = format!("{dir}/locales/en");
    std::fs::create_dir_all(&en).unwrap();
    std::fs::write(format!("{en}/a.ftl"), "first = First message\n").unwrap();
    std::fs::write(
        format!("{en}/b.ftl"),
        "greeting = Hi\nwelcome = Hello { $name }\n",
    )
    .unwrap();

    let opts = BuildOptions::default()
        .with_lint_level(LintLevel::Strict)
        .without_format()
        .with_locales_folder(&format!("{dir}/locales"))
        .with_output_file_path(&format!("{dir}/l10n.rs"))
        .with_ftl_output(FtlOutputOptions::SingleFile {
            output_ftl_file: format!("{dir}/t.ftl"),
            compressor: None,
        });

    let err = Builder::load(opts)
        .unwrap()
        .generate()
        .expect_err("the untyped $name in b.ftl must fail strict mode");
    match err {
        BuildError::Lint { messages } => {
            assert_eq!(messages.len(), 1, "{messages:?}");
            let m = &messages[0];
            assert!(m.contains("b.ftl:2:"), "must name b.ftl line 2: {m}");
            assert!(m.contains("variable $name in message 'welcome'"), "{m}");
        }
        other => panic!("expected BuildError::Lint, got {other:?}"),
    }
}

// ----------------------------------------------------------------------------
// Contract-based cross-locale analysis.
// ----------------------------------------------------------------------------

#[test]
fn a_type_difference_across_locales_is_not_a_mismatch() {
    // Only the default locale types `$name`; the message is still generated.
    let langs = vec![
        bundle(
            "# $name (String) - name\nhello = Hello { $name }\n",
            "en.ftl",
            "en",
        ),
        bundle("hello = Bonjour { $name }\n", "fr.ftl", "fr"),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.warnings.is_empty(), "{:?}", analyzed.warnings);
    assert!(analyzed.common.contains(&Id::new_msg("hello")));
}

#[test]
fn an_extra_variable_in_another_locale_drops_the_message() {
    let langs = vec![
        bundle("hello = Hello { $name }\n", "en.ftl", "en"),
        bundle("hello = Bonjour { $name } et { $extra }\n", "fr.ftl", "fr"),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(!analyzed.common.contains(&Id::new_msg("hello")));
    assert_eq!(
        analyzed.warnings,
        [
            "fr.ftl:1: message 'hello' is not generated — the 'fr' translation uses \
             $extra, which the default locale's message (en.ftl:1) doesn't have, so the \
             accessor never passes it"
        ],
    );
}

#[test]
fn a_message_missing_from_the_default_locale_is_reported() {
    let langs = vec![
        bundle("hello = Hello\n", "en.ftl", "en"),
        bundle("hello = Bonjour\nbye = Au revoir\n", "fr.ftl", "fr"),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.common.contains(&Id::new_msg("hello")));
    assert_eq!(
        analyzed.warnings,
        [
            "fr.ftl:2: message 'bye' is not generated — it is missing from the default \
             locale 'en'"
        ],
    );
}

#[test]
fn invalid_bool_selector_in_another_locale_drops_the_message() {
    let langs = vec![
        bundle(
            "# $enabled (Bool) - state\nfeature = { $enabled ->\n    [true] On\n   *[false] Off\n}\n",
            "en.ftl",
            "en",
        ),
        bundle(
            "feature = { $enabled ->\n    [yes] Oui\n   *[no] Non\n}\n",
            "fr.ftl",
            "fr",
        ),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(!analyzed.common.contains(&Id::new_msg("feature")));
    assert_eq!(
        analyzed.warnings,
        [
            "fr.ftl:1: message 'feature' is not generated — the 'fr' translation selects \
             on the Boolean $enabled with the keys [yes, no] — expected [true] and [false]"
        ],
    );
}

#[test]
fn directly_interpolated_bool_in_another_locale_drops_the_message() {
    let langs = vec![
        bundle(
            "# $enabled (Bool) - state\nfeature = { $enabled ->\n    [true] On\n   *[false] Off\n}\n",
            "en.ftl",
            "en",
        ),
        bundle("feature = Fonction : { $enabled }\n", "fr.ftl", "fr"),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(!analyzed.common.contains(&Id::new_msg("feature")));
    assert_eq!(analyzed.warnings.len(), 1, "{:?}", analyzed.warnings);
}

#[test]
fn a_message_missing_from_another_locale_is_reported() {
    let langs = vec![
        bundle("hello = Hello\nbye = Bye\n", "en.ftl", "en"),
        bundle("hello = Bonjour\n", "fr.ftl", "fr"),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.common.contains(&Id::new_msg("hello")));
    assert!(!analyzed.common.contains(&Id::new_msg("bye")));
    assert_eq!(
        analyzed.warnings,
        ["en.ftl:2: message 'bye' is not generated — it is missing from locale(s): fr"],
    );
}

// ----------------------------------------------------------------------------
// Build errors name the file (and line) of the problem.
// ----------------------------------------------------------------------------

#[test]
fn missing_default_language_is_an_error() {
    let err = Builder::load_one(BuildOptions::default(), "test", "fr", "hello = Bonjour\n")
        .unwrap()
        .generate()
        .expect_err("a missing default language must fail the build");
    match &err {
        BuildError::DefaultLanguageNotFound { language, .. } => assert_eq!(language, "en"),
        other => panic!("expected DefaultLanguageNotFound, got {other:?}"),
    }
    assert!(err.to_string().contains("'en'"), "{err}");
}

#[test]
fn a_parse_error_names_the_file_and_line() {
    let err = LangBundle::from_ftl("ok = fine\nbroken { $x }\n", "bad.ftl", "en", true)
        .expect_err("malformed ftl must fail to parse");
    match &err {
        BuildError::FtlParse { path, errors } => {
            assert!(path.ends_with("bad.ftl"), "{path:?}");
            assert!(!errors.is_empty());
            assert_eq!(
                errors[0],
                "bad.ftl:2:8: Expected a token starting with \"=\""
            );
        }
        other => panic!("expected FtlParse, got {other:?}"),
    }
    // The file is named once per error, not again in a heading.
    assert_eq!(
        err.to_string(),
        "bad.ftl:2:8: Expected a token starting with \"=\""
    );
}

#[test]
fn a_parse_error_carries_a_human_readable_message() {
    // fluent-syntax's own `Display` message, not the terse `Debug` enum form.
    let err = LangBundle::from_ftl("broken { $x }\n", "bad.ftl", "en", true)
        .expect_err("a message without `=` must fail to parse");
    match &err {
        BuildError::FtlParse { errors, .. } => {
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(
                errors[0].contains("Expected a token"),
                "expected a readable message, got {:?}",
                errors[0],
            );
        }
        other => panic!("expected FtlParse, got {other:?}"),
    }
}

#[test]
fn a_parse_error_in_a_non_ascii_file_does_not_panic() {
    // Malformed line preceded by multi-byte UTF-8 — the error byte offset must
    // not be used to slice the source at a non-char-boundary.
    let err = LangBundle::from_ftl(
        "grüße = Hallo schöne Welt café\nbroken { $x }\n",
        "bad.ftl",
        "en",
        true,
    )
    .expect_err("malformed ftl must fail to parse");
    assert!(matches!(err, BuildError::FtlParse { .. }), "{err:?}");
}

// ----------------------------------------------------------------------------
// Regression tests for review findings.
// ----------------------------------------------------------------------------

#[test]
fn a_prose_parenthetical_is_not_flagged_as_a_typo() {
    // `(required)` is ordinary prose, not a botched type annotation — the
    // linter must leave it alone (it would otherwise fail Deny/Strict builds).
    let lints = lints_of("# $name (required) - the user's name\nhello = Hi { $name }\n");
    assert!(lints.mistakes.is_empty(), "{:?}", lints.mistakes);
}

#[test]
fn lowercase_bool_prose_remains_backward_compatible() {
    build_at(
        "lowercase-bool-prose",
        LintLevel::Deny,
        "# $flag (bool) - whether the banner is shown\nbanner = { $flag }\n",
    )
    .expect("pre-existing lowercase bool prose must remain inert under Deny");
}

#[test]
fn boolean_and_bol_are_reported_as_bool_annotation_typos() {
    for keyword in ["Boolean", "Bol"] {
        let ftl = format!("# $enabled ({keyword})\nfeature = {{ $enabled }}\n");
        let lints = lints_of(&ftl);
        assert_eq!(lints.mistakes.len(), 1, "{keyword}: {:?}", lints.mistakes);
        assert!(
            lints.mistakes[0].contains(&format!("unrecognized type annotation '({keyword})'")),
            "{keyword}: {:?}",
            lints.mistakes,
        );
    }
}

#[test]
fn a_near_miss_keyword_is_still_flagged() {
    // `(Strng)` is one edit away from `(String)` — a real typo, still caught.
    let lints = lints_of("# $name (Strng)\nhello = Hi { $name }\n");
    assert_eq!(lints.mistakes.len(), 1, "{:?}", lints.mistakes);
    assert!(
        lints.mistakes[0].contains("unrecognized type annotation '(Strng)'"),
        "{:?}",
        lints.mistakes,
    );
}

#[test]
fn an_attribute_only_message_comment_is_linted() {
    // `hello` has no value, only a `.tooltip` attribute. Its comment must
    // still be linted — here, a typo'd keyword.
    let lints = lints_of("# $name (Strng)\nhello =\n    .tooltip = Hi { $name }\n");
    assert_eq!(lints.mistakes.len(), 1, "{:?}", lints.mistakes);
    assert!(
        lints.mistakes[0].contains("unrecognized type annotation '(Strng)'"),
        "{:?}",
        lints.mistakes,
    );
}

#[test]
fn strict_allows_an_element_variable_reused_in_an_attribute() {
    // `$icon` is annotated `(Element)`; it is also referenced in an attribute,
    // where it stays a runtime argument. Strict must not demand a type for it.
    build_at(
        "element-attr",
        LintLevel::Strict,
        "# $icon (Element) - an injected icon\n\
         notice = Click { $icon } now\n    .aria = icon { $icon }\n",
    )
    .expect("an (Element) variable reused in an attribute must pass strict mode");
}

#[test]
fn a_duplicate_key_generates_the_accessor_only_once() {
    let dir = "target/test-lint/dup-accessor";
    std::fs::create_dir_all(dir).unwrap();
    let out = format!("{dir}/l10n.rs");
    let opts = BuildOptions::default()
        .with_allow_duplicate_keys()
        .without_format()
        .with_output_file_path(&out)
        .with_ftl_output(FtlOutputOptions::SingleFile {
            output_ftl_file: format!("{dir}/t.ftl"),
            compressor: None,
        });
    Builder::load_one(opts, "test", "en", "hello = One\nhello = Two\n")
        .unwrap()
        .generate()
        .unwrap();
    let generated = std::fs::read_to_string(&out).unwrap();
    assert_eq!(
        generated.matches("fn msg_hello").count(),
        1,
        "a duplicated key must still generate exactly one accessor",
    );
}

/// Duplicates of a message, a term, and a message with other attributes, in one
/// file and in another one.
const DUPLICATES: [(&str, &str); 2] = [
    (
        "a.ftl",
        "-t = Term\n# First\nhello = One { -t }\n    .tip = Tip\n# Second\nhello = Two\n    more\n\
         \n# About bye\n# $x (String)\nbye = Bye { $x }\n-t = Other\n    .a = x\n",
    ),
    (
        "b.ftl",
        "bye =\n    .title = Title\n### Section\n\nlast = Last\nhello = { $y ->\n    [a] A\n   *[b] B\n}",
    ),
];

fn load_duplicates(dir: &str, allow: bool) -> Result<LangBundle, BuildError> {
    let folder = std::path::PathBuf::from(format!("target/test-lint/{dir}/en"));
    std::fs::create_dir_all(&folder).unwrap();
    for (file, ftl) in DUPLICATES {
        std::fs::write(folder.join(file), ftl).unwrap();
    }
    LangBundle::from_folder(&folder, "en", !allow).map_err(BuildError::Multiple)
}

#[test]
fn allowed_duplicates_load_with_the_first_definition() {
    use crate::prelude::{FluentArgs, L10nBundle};

    let loaded = load_duplicates("dup-allowed", true).unwrap();
    let ids: Vec<String> = loaded.messages.iter().map(|m| m.id.to_string()).collect();
    assert_eq!(
        ids,
        [
            "message 'hello'",
            "message 'hello' with attribute 'tip'",
            "message 'bye'",
            "message 'last'"
        ]
    );
    let bundle = L10nBundle::new_without_isolation("en", loaded.ftl.as_str()).unwrap();
    let mut args = FluentArgs::new();
    args.set("x", "x");
    assert_eq!(bundle.msg("hello", None).unwrap(), "One Term");
    assert_eq!(bundle.attr("hello", "tip", None).unwrap(), "Tip");
    assert_eq!(bundle.msg("bye", Some(args)).unwrap(), "Bye x");
    assert_eq!(bundle.msg("last", None).unwrap(), "Last");
    // Nothing else is dropped.
    assert!(loaded.ftl.contains("# About bye\n# $x (String)\nbye"));
    assert!(loaded.ftl.contains("### Section"));
}

#[test]
fn duplicate_terms_and_attributes_are_denied_too() {
    let BuildError::Multiple(errors) = load_duplicates("dup-denied", false).unwrap_err() else {
        panic!("expected BuildError::Multiple");
    };
    let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
    assert_eq!(errors.len(), 4, "{errors:?}");
    for (error, (at, what)) in errors.iter().zip([
        (
            "a.ftl:6: ",
            "message 'hello' is defined twice, first at line 3",
        ),
        ("a.ftl:12: ", "term '-t' is defined twice, first at line 1"),
        ("b.ftl:1: ", "message 'bye' is defined twice"),
        ("b.ftl:6: ", "message 'hello' is defined twice"),
    ]) {
        assert!(error.contains(at) && error.contains(what), "{error}");
    }
}

#[test]
fn an_allowed_duplicate_is_left_out_whatever_follows() {
    use crate::prelude::L10nBundle;

    for next in [
        "",
        "\n",
        "#",
        "\n##",
        "\n###",
        "#\n",
        "# \n",
        "#\n#",
        "# x\n",
        "\n# x\n\n",
        "#\nlast = x\n",
        "#\n# x\nlast = x\n",
        "-last = x\n",
        "\n\nlast = x",
        "##\n\nlast = x\n",
        "# x\r\nlast = x\r\n",
    ] {
        let ftl = format!("hello = One\nhello = Two\n    more\n{next}");
        let ftl = LangBundle::from_ftl(&ftl, "a.ftl", "en", false)
            .unwrap()
            .ftl;
        assert_eq!(
            ftl,
            format!("hello = One\n{}", next.trim_start_matches('\n'))
        );
        let bundle = L10nBundle::new("en", ftl).unwrap();
        assert_eq!(bundle.msg("hello", None).unwrap(), "One");
    }
}

#[test]
fn a_repeated_attribute_is_a_duplicate() {
    let ftl = "hello = One\n    .tip = A\n    .tip = B\n";
    let error = LangBundle::from_ftl(ftl, "a.ftl", "en", true).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("a.ftl:3: message 'hello' is defined twice, first at line 2"),
        "{error}"
    );
    let allowed = LangBundle::from_ftl(ftl, "a.ftl", "en", false).unwrap();
    assert_eq!(allowed.messages.len(), 2);
    assert_eq!(allowed.ftl, ftl);
}

#[test]
fn a_deny_failure_message_does_not_mention_strict_mode() {
    let err = build_at(
        "deny-msg",
        LintLevel::Deny,
        "# $x (Strng)\nhi = Hi { $x }\n",
    )
    .expect_err("Deny must fail on a comment mistake");
    let display = err.to_string();
    assert!(
        !display.contains("strict"),
        "Deny message must not say strict: {display}"
    );
    assert!(display.contains("lint error"), "{display}");
}

// ----------------------------------------------------------------------------
// Errors are collected across files, not reported one rebuild at a time.
// ----------------------------------------------------------------------------

#[test]
fn parse_errors_in_several_files_are_reported_together() {
    let dir = "target/test-lint/multi-parse-err";
    let en = format!("{dir}/locales/en");
    std::fs::create_dir_all(&en).unwrap();
    std::fs::write(format!("{en}/a.ftl"), "broken { $x }\n").unwrap();
    std::fs::write(format!("{en}/b.ftl"), "ok = fine\nalso-broken { $y }\n").unwrap();

    let opts = BuildOptions::default()
        .with_locales_folder(&format!("{dir}/locales"))
        .with_output_file_path(&format!("{dir}/l10n.rs"))
        .with_ftl_output(FtlOutputOptions::SingleFile {
            output_ftl_file: format!("{dir}/t.ftl"),
            compressor: None,
        });

    let err = Builder::load(opts)
        .err()
        .expect("two malformed files must fail the build");
    let display = err.to_string();
    assert!(
        display.contains("a.ftl") && display.contains("b.ftl"),
        "the report must name both files: {display}"
    );
    match err {
        BuildError::Multiple(errors) => {
            assert_eq!(errors.len(), 2, "{errors:?}");
            assert!(
                errors
                    .iter()
                    .all(|e| matches!(e, BuildError::FtlParse { .. })),
                "{errors:?}",
            );
        }
        other => panic!("expected BuildError::Multiple, got {other:?}"),
    }
}

#[test]
fn every_duplicate_key_is_reported() {
    // Two distinct keys are each defined twice — all four-into-two duplicates
    // must be reported, not just the first.
    let err = LangBundle::from_ftl(
        "hello = One\nhello = Two\nbye = A\nbye = B\n",
        "dup.ftl",
        "en",
        true,
    )
    .expect_err("duplicate keys must fail");
    match err {
        BuildError::Multiple(errors) => {
            assert_eq!(errors.len(), 2, "{errors:?}");
            assert!(
                errors
                    .iter()
                    .all(|e| matches!(e, BuildError::DuplicateKey { .. })),
                "{errors:?}",
            );
        }
        other => panic!("expected BuildError::Multiple, got {other:?}"),
    }
}

#[test]
fn a_parse_error_and_a_duplicate_key_are_reported_together() {
    let dir = "target/test-lint/mixed-errors";
    let en = format!("{dir}/locales/en");
    std::fs::create_dir_all(&en).unwrap();
    std::fs::write(format!("{en}/a.ftl"), "broken { $x }\n").unwrap();
    std::fs::write(format!("{en}/b.ftl"), "dup = One\ndup = Two\n").unwrap();

    let opts = BuildOptions::default()
        .with_locales_folder(&format!("{dir}/locales"))
        .with_output_file_path(&format!("{dir}/l10n.rs"))
        .with_ftl_output(FtlOutputOptions::SingleFile {
            output_ftl_file: format!("{dir}/t.ftl"),
            compressor: None,
        });

    let err = Builder::load(opts)
        .err()
        .expect("both problems must fail the build");
    match err {
        BuildError::Multiple(errors) => {
            assert_eq!(errors.len(), 2, "{errors:?}");
            assert!(
                errors
                    .iter()
                    .any(|e| matches!(e, BuildError::FtlParse { .. })),
                "{errors:?}",
            );
            assert!(
                errors
                    .iter()
                    .any(|e| matches!(e, BuildError::DuplicateKey { .. })),
                "{errors:?}",
            );
        }
        other => panic!("expected BuildError::Multiple, got {other:?}"),
    }
}

// ----------------------------------------------------------------------------
// A message whose pattern would fail to format in some locale is not
// generated: the same reference check `validate_ftl` runs at runtime.
// ----------------------------------------------------------------------------

#[test]
fn a_broken_reference_in_a_locale_skips_the_message() {
    let langs = vec![
        bundle(
            "inbox = Inbox\nsee = See { inbox }\nok = Fine\n",
            "en.ftl",
            "en",
        ),
        bundle(
            "inbox = Boîte\nsee = Voir { inbox-lien }\nok = Bien\n",
            "fr.ftl",
            "fr",
        ),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.common.contains(&Id::new_msg("ok")));
    assert!(!analyzed.common.contains(&Id::new_msg("see")));
    assert_eq!(
        analyzed.warnings,
        [
            "fr.ftl:2: message 'see' is not generated — the 'fr' translation would fail \
             to format: 'see' references message 'inbox-lien', which is not defined"
        ],
    );
}

#[test]
fn unknown_functions_and_missing_terms_skip_the_message_in_any_locale() {
    // The default locale is checked too.
    let langs = vec![
        bundle(
            "# $d (String) - a date\non = On { DATETIME($d) }\nby = By { -brand }\n-brand = Acme\n",
            "en.ftl",
            "en",
        ),
        bundle(
            "on = Le { $d }\nby = Par { -marque }\n-brand = Acme\n",
            "fr.ftl",
            "fr",
        ),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.common.is_empty(), "{:?}", analyzed.common);
    assert_eq!(
        analyzed.warnings,
        [
            "en.ftl:2: message 'on' is not generated — the 'en' translation would fail \
             to format: 'on' calls function DATETIME(), which is not available \
             (only NUMBER() is)",
            "fr.ftl:2: message 'by' is not generated — the 'fr' translation would fail \
             to format: 'by' references term '-marque', which is not defined",
        ],
    );
}

#[test]
fn a_parse_error_quotes_the_entry_where_the_mistake_starts() {
    // The unclosed `{` on line 2 is only noticed at line 3.
    let err = LangBundle::from_ftl(
        "ok = fine\nbroken = { $x\nnext = y\n",
        "bad.ftl",
        "en",
        true,
    )
    .expect_err("malformed ftl must fail to parse");
    assert_eq!(
        err.to_string(),
        "bad.ftl:3:1: Expected a token starting with \
         \"}\" (in the entry starting at line 2: `broken = { $x`)"
    );
}

// ----------------------------------------------------------------------------
// Generated Rust names that would clash are build errors, not compile errors
// inside the generated file.
// ----------------------------------------------------------------------------

fn collisions(opts: BuildOptions, ftl: &str) -> Vec<String> {
    match Builder::load_one(opts, "test", "en", ftl)
        .unwrap()
        .generate()
    {
        Err(BuildError::NameCollision { messages }) => messages,
        other => panic!("expected NameCollision, got {other:?}"),
    }
}

#[test]
fn clashing_generated_names_are_build_errors() {
    let ftl = "\
foo-bar = a
foo_bar = b
a-b = c
a = d
    .b = e
both = { $myVar } { $my_var }
# $i (Element)
save-file = f { $i } g
# $i (Element)
save_file = h { $i } i
# $i (Element)
string = j { $i } k
";
    assert_eq!(
        collisions(BuildOptions::default(), ftl),
        [
            "test:2: message 'foo_bar' and message 'foo-bar' (test:1) both generate the \
             method `msg_foo_bar`. Rename one.",
            "test:5: message 'a' with attribute 'b' and message 'a-b' (test:3) both \
             generate the method `msg_a_b`. Rename one.",
            "test:6: in message 'both', $myVar and $my_var both become the parameter \
             `my_var`. Rename one.",
            "test:10: message 'save_file' and message 'save-file' (test:8) both generate \
             the method `msg_save_file`. Rename one.",
            "test:10: message 'save_file' and message 'save-file' (test:8) both generate \
             the struct `SaveFile`. Rename one.",
            "test:12: message 'string' would generate the struct `String`, a name the \
             generated code already uses. Rename the message.",
        ],
    );
}

#[test]
fn an_accessor_named_like_a_language_method_is_a_build_error() {
    assert_eq!(
        collisions(BuildOptions::default().with_prefix(""), "new = New\n"),
        [
            "test:1: message 'new' would generate the method `new`, which `L10nLanguage` \
             already has. Rename the message, or set a prefix with \
             `BuildOptions::with_prefix`."
        ],
    );
}

// ----------------------------------------------------------------------------
// Locale folders must be named after a language.
// ----------------------------------------------------------------------------

/// Build a locales folder with one `a = A` resource per named subfolder.
fn build_folders(dir: &str, folders: &[&str], langneg: bool) -> Result<(), BuildError> {
    let mut opts = folder_options(dir, folders);
    if langneg {
        opts = opts.with_langneg();
    }
    Builder::load(opts)?.generate()
}

/// Options for `target/test-lint/{dir}`, with a `main.ftl` in each of the
/// `folders` under its `locales`.
fn folder_options(dir: &str, folders: &[&str]) -> BuildOptions {
    let root = format!("target/test-lint/{dir}");
    let _ = std::fs::remove_dir_all(&root);
    for folder in folders {
        std::fs::create_dir_all(format!("{root}/locales/{folder}")).unwrap();
        std::fs::write(format!("{root}/locales/{folder}/main.ftl"), "a = A\n").unwrap();
    }
    BuildOptions::default()
        .without_format()
        .with_locales_folder(&format!("{root}/locales"))
        .with_output_file_path(&format!("{root}/l10n.rs"))
        .with_ftl_output(FtlOutputOptions::single_file(&format!("{root}/t.ftl")))
}

#[test]
fn a_folder_that_is_not_a_language_is_a_build_error() {
    // Hidden folders are skipped.
    let err = build_folders("not-a-language", &["en", "templates", ".git"], false)
        .expect_err("'templates' is not a language");
    let BuildError::InvalidLanguageFolder { path, .. } = &err else {
        panic!("expected InvalidLanguageFolder, got {err:?}");
    };
    assert!(path.ends_with("templates"), "{path:?}");
    let message = err.to_string();
    assert!(
        message.contains("'templates' is not a language id") && message.contains("'en-GB'"),
        "{message}"
    );
}

#[test]
fn a_folder_with_a_long_name_is_not_a_language() {
    // BCP 47 allows 5-8 letter language subtags, but none is in use.
    let err = build_folders("long-name", &["en", "shared"], false)
        .expect_err("'shared' is not a language");
    assert!(
        err.to_string()
            .contains("'shared' is not a language id: language codes have 2 or 3 letters."),
        "{err}"
    );
}

#[test]
fn hidden_folders_inside_a_locale_are_skipped() {
    let opts = folder_options("hidden-nested", &["en", "en/.history"]);
    std::fs::write(
        "target/test-lint/hidden-nested/locales/en/.history/main.ftl",
        "broken {\n",
    )
    .unwrap();
    Builder::load(opts)
        .and_then(|b| b.generate())
        .expect("the editor history isn't loaded");
}

#[test]
fn custom_indentation_applies_once_at_every_level() {
    let opts = folder_options("indentation", &["en", "fr"]).with_indentation("  ");
    Builder::load(opts).unwrap().generate().unwrap();
    let generated = std::fs::read_to_string("target/test-lint/indentation/l10n.rs").unwrap();
    // A `from_str` match arm, three levels deep.
    assert!(
        generated.contains("\n      \"en\" => Ok(Self::En),\n"),
        "{generated}"
    );
}

#[test]
fn an_underscore_folder_is_rejected_only_with_langneg() {
    build_folders("underscore", &["en", "en_US"], false).expect("en_US loads without langneg");
    let err = build_folders("underscore-langneg", &["en", "en_US"], true)
        .expect_err("langid! rejects en_US");
    assert!(
        err.to_string().contains("Rename the folder to 'en-US'"),
        "{err}"
    );
}

#[test]
fn locale_folders_of_the_same_language_are_a_build_error() {
    // `L10n::EnUS` and `L10n::EnUs` differ, but with langneg both would be
    // `static EN_US`.
    let err = build_folders("same-language", &["en", "en-US", "en_us"], false)
        .expect_err("en-US and en_us are one language");
    let BuildError::NameCollision { messages } = &err else {
        panic!("expected NameCollision, got {err:?}");
    };
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].ends_with(
            "the locale folders 'en-US' and 'en_us' are the same language. Remove or \
             rename one."
        ),
        "{messages:?}"
    );
}

#[test]
fn an_unreadable_locales_folder_names_the_reason() {
    let opts = BuildOptions::default().with_locales_folder("target/test-lint/does-not-exist");
    let Err(err) = Builder::load(opts) else {
        panic!("the folder doesn't exist");
    };
    let message = err.to_string();
    assert!(
        message
            .starts_with("Could not read the locales folder 'target/test-lint/does-not-exist': "),
        "{message}"
    );
    // The OS reason follows, e.g. "No such file or directory (os error 2)".
    assert!(message.len() > 70, "{message}");
}

// ----------------------------------------------------------------------------
// Arguments inferred through message references.
// ----------------------------------------------------------------------------

/// A message's arguments as `name: Type`, in accessor order.
fn arguments(bundle: &LangBundle, id: &str) -> Vec<String> {
    let msg = bundle.messages.iter().find(|m| m.id == Id::new_msg(id));
    msg.unwrap()
        .variables
        .iter()
        .map(|v| format!("{}: {:?}", v.id, v.typ))
        .collect()
}

#[test]
fn a_reference_does_not_change_the_type_of_an_own_variable() {
    // `mixed` was generated before inference existed; its signature must stay.
    let en = bundle(
        "# $name (String)\ngreeting = Hi { $name }\nmixed = { $name }: { greeting }\n",
        "en.ftl",
        "en",
    );
    assert_eq!(arguments(&en, "mixed"), ["name: Any"]);
}

#[test]
fn a_concrete_type_wins_over_an_untyped_use() {
    let en = bundle(
        "a = { $n }\n# $n (Number)\nb = { $n }\nboth = { a } { b }\n",
        "en.ftl",
        "en",
    );
    assert_eq!(arguments(&en, "both"), ["n: Number"]);
    assert!(en.arg_conflicts.is_empty(), "{:?}", en.arg_conflicts);
}

#[test]
fn conflicting_referenced_types_drop_the_message() {
    let langs = vec![bundle(
        "# $n (String)\na = { $n }\n# $n (Number)\nb = { $n }\nboth = { a } { b }\n",
        "en.ftl",
        "en",
    )];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(!analyzed.common.contains(&Id::new_msg("both")));
    assert!(analyzed.common.contains(&Id::new_msg("a")));
    assert_eq!(
        analyzed.warnings,
        [
            "en.ftl:5: message 'both' is not generated — the messages it references can't \
             share its arguments: $n is (String) in message 'a' (en.ftl:2) but (Number) in \
             message 'b' (en.ftl:4)"
        ],
    );
}

#[test]
fn an_inferred_signature_is_checked_in_every_locale() {
    let en = "# $name (String)\ngreeting = Hi { $name }\nwelcome = { greeting } Welcome.\n";
    // Using fewer arguments, or the argument directly, is fine.
    for welcome in ["Bienvenue.", "Bienvenue { $name }.", "{ greeting } !"] {
        let langs = vec![
            bundle(en, "en.ftl", "en"),
            bundle(
                &format!("greeting = Salut {{ $name }}\nwelcome = {welcome}\n"),
                "fr.ftl",
                "fr",
            ),
        ];
        let analyzed = Analyzed::from(&langs, &langs[0]);
        assert!(analyzed.warnings.is_empty(), "{:?}", analyzed.warnings);
        assert!(analyzed.common.contains(&Id::new_msg("welcome")));
    }
    // The default locale decides the arguments: a translation can't add one.
    let langs = vec![
        bundle("other = Hi\nwelcome = Welcome\n", "en.ftl", "en"),
        bundle("other = { $x }\nwelcome = { other }\n", "fr.ftl", "fr"),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(!analyzed.common.contains(&Id::new_msg("welcome")));
}

#[test]
fn an_element_variable_is_not_inferred() {
    for ftl in [
        // `$icon` is a gap in the referenced message...
        "# $icon (Element)\nnotice = See { $icon }\ncaller = { notice }\n",
        // ...or in the caller itself.
        "help = Click { $icon }\n# $icon (Element)\ncaller = { $icon } { help }\n",
    ] {
        let langs = vec![bundle(ftl, "en.ftl", "en")];
        assert!(arguments(&langs[0], "caller").is_empty());
        let analyzed = Analyzed::from(&langs, &langs[0]);
        assert!(!analyzed.common.contains(&Id::new_msg("caller")), "{ftl}");
    }
}

#[test]
fn reference_cycles_are_reported_not_followed() {
    let langs = vec![bundle(
        "a = { b } { $x }\nb = { a } { $y }\nself = { self }\n",
        "en.ftl",
        "en",
    )];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.common.is_empty(), "{:?}", analyzed.common);
}

#[test]
fn a_bool_misused_in_a_referenced_message_drops_the_message() {
    let en = "# $on (Bool)\nstate = { $on ->\n    [true] on\n   *[false] off\n}\n\
              status = Feature is { state }\n";
    let langs = vec![
        bundle(en, "en.ftl", "en"),
        bundle("state = { $on }\nstatus = { state }\n", "fr.ftl", "fr"),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.common.is_empty(), "{:?}", analyzed.common);
    assert!(
        analyzed.warnings.iter().any(|w| w.contains(
            "message 'status' is not generated — the 'fr' translation would fail to format"
        )),
        "{:?}",
        analyzed.warnings
    );
}

#[test]
fn an_untyped_inferred_argument_is_reported_where_it_is_used() {
    let langs = vec![bundle(
        "greeting = Hi { $name }\nwelcome = { greeting }\n",
        "main.ftl",
        "en",
    )];
    // Also when only `welcome` is generated.
    for common in [
        Analyzed::from(&langs, &langs[0]).common,
        [Id::new_msg("welcome")].into(),
    ] {
        let untyped = lint::check(&langs, &langs[0], &common).untyped;
        assert_eq!(untyped.len(), 1, "{untyped:?}");
        assert!(
            untyped[0].starts_with("main.ftl:1: variable $name in message 'greeting'"),
            "{untyped:?}"
        );
    }
}

#[test]
fn a_typed_use_of_an_untyped_inferred_argument_is_not_reported() {
    // The term ignores `b`, so the untyped use in `a` decides the type.
    let ftl = "# $n (Number)\nb = { $n }\na = { $n }\n-label = Files\n\
               status = { -label(b) } { a }\n";
    let untyped = lints_of(ftl).untyped;
    assert_eq!(untyped.len(), 1, "{untyped:?}");
    assert!(untyped[0].contains("message 'a'"), "{untyped:?}");
}

#[test]
fn annotating_an_inferred_argument_on_the_caller_points_to_the_source() {
    let lints = lints_of(
        "# $name (String)\ngreeting = Hi { $name }\n\n# $name (String)\nwelcome = { greeting }\n",
    );
    assert_eq!(
        lints.mistakes,
        [
            "main.ftl:4: comment annotates $name but message 'welcome' only uses it through a \
             message it references — its type is read there, so annotate it there instead"
        ],
    );
}

#[test]
fn arguments_are_inferred_across_files() {
    let en = "target/test-lint/infer-across-files/en";
    std::fs::create_dir_all(en).unwrap();
    std::fs::write(format!("{en}/a.ftl"), "welcome = { greeting }\n").unwrap();
    std::fs::write(
        format!("{en}/b.ftl"),
        "# $name (String)\ngreeting = Hi { $name }\n",
    )
    .unwrap();
    let bundle = LangBundle::from_folder(std::path::Path::new(en), "en", true).unwrap();
    assert_eq!(arguments(&bundle, "welcome"), ["name: String"]);
}

#[test]
fn inferred_arguments_with_one_rust_name_drop_the_message_not_the_build() {
    // Two inferred variables, and an inferred one against an own one.
    for caller in ["{ a } { b }", "{ $user_name } { a }"] {
        let ftl = format!("a = Hi {{ $user-name }}\nb = {{ $user_name }}\ncaller = {caller}\n");
        let langs = vec![bundle(&ftl, "en.ftl", "en")];
        let analyzed = Analyzed::from(&langs, &langs[0]);
        assert!(!analyzed.common.contains(&Id::new_msg("caller")));
        assert_eq!(analyzed.warnings.len(), 1, "{:?}", analyzed.warnings);
        assert!(
            analyzed.warnings[0].contains("both become the parameter `user_name`"),
            "{:?}",
            analyzed.warnings
        );
        build_at("infer-param-clash", LintLevel::Warn, &ftl)
            .expect("a clash between inferred arguments must not fail the build");
    }
}

#[test]
fn an_unused_duplicate_does_not_drop_the_first_definition() {
    let ftl = "both = Hi\n# $n (String)\na = { $n }\n# $n (Number)\nb = { $n }\n\
               both = { a } { b }\n";
    let langs = vec![LangBundle::from_ftl(ftl, "en.ftl", "en", false).unwrap()];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(analyzed.common.contains(&Id::new_msg("both")));
    assert!(analyzed.warnings.is_empty(), "{:?}", analyzed.warnings);
}

#[test]
fn an_element_gap_is_not_filled_by_an_inferred_argument() {
    for caller in ["{ notice } { help }", "{ help } { notice }"] {
        let langs = vec![bundle(
            &format!(
                "# $icon (Element)\nnotice = See {{ $icon }}\nhelp = Click {{ $icon }}\n\
                 caller = {caller}\n"
            ),
            "en.ftl",
            "en",
        )];
        let analyzed = Analyzed::from(&langs, &langs[0]);
        assert!(!analyzed.common.contains(&Id::new_msg("caller")));
        assert_eq!(
            analyzed.warnings,
            [
                "en.ftl:4: message 'caller' is not generated — the messages it references \
                 can't share its arguments: $icon is (Element) in message 'notice' (en.ftl:2) \
                 but an argument in message 'help' (en.ftl:3)"
            ],
        );
    }
}

#[test]
fn an_element_gap_reached_through_a_term_is_not_filled() {
    // After `-n`, `notice` sees the accessor's arguments.
    let langs = vec![bundle(
        "# $icon (Element)\nnotice = See { $icon }\nhelp = Click { $icon }\n-n = N\n\
         -t = { -n } { notice }\nstatus = { help } { -t }\n",
        "en.ftl",
        "en",
    )];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(!analyzed.common.contains(&Id::new_msg("status")));
    assert_eq!(
        analyzed.warnings,
        [
            "en.ftl:6: message 'status' is not generated — the 'en' translation can't use \
             its arguments: $icon is (Element) in message 'notice' \
             (en.ftl:2) but an argument of message 'status' (en.ftl:6)"
        ],
    );
}

#[test]
fn a_translations_own_references_must_fit_the_inferred_arguments() {
    let analyze = |en: &str, fr: &str| {
        let langs = vec![bundle(en, "en.ftl", "en"), bundle(fr, "fr.ftl", "fr")];
        let analyzed = Analyzed::from(&langs, &langs[0]);
        let generated = analyzed.common.contains(&Id::new_msg("status"));
        (generated, analyzed.warnings)
    };

    // French also references `notice`, where `$icon` is a gap.
    let (generated, warnings) = analyze(
        "# $icon (Element)\nnotice = See { $icon }\nhelp = Click { $icon }\nstatus = { help }\n",
        "notice = Voir { $icon }\nhelp = Cliquez { $icon }\nstatus = { help } { notice }\n",
    );
    assert!(!generated);
    assert_eq!(
        warnings,
        [
            "fr.ftl:3: message 'status' is not generated — the 'fr' translation can't use \
             its arguments: $icon is (Element) in message 'notice' \
             (en.ftl:2) but an argument of message 'status' (en.ftl:4)"
        ],
    );

    // French also references `b`, which needs another type.
    let types = |b: &str, status: &str| {
        analyze(
            &format!("# $n (String)\na = {{ $n }}\nb = {b}\nstatus = {status}\n"),
            &format!("a = {{ $n }}\nb = {b}\nstatus = {{ a }} {{ b }}\n"),
        )
    };
    let (generated, warnings) = types("{ NUMBER($n) }", "{ a }");
    assert!(!generated);
    assert!(
        warnings[0].contains(
            "$n is (Number) in message 'b' (en.ftl:3) but (String) in message 'status' (en.ftl:4)"
        ),
        "{warnings:?}"
    );
    // An untyped use fits any argument.
    assert_eq!(types("{ $n }", "{ a }"), (true, vec![]));
    // A message's own variable isn't checked: it was generated before
    // inference existed.
    assert_eq!(types("{ NUMBER($n) }", "{ $n }"), (true, vec![]));
}

#[test]
fn a_helper_only_a_translation_has_must_fit_the_inferred_arguments() {
    let langs = vec![
        bundle(
            "# $n (String)\na = { $n }\nstatus = { a }\n",
            "en.ftl",
            "en",
        ),
        bundle(
            "a = { $n }\nextra = { NUMBER($n) }\nstatus = { extra }\n",
            "fr.ftl",
            "fr",
        ),
    ];
    let analyzed = Analyzed::from(&langs, &langs[0]);
    assert!(!analyzed.common.contains(&Id::new_msg("status")));
    assert!(
        analyzed.warnings.contains(
            &"fr.ftl:3: message 'status' is not generated — the 'fr' translation can't use \
              its arguments: $n is used as a number in message \
              'extra' (fr.ftl:2) but is (String) in message 'status' (en.ftl:3)"
                .to_string()
        ),
        "{:?}",
        analyzed.warnings
    );
}

#[test]
fn an_inferred_argument_is_accepted_exactly_when_every_translation_can_use_it() {
    use crate::prelude::{FluentArgs, FluentValue, L10nBundle};

    let render = |ftl: &str, n: FluentValue<'static>| {
        let mut args = FluentArgs::new();
        args.set("n", n);
        L10nBundle::new_without_isolation("en", ftl)
            .unwrap()
            .msg("status", Some(args))
            .unwrap()
    };
    let bodies = [
        "{ $n }",
        "{ NUMBER($n) }",
        "{ $n ->\n    [one] one\n   *[other] other\n}",
        "{ NUMBER($n) ->\n    [one] one\n   *[other] other\n}",
        "{ $n ->\n    [1] one\n   *[many] other\n}",
    ];
    for typ in ["String", "Number"] {
        for body in bodies {
            // The translation's helper: missing in English, or untyped there,
            // or the message English takes the argument from. Its comment, if
            // any, doesn't count: only the default locale's do.
            for (helper, in_english) in [("extra", ""), ("extra", "extra = { $n }\n"), ("a", "")] {
                for comment in ["", "# $n (String)\n", "# $n (Number)\n"] {
                    for route in [
                        format!("status = {{ {helper} }}\n"),
                        format!("status = {{ b }}\nb = {{ {helper} }}\n"),
                        format!("status = {{ -t }}\n-n = N\n-t = {{ -n }} {{ {helper} }}\n"),
                    ] {
                        let en =
                            format!("# $n ({typ})\na = {{ $n }}\nstatus = {{ a }}\n{in_english}");
                        let fr = format!("{comment}{helper} = {body}\n{route}");
                        // Rendered as a number is what the translator meant.
                        let meant = render(&fr, 1.into());
                        let shown = match typ {
                            "String" => render(&fr, "1".into()),
                            _ => meant.clone(),
                        };
                        let langs = vec![bundle(&en, "en.ftl", "en"), bundle(&fr, "fr.ftl", "fr")];
                        let analyzed = Analyzed::from(&langs, &langs[0]);
                        assert_eq!(
                            analyzed.common.contains(&Id::new_msg("status")),
                            shown == meant,
                            "({typ}) shows {shown:?}, meant {meant:?}\n{en}\n{fr}\n{:?}",
                            analyzed.warnings
                        );
                    }
                }
            }
        }
    }
}

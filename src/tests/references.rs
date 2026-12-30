//! The reference checks against what fluent-bundle renders, for generated
//! combinations of messages and terms that reference each other.
//!
//! The checks follow which patterns see the accessor's arguments. Fluent's
//! rules for that are easy to get wrong for a route nobody thought of, so
//! these tests don't list routes: they generate them.

use crate::build::typed::{Id, VarType};
use crate::build::{Analyzed, LangBundle};
use crate::prelude::{FluentArgs, FluentValue, L10nBundle, MessageContract};
use crate::{L10nError, validate_ftl};

/// A small deterministic generator (xorshift), so a failure is reproducible.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

/// What the generated patterns are made of.
struct Pieces {
    /// Everything but references to other entries.
    leaves: &'static [&'static str],
    /// The arguments terms are called with.
    calls: &'static [&'static str],
    /// Positional arguments terms are called with.
    positional: &'static [&'static str],
    /// The variable of selects that have references in their variants, and of
    /// named arguments that are messages. Which variant is picked and which
    /// argument is used isn't known when checking, so with these a message can
    /// be rejected for one that doesn't matter.
    nested_selects: Option<&'static str>,
}

/// How many cases each test generates.
const SAMPLES: usize = 2000;

const ENTRIES: usize = 5;

/// `status`, preceded by [`ENTRIES`] messages and terms it may reference.
fn generate(rng: &mut Rng, pieces: &Pieces, status_leaves: bool) -> String {
    loop {
        let ftl = generate_any(rng, pieces, status_leaves);
        if !is_too_large(&ftl) {
            return ftl;
        }
    }
}

/// fluent-bundle gives up after 100 placeables, whatever they are.
fn is_too_large(ftl: &str) -> bool {
    ["on", "n"].iter().any(|name| {
        let rendered = render(ftl, name, "true".into());
        format!("{rendered:?}").contains("TooManyPlaceables")
    })
}

/// Each entry references only later ones, so there are no cycles.
fn generate_any(rng: &mut Rng, pieces: &Pieces, status_leaves: bool) -> String {
    let is_term: Vec<bool> = (0..ENTRIES).map(|_| rng.below(2) == 0).collect();
    let mut ftl = String::new();
    for i in 0..ENTRIES {
        let value = pattern(rng, pieces, &is_term, i + 1, true);
        if is_term[i] {
            ftl.push_str(&format!("-t{i} = {value}\n    .a = y\n"));
        } else {
            let attribute = pattern(rng, pieces, &is_term, i + 1, true);
            ftl.push_str(&format!("m{i} = {value}\n    .a = {attribute}\n"));
        }
    }
    let status = pattern(rng, pieces, &is_term, 0, status_leaves);
    ftl.push_str(&format!("status = {status}\n"));
    ftl
}

/// One to three pieces, referencing entries from `first` on.
fn pattern(rng: &mut Rng, pieces: &Pieces, is_term: &[bool], first: usize, leaves: bool) -> String {
    let count = 1 + rng.below(3);
    let parts: Vec<String> = (0..count)
        .map(|_| {
            let left = is_term.len() - first;
            if left == 0 || (leaves && rng.below(5) < 2) {
                return if leaves {
                    rng.pick(pieces.leaves).to_string()
                } else {
                    "text".to_string()
                };
            }
            if let Some(var) = pieces.nested_selects
                && rng.below(4) == 0
            {
                let a = pattern(rng, pieces, is_term, first + 1, leaves);
                let b = pattern(rng, pieces, is_term, first + 1, leaves);
                return format!("{{ ${var} ->\n    [true] {a}\n   *[false] {b}\n}}");
            }
            // Whether the term uses a named argument isn't known either.
            if let Some(var) = pieces.nested_selects
                && let Some(term) = (first..is_term.len()).find(|i| is_term[*i])
                && let Some(message) = (first..is_term.len()).rfind(|i| !is_term[*i])
                && rng.below(4) == 0
            {
                return format!("{{ -t{term}({var}: m{message}) }}");
            }
            let i = first + rng.below(left);
            if !is_term[i] {
                return format!("{{ m{i}{} }}", rng.pick(&["", "", ".a"]));
            }
            // The accessor's own pattern can't use a `(Bool)` like this.
            if first > 0 && leaves && rng.below(6) == 0 {
                let argument = rng.pick(pieces.positional);
                return format!("{{ -t{i}({argument}) }}");
            }
            match rng.below(6) {
                0 => format!("{{ -t{i}.a ->\n    [x] X\n   *[y] Y\n}}"),
                // A term in the arguments is resolved first.
                1 => {
                    let argument = first + rng.below(left);
                    let kind = if is_term[argument] { "-t" } else { "m" };
                    format!("{{ -t{i}({kind}{argument}) }}")
                }
                _ => format!("{{ -t{i}{} }}", rng.pick(pieces.calls)),
            }
        })
        .collect();
    parts.join(" ")
}

fn render(ftl: &str, name: &'static str, value: FluentValue<'static>) -> Result<String, L10nError> {
    let mut args = FluentArgs::new();
    args.set(name, value);
    L10nBundle::new_without_isolation("en", ftl)
        .unwrap()
        .msg("status", Some(args))
}

/// Whether both values of the `(Bool)` argument `$on` give a proper text.
fn bool_is_fine(ftl: &str) -> bool {
    ["true", "false"].iter().all(|on| {
        render(ftl, "on", (*on).into()).is_ok_and(|s| !s.contains("true") && !s.contains("false"))
    })
}

fn bool_is_accepted(ftl: &str) -> bool {
    let contract = MessageContract {
        message: "status",
        attribute: None,
        vars: &["on"],
        bool_vars: &["on"],
        elements: &[],
    };
    match validate_ftl(ftl.as_bytes(), &[contract]) {
        Ok(()) => true,
        Err(L10nError::Validation { .. }) => false,
        Err(other) => panic!("{other:?}\n{ftl}"),
    }
}

const BOOL_LEAVES: &[&str] = &[
    "text",
    "{ $x }",
    "{ $on }",
    "{ $on ->\n    [true] yes\n   *[false] no\n}",
    "{ $on ->\n    [true] yes\n   *[false] no\n}",
    "{ $x ->\n    [true] yes\n   *[false] no\n}",
];
const BOOL_CALLS: &[&str] = &["", "(x: 1)", "(on: \"own\")", "(on: 7, x: \"own\")"];

#[test]
fn a_translation_is_accepted_exactly_when_it_renders_well() {
    let pieces = Pieces {
        leaves: BOOL_LEAVES,
        calls: BOOL_CALLS,
        positional: &["$on", "$x", "NUMBER($on), on: 7"],
        nested_selects: None,
    };
    let mut rng = Rng(1);
    let mut counts = [0, 0];
    for _ in 0..SAMPLES {
        let ftl = generate(&mut rng, &pieces, true);
        let accepted = bool_is_accepted(&ftl);
        assert_eq!(accepted, bool_is_fine(&ftl), "accepted: {accepted}\n{ftl}");
        counts[usize::from(accepted)] += 1;
    }
    assert!(counts.iter().all(|n| *n > SAMPLES / 20), "{counts:?}");
}

#[test]
fn an_accepted_translation_with_nested_selects_renders_well() {
    let mut accepted = 0;
    for var in ["on", "x"] {
        let pieces = Pieces {
            leaves: BOOL_LEAVES,
            calls: BOOL_CALLS,
            positional: &["$on", "$x", "NUMBER($on), on: 7"],
            nested_selects: Some(var),
        };
        let mut rng = Rng(2);
        for _ in 0..SAMPLES {
            let ftl = generate(&mut rng, &pieces, true);
            if bool_is_accepted(&ftl) {
                accepted += 1;
                assert!(bool_is_fine(&ftl), "{ftl}");
            }
        }
    }
    assert!(accepted > SAMPLES / 10, "{accepted}");
}

const TYPED: Pieces = Pieces {
    leaves: &[
        "text",
        "{ $n }",
        "{ $n }",
        "{ NUMBER($n) }",
        "{ $n ->\n    [1] P\n   *[other] Q\n}",
        "{ $n ->\n    [one] P\n   *[other] Q\n}",
        "{ NUMBER($n) ->\n    [one] P\n   *[other] Q\n}",
        "{ $n ->\n    [word] P\n   *[thing] Q\n}",
    ],
    calls: &["", "(n: 7)", "(n: \"own\")"],
    positional: &["$n", "NUMBER($n)", "$n, n: 7"],
    nested_selects: None,
};

/// Whether an argument `$n` of the type `typ` gives a proper text.
fn typed_is_fine(ftl: &str, typ: VarType) -> bool {
    let value = |v: &'static str| render(ftl, "n", v.into()).map(|s| s.replace(v, "V"));
    match typ {
        // Anything that needs a number renders differently for a string.
        VarType::String => match (render(ftl, "n", 1.into()), render(ftl, "n", "1".into())) {
            (Ok(number), Ok(string)) => number == string,
            _ => false,
        },
        // Anything that needs a string renders differently for the right one.
        VarType::Number => match (value("word"), value("zzz")) {
            (Ok(word), Ok(other)) => word == other,
            _ => false,
        },
        VarType::Any | VarType::Bool => panic!("not tested"),
    }
}

#[test]
fn a_translation_gets_an_accessor_exactly_when_it_fits_the_inferred_type() {
    let mut rng = Rng(3);
    let mut counts = [0, 0];
    for i in 0..SAMPLES {
        let typ = [VarType::String, VarType::Number][i % 2];
        let en = format!("# $n ({typ:?})\na = {{ $n }}\nstatus = {{ a }}\n");
        let fr = generate(&mut rng, &TYPED, true);
        let langs = [
            LangBundle::from_ftl(&en, "en.ftl", "en", true).unwrap(),
            LangBundle::from_ftl(&fr, "fr.ftl", "fr", true).unwrap(),
        ];
        let analyzed = Analyzed::from(&langs, &langs[0]);
        let generated = analyzed.common.contains(&Id::new_msg("status"));
        assert_eq!(
            generated,
            typed_is_fine(&fr, typ),
            "({typ:?}) generated: {generated}\n{fr}\n{:?}",
            analyzed.warnings
        );
        counts[usize::from(generated)] += 1;
    }
    assert!(counts.iter().all(|n| *n > SAMPLES / 20), "{counts:?}");
}

#[test]
fn an_accessor_of_the_default_locale_fits_its_inferred_type() {
    let mut rng = Rng(4);
    let mut generated = 0;
    for i in 0..SAMPLES {
        let typ = ["String", "Number"][i % 2];
        // `status` doesn't use `$n` itself, so its type is inferred.
        let rest = generate(&mut rng, &TYPED, false).replace("status = ", "status = { a } ");
        let ftl = format!("# $n ({typ})\na = {{ $n }}\n{rest}");
        if is_too_large(&ftl) {
            continue;
        }
        let langs = [LangBundle::from_ftl(&ftl, "en.ftl", "en", true).unwrap()];
        let analyzed = Analyzed::from(&langs, &langs[0]);
        if analyzed.common.contains(&Id::new_msg("status")) {
            let messages = &langs[0].messages;
            let status = messages.iter().find(|m| m.id.message == "status").unwrap();
            assert!(typed_is_fine(&ftl, status.variables[0].typ), "{ftl}");
            generated += 1;
        }
    }
    assert!(generated > SAMPLES / 20, "{generated}");
}

/// The analysis of `status`: whether it's generated, and the warnings.
fn analyze(sources: &[(&str, &str)]) -> (bool, Vec<String>) {
    let langs: Vec<LangBundle> = sources
        .iter()
        .map(|(lang, ftl)| LangBundle::from_ftl(ftl, &format!("{lang}.ftl"), lang, true).unwrap())
        .collect();
    let analyzed = Analyzed::from(&langs, &langs[0]);
    let generated = analyzed.common.contains(&Id::new_msg("status"));
    (generated, analyzed.warnings)
}

#[test]
fn an_own_string_in_number_is_not_generated() {
    let string = "# $n (String)\nstatus = { $n }\n";
    let number = "status = { NUMBER($n) }\n";
    assert_eq!(render(number, "n", "3".into()).unwrap(), "NUMBER()");
    for fr in [
        number,
        "status = { $x ->\n    [a] x\n   *[b] { NUMBER($n, minimumFractionDigits: 2) }\n}\n",
        "status = { NUMBER($n) ->\n    [one] x\n   *[other] y\n}\n",
        "m = { NUMBER($n) }\nstatus = { m }\n",
        "-n = N\n-t = { -n } { NUMBER($n) }\nstatus = { -t }\n",
        "-t = { NUMBER($x) }\nm = { $n }\nstatus = { -t(x: m) }\n",
    ] {
        let en = format!("# $x (String)\n{string}").replace("{ $n }", "{ $n } { $x }");
        let (generated, warnings) = analyze(&[("en", &en), ("fr", fr)]);
        assert!(!generated, "{fr}");
        assert!(warnings.iter().any(|w| w.contains("$n")), "{warnings:?}");
    }
    // In the default locale itself, against its own comment.
    assert!(!analyze(&[("en", &format!("# $n (String)\n{number}"))]).0);

    // Everything else is as before: a number, an argument without a type, and a
    // string that selects by plural words.
    let plural = "status = { $n ->\n    [one] x\n   *[other] y\n}\n";
    for (en, fr) in [
        ("# $n (Number)\nstatus = { $n }\n", number),
        ("status = { $n }\n", number),
        (string, plural),
        (string, string),
    ] {
        let (generated, warnings) = analyze(&[("en", en), ("fr", fr)]);
        assert!(generated, "{fr}: {warnings:?}");
    }
}

#[test]
fn a_translations_own_use_must_fit_the_inferred_type() {
    let en = "# $n (String)\na = { $n }\nstatus = { a }\n";
    let (generated, warnings) =
        analyze(&[("en", en), ("fr", "a = { $n }\nstatus = { NUMBER($n) }\n")]);
    assert!(!generated);
    assert_eq!(
        warnings,
        [
            "fr.ftl:2: message 'status' is not generated — the 'fr' translation can't use \
             its arguments: $n is used as a number in message 'status' (fr.ftl:2) but is \
             (String) in message 'status' (en.ftl:3)"
        ]
    );
}

#[test]
fn a_term_after_a_nested_term_must_fit_the_inferred_type() {
    let ftl = "# $n (String)\na = { $n }\n-n = N\n-t = { -n } { NUMBER($n) }\n\
               status = { a } { -t }\n";
    let (generated, warnings) = analyze(&[("en", ftl)]);
    assert!(!generated);
    assert_eq!(
        warnings,
        [
            "en.ftl:5: message 'status' is not generated — the 'en' translation can't use \
             its arguments: $n is used as a number in term '-t' but is (String) in message \
             'status' (en.ftl:5)"
        ]
    );
}

#[test]
fn a_nested_term_hidden_in_a_message_is_found() {
    // #57: resolving `-n` through `m` also makes `-t` lose its arguments.
    let ftl = "status = { -t(on: 1, x: 1) }\n-n = N\nm = { -n }\n";
    assert!(bool_is_accepted(&format!("{ftl}-t = {{ $x }} {{ m }}\n")));
    for after in ["{ $x }", "{ $on }", "{ z }"] {
        assert!(
            !bool_is_accepted(&format!("{ftl}z = {{ $x }}\n-t = {{ m }} {after}\n")),
            "{after}"
        );
    }
}

/// Every selector on `$n` with one to three of `keys`, repeats included, and
/// every choice of default. Each variant has its own text.
fn selectors(keys: &[&str]) -> Vec<String> {
    let mut key_lists: Vec<Vec<&str>> = vec![vec![]];
    let mut found = Vec::new();
    for _ in 0..3 {
        key_lists = key_lists
            .iter()
            .flat_map(|list| keys.iter().map(|key| [list.as_slice(), &[*key]].concat()))
            .collect();
        for list in &key_lists {
            for default in 0..list.len() {
                let variants: String = list
                    .iter()
                    .enumerate()
                    .map(|(i, key)| {
                        let star = if i == default { "*" } else { "" };
                        format!("    {star}[{key}] V{i}\n")
                    })
                    .collect();
                found.push(format!("{{ $n ->\n{variants}}}"));
            }
        }
    }
    found
}

#[test]
fn a_selector_is_accepted_exactly_when_its_argument_can_pick_more_than_the_default() {
    // The plural categories are for numbers, so they're not among the strings.
    let types: [(&str, Vec<FluentValue>); 3] = [
        (
            "String",
            vec!["male".into(), "true".into(), "false".into(), "?".into()],
        ),
        ("Number", vec![1.into(), 5.into()]),
        ("Bool", vec!["true".into(), "false".into()]),
    ];
    for select in selectors(&["male", "true", "false", "1", "other"]) {
        let single = select.matches('[').count() == 1;
        let fr = format!("extra = {select}\nstatus = {{ extra }}\n");
        for (typ, values) in &types {
            let en = match *typ {
                "Bool" => "# $n (Bool)\na = { $n ->\n    [true] y\n   *[false] n\n}\n".to_string(),
                _ => format!("# $n ({typ})\na = {{ $n }}\n"),
            };
            let shown: Vec<String> = values
                .iter()
                .map(|value| render(&fr, "n", value.clone()).unwrap())
                .collect();
            let differs = shown.iter().any(|text| *text != shown[0]);
            // With only a default, the translation needs no distinction.
            let (generated, warnings) =
                analyze(&[("en", &format!("{en}status = {{ a }}\n")), ("fr", &fr)]);
            assert_eq!(generated, single || differs, "({typ})\n{fr}\n{warnings:?}");
        }
    }
}

#[test]
fn a_translation_may_leave_out_a_distinction() {
    let (generated, warnings) = analyze(&[
        (
            "en",
            "# $g (String)\nowner = { $g ->\n    [male] his\n   *[other] their\n}\n\
             status = { owner } book\n",
        ),
        (
            "fr",
            "owner = { $g ->\n   *[other] son\n}\nstatus = { owner } livre\n",
        ),
    ]);
    assert!(generated && warnings.is_empty(), "{warnings:?}");
}

#[test]
fn only_the_first_of_duplicate_definitions_counts() {
    let mut rng = Rng(5);
    let mut counts = [0, 0];
    for _ in 0..SAMPLES {
        // Unused later definitions change nothing, whatever they are.
        let head = "# $n (String)\na = { $n }\n";
        let first = generate(&mut rng, &TYPED, false).replace("status = ", "status = { a } ");
        let later = generate(&mut rng, &TYPED, true);
        let status = |ftl: &str| {
            let langs = [LangBundle::from_ftl(ftl, "en.ftl", "en", false).unwrap()];
            let analyzed = Analyzed::from(&langs, &langs[0]);
            let warned = analyzed
                .warnings
                .iter()
                .filter(|w| w.contains("message 'status' is not generated"))
                .count();
            (analyzed.common.contains(&Id::new_msg("status")), warned)
        };
        // Entries that only `later` defines aren't referenced from `first`.
        let alone = status(&format!("{head}{first}"));
        assert_eq!(alone.1, usize::from(!alone.0), "{first}");
        assert_eq!(
            status(&format!("{head}{first}{later}")),
            alone,
            "{first}\n{later}"
        );
        counts[usize::from(alone.0)] += 1;
    }
    assert!(counts.iter().all(|n| *n > SAMPLES / 20), "{counts:?}");
}

#[test]
fn plural_words_the_default_locale_uses_as_strings_are_strings() {
    let en = "# $size (String)\nlabel = { $size ->\n    [few] a few\n   *[many] many\n}\n\
              status = { label }\n";
    let few = |ftl: &str| render(ftl, "size", "few".into()).unwrap();
    assert_eq!(few(en), "a few");
    let (generated, warnings) = analyze(&[("en", en)]);
    assert!(generated && warnings.is_empty(), "{warnings:?}");

    // A translation can use the same words, but not others: they mean a number.
    let fr = |key: &str| {
        format!("label = {{ $size ->\n    [{key}] peu\n   *[other] x\n}}\nstatus = {{ label }}\n")
    };
    assert_eq!(few(&fr("few")), "peu");
    assert!(analyze(&[("en", en), ("fr", &fr("few"))]).0);
    // Also where the default locale only references them.
    let own = "label = x\nstatus = { $size ->\n    [few] peu\n   *[many] bcp\n}\n";
    assert_eq!(few(own), "peu");
    assert!(analyze(&[("en", en), ("fr", own)]).0);
    // And where its version of `status` references another message.
    let label = "label = { $size ->\n    [few] a few\n   *[many] many\n}\n";
    let other =
        format!("# $size (String)\na = {{ $size }}\n# $size (String)\n{label}status = {{ a }}\n");
    let fr_label = format!("a = x\n{label}status = {{ label }}\n");
    assert!(analyze(&[("en", &other), ("fr", &fr_label)]).0);
    for key in ["one", "1"] {
        assert!(!analyze(&[("en", en), ("fr", &fr(key))]).0, "{key}");
    }
}

#[test]
fn what_is_only_passed_to_a_term_by_position_is_ignored() {
    // fluent-bundle resolves positional term arguments, then discards them.
    for argument in ["$on", "m", "-u", "NUMBER($on)"] {
        let ftl = format!(
            "-label = Feature\n-n = N\n-u = {{ -n }} {{ $on }}\nm = {{ $on }}\n\
             state = {{ -label({argument}) }}\nstatus = {{ state }}\n"
        );
        assert!(bool_is_fine(&ftl), "{ftl}");
        assert!(bool_is_accepted(&ftl), "{ftl}");
        // It still has to be passed.
        let unknown = ftl.replace("$on", "$gone");
        assert!(render(&unknown, "on", "true".into()).is_err());
        assert!(!bool_is_accepted(&unknown), "{unknown}");
    }
}

#[test]
fn what_is_passed_to_a_term_by_name_is_used() {
    // Unlike a positional argument, a named one can be shown by the term.
    let ftl = "m = { $on }\n-t = Is { $x }\nstate = { -t(x: m) }\nstatus = { state }\n";
    assert_eq!(render(ftl, "on", "true".into()).unwrap(), "Is true");
    assert!(!bool_is_accepted(ftl));

    let en = "# $n (String)\na = { $n }\nstatus = { a }\n";
    let fr = "-t = { $x }\nstatus = { -t(x: NUMBER($n)) }\n";
    assert_eq!(render(fr, "n", "Ada".into()).unwrap(), "");
    assert!(!analyze(&[("en", en), ("fr", fr)]).0);
}

#[test]
fn an_argument_passed_on_to_a_term_is_judged_by_what_the_term_does_with_it() {
    let ftl = |term: &str| {
        format!(
            "v = {{ $on }}\nw = {{ v }}\n-n = N\n-t = {term}\nstate = {{ -t(x: v) }} {{ -t(x: w) }}\n\
             status = {{ state }}\n"
        )
    };
    let select = "{ $x ->\n    [true] yes\n   *[false] no\n}";
    assert_eq!(
        render(&ftl(select), "on", "true".into()).unwrap(),
        "yes yes"
    );
    let either = "{ $c ->\n    [a] { -n }\n   *[b] b\n}";
    for (term, fits) in [
        (select.to_string(), true),
        ("unused".to_string(), true),
        ("{ $x ->\n    [on] yes\n   *[off] no\n}".to_string(), false),
        (format!("{select} {{ $x }}"), false),
        // `$x` may still be the term's own after the select.
        (format!("{either} {{ $x }}"), false),
    ] {
        assert_eq!(bool_is_accepted(&ftl(&term)), fits, "{term}");
    }

    let en = "# $n (String)\na = { $n }\nstatus = { a }\n";
    let fr = |key: &str| {
        format!(
            "v = {{ $n }}\n-t = {{ $x ->\n    [{key}] y\n   *[other] n\n}}\n\
             status = {{ -t(x: v) }}\n"
        )
    };
    assert!(analyze(&[("en", en), ("fr", &fr("male"))]).0);
    assert!(!analyze(&[("en", en), ("fr", &fr("1"))]).0);
}

#[test]
fn a_value_passed_on_is_accepted_exactly_when_it_works_as_text() {
    // How `$n` gets into the value: alone, or with other text. `-echo` shows
    // what it's given and nothing else.
    let values = [
        "v = { $n }",
        "w = { $n }\nv = { w }",
        "v = the { $n }",
        "v = { \"a\" }{ $n }",
        "w = the { $n }\nv = { w }",
        "w = { $n }\n-echo = { $y }\nv = { -echo(y: w) }",
        "w = { $n }\n-echo = the { $y }\nv = { -echo(y: w) }",
    ];
    // What is done with the value: by a term, directly or through another
    // one, or by `NUMBER()`.
    let select = |a: &str, b: &str| format!("{{ $x ->\n    [{a}] A\n   *[{b}] B\n}}");
    let mut bodies = vec![
        "unused".to_string(),
        "{ $x }".to_string(),
        "{ NUMBER($x) }".to_string(),
        "{ $x ->\n   *[other] only\n}".to_string(),
    ];
    for (a, b) in [
        ("male", "other"),
        ("few", "many"),
        ("one", "other"),
        ("1", "other"),
        ("true", "false"),
    ] {
        bodies.push(select(a, b));
    }
    let mut routes: Vec<String> = Vec::new();
    for body in &bodies {
        routes.push(format!("-t = {body}\nstatus = {{ -t(x: v) }}\n"));
        routes.push(format!(
            "-u = {body}\np = {{ $x }}\n-t = {{ -u(x: p) }}\nstatus = {{ -t(x: v) }}\n"
        ));
        routes.push(format!(
            "-u = {body}\np = a {{ $x }}\n-t = {{ -u(x: p) }}\nstatus = {{ -t(x: v) }}\n"
        ));
    }
    // A select on a term's attribute.
    for (a, b) in [
        ("male", "other"),
        ("few", "many"),
        ("1", "other"),
        ("true", "false"),
    ] {
        let attribute = "-t = T\n    .a = { $x }\n";
        routes.push(format!(
            "{attribute}status = {{ -t.a(x: v) ->\n    [{a}] A\n   *[{b}] B\n}}\n"
        ));
    }
    routes.push("status = { NUMBER(v) }\n".to_string());
    routes.push("status = { NUMBER(1, v) }\n".to_string());

    let types: [(&str, Vec<FluentValue>); 3] = [
        (
            "String",
            ["male", "few", "one", "true", "?"]
                .map(FluentValue::from)
                .to_vec(),
        ),
        ("Number", vec![1.into(), 5.into()]),
        ("Bool", vec!["true".into(), "false".into()]),
    ];
    let mut counts = [0, 0];
    for value in values {
        for route in &routes {
            let fr = format!("{value}\n{route}");
            for (typ, given) in &types {
                let shown: Vec<String> = given
                    .iter()
                    .map(|v| render(&fr, "n", v.clone()).unwrap())
                    .collect();
                let selects = route.contains("] A");
                let works = !shown.iter().any(|s| s.contains("NUMBER()"))
                    && !(*typ == "Bool" && shown.iter().any(|s| s.contains("true")))
                    && !(selects && shown.iter().all(|s| *s == shown[0]));
                let en = match *typ {
                    "Bool" => {
                        "# $n (Bool)\na = { $n ->\n    [true] y\n   *[false] n\n}\nstatus = { a }\n"
                            .to_string()
                    }
                    _ => format!("# $n ({typ})\na = {{ $n }}\nstatus = {{ a }}\n"),
                };
                let (generated, warnings) = analyze(&[("en", &en), ("fr", &fr)]);
                assert_eq!(
                    generated, works,
                    "({typ}) shows {shown:?}\n{fr}\n{warnings:?}"
                );
                counts[usize::from(works)] += 1;
            }
        }
    }
    assert!(counts.iter().all(|n| *n > 50), "{counts:?}");
}

#[test]
fn a_discarded_reference_does_not_decide_a_type() {
    let ftl = "# $n (String)\na = { $n }\n# $n (Number)\nb = { $n }\n# $n (Element)\nc = { $n }\n\
               -label = Files\n";
    for status in [
        "{ -label(b) } { a }",
        "{ a } { -label(b) }",
        "{ -label(c) } { a }",
        "{ -label(x: b) } { a }",
    ] {
        let ftl = format!("{ftl}status = {status}\n");
        assert!(render(&ftl, "n", "x".into()).is_ok());
        let langs = [LangBundle::from_ftl(&ftl, "en.ftl", "en", true).unwrap()];
        let analyzed = Analyzed::from(&langs, &langs[0]);
        assert!(
            analyzed.common.contains(&Id::new_msg("status")),
            "{:?}",
            analyzed.warnings
        );
        let messages = &langs[0].messages;
        let status = messages.iter().find(|m| m.id.message == "status").unwrap();
        assert_eq!(status.variables[0].typ, VarType::String);
    }
}

#[test]
fn checking_takes_time_in_proportion_to_the_file() {
    // Every level passes the next one to two terms, which each show it and
    // select by it in their own way.
    let levels = 90;
    let mut ftl = String::from("status = { m0 }\n");
    for i in 0..levels {
        let term = |name: &str| {
            format!("-{name}{i} = {{ $x }} {{ $x ->\n    [{name}{i}] 1\n   *[no] 2\n}}\n")
        };
        ftl.push_str(&format!("{}{}", term("a"), term("b")));
        ftl.push_str(&format!(
            "m{i} = {{ -a{i}(x: m{n}) }} {{ -b{i}(x: m{n}) }}\n",
            n = i + 1
        ));
    }
    ftl.push_str(&format!("m{levels} = {{ $on }}\n"));
    let start = std::time::Instant::now();
    assert!(!bool_is_accepted(&ftl));
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

#[test]
fn a_file_that_combines_into_too_much_is_rejected() {
    let many = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<String>();
    let selects = many(2000, &|i| format!("{{ $x ->\n    [k{i}] a\n   *[o] b\n}}"));
    let keys = many(20_000, &|i| format!("    [k{i}] a\n"));
    for ftl in [
        // Every variable in `m` with every selector in `-t`.
        format!(
            "m = {}\n-t = {selects}\nstatus = {{ -t(x: m) }}\n",
            many(6000, &|i| format!("{{ $a{i} }}"))
        ),
        // Every message with every key.
        format!(
            "{}-t = {{ $x ->\n{keys}   *[o] b\n}}\nm = {}\nstatus = {{ -t(x: m) }}\n",
            many(5000, &|i| format!("m{i} = {{ $on }}\n")),
            many(5000, &|i| format!("{{ m{i} }}")),
        ),
    ] {
        let start = std::time::Instant::now();
        assert!(!bool_is_accepted(&ftl));
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    // Many violations, and many references to one large message.
    let unknown = format!(
        "m = {}\nstatus = {{ m }}\n",
        many(40_000, &|i| format!("{{ $a{i} }}"))
    );
    let same = format!(
        "m = {}\nstatus = {}\n",
        "{ $on }".repeat(8000),
        "{ m }".repeat(8000)
    );
    for ftl in [unknown, same] {
        let start = std::time::Instant::now();
        assert!(!bool_is_accepted(&ftl));
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}

#[test]
fn nesting_counts_towards_the_depth() {
    let nest = |levels: usize, inner: &str| {
        let mut nested = inner.to_string();
        for _ in 0..levels {
            nested = format!("{{ $on ->\n    [true] x\n   *[false] {nested}\n}}");
        }
        nested
    };
    for levels in [1, 99, 100, 101] {
        let ftl = format!("status = {{ m }}\nm = {}\n", nest(levels - 1, "x"));
        let formats = render(&ftl, "on", "false".into()).is_ok();
        assert_eq!(formats, levels <= 100);
        assert_eq!(bool_is_accepted(&ftl), formats, "{levels}");
    }
    // Rejected, rather than overflowing the stack.
    let selects: String = (0..99)
        .map(|i| format!("m{i} = {}\n", nest(20, &format!("{{ m{} }}", i + 1))))
        .collect();
    let arguments: String = (0..99)
        .map(|i| {
            let (open, close) = ("NUMBER(".repeat(30), ")".repeat(30));
            format!("m{i} = {{ {open}m{}{close} }}\n", i + 1)
        })
        .collect();
    for links in [selects, arguments] {
        assert!(!bool_is_accepted(&format!(
            "status = {{ m0 }}\n{links}m99 = x\n"
        )));
    }
}

#[test]
fn a_passed_on_message_may_have_a_word_for_the_term() {
    let en = "# $n (Number)\ncount = { $n }\nstatus = { count } files\n";
    let fr = "count = { $n ->\n    [one] one\n   *[other] { $n }\n}\n\
              -files = { $c ->\n    [one] fichier\n   *[other] fichiers\n}\n\
              status = { count } { -files(c: count) }\n";
    assert_eq!(render(fr, "n", 1.into()).unwrap(), "one fichier");
    assert_eq!(render(fr, "n", 5.into()).unwrap(), "5 fichiers");
    let (generated, warnings) = analyze(&[("en", en), ("fr", fr)]);
    assert!(generated, "{warnings:?}");
}

#[test]
fn a_plural_selector_does_not_make_its_own_argument_a_string() {
    let en = "# $n (String)\na = { $n }\n-n = N\n\
              -t = { -n } { $n ->\n    [one] item\n   *[other] items\n}\nstatus = { a } { -t }\n";
    assert_eq!(render(en, "n", "1".into()).unwrap(), "1 N items");
    assert!(!analyze(&[("en", en)]).0);
}

/// `status` referencing `length` messages, each through the one before it.
fn chain(length: usize) -> String {
    let links: String = (1..length)
        .map(|i| format!("m{} = {{ m{i} }}\n", i - 1))
        .collect();
    format!("status = {{ m0 }}\n{links}m{} = x\n", length - 1)
}

#[test]
fn a_chain_of_references_is_accepted_as_deep_as_fluent_formats_it() {
    for length in [1, 50, 99, 100, 101, 102, 300] {
        let ftl = chain(length);
        let formats = render(&ftl, "on", "true".into()).is_ok();
        assert_eq!(formats, length <= 100, "{length}");
        assert_eq!(bool_is_accepted(&ftl), formats, "{length}");
    }
    // Also through a term's named argument.
    for length in [98, 99, 100, 101] {
        let ftl = chain(length).replace("status = { m0 }", "-t = done\nstatus = { -t(x: m0) }");
        let formats = render(&ftl, "on", "true".into()).is_ok();
        assert_eq!(bool_is_accepted(&ftl), formats, "{length}");
    }
    // Also when the deep part was reached by a shorter route before.
    let two = |status: &str| {
        let (a, b) = (chain(60), chain(60).replace("m", "q"));
        let a = a.replace("status = { m0 }\n", "");
        let b = b
            .replace("status = { q0 }\n", "")
            .replace("q59 = x", "q59 = { m0 }");
        format!("{a}{b}status = {status}\n")
    };
    for status in ["{ m0 } { q0 }", "{ q0 } { m0 }"] {
        assert!(render(&two(status), "on", "true".into()).is_err());
        assert!(!bool_is_accepted(&two(status)), "{status}");
    }
    // Rejected, rather than overflowing the stack.
    assert!(!bool_is_accepted(&chain(50_000)));
}

/// `status` has `n` placeables at most, in ways fluent-bundle counts differently.
#[test]
fn placeables_are_counted_like_fluent_bundle_does() {
    let show = "{ $on }";
    let bool_select =
        |yes: &str, no: &str| format!("{{ $on ->\n    [true] {yes}\n   *[false] {no}\n}}");
    // Shows nothing of `$on`, which is Boolean.
    let many = |n: usize| "{ \"x\" }".repeat(n);
    for n in [99, 100, 101, 102] {
        for ftl in [
            format!("status = {}\n", many(n)),
            format!("status = text {} text\n", "{ 1 }".repeat(n)),
            // Nested ones count once.
            format!("status = {}\n", "{ { { \"x\" } } }".repeat(n)),
            format!(
                "m = {}\nstatus = {{ m }}{{ m }}{}\n",
                many(40),
                many(n - 82)
            ),
            format!("m = text\nstatus = {}\n", "{ m }".repeat(n)),
            format!("-t = {}\nstatus = {{ -t }}\n", many(n - 1)),
            format!("m =\n    .a = {}\nstatus = {{ m.a }}\n", many(n - 1)),
            // Arguments are resolved whether the term uses them or not.
            format!(
                "m = {}\n-t = {{ $x }}{{ $x }}\nstatus = {{ -t(x: m) }}\n",
                many(n - 3)
            ),
            format!("m = {}\n-t = text\nstatus = {{ -t(x: m) }}\n", many(n - 1)),
            format!(
                "m = {}\n-t = text\nstatus = {{ -t(m, x: 1) }}\n",
                many(n - 1)
            ),
            format!("m = {}\nstatus = {{ NUMBER(1, x: m) }}\n", many(n - 1)),
            // One variant.
            format!("status = {}\n", bool_select("x", &many(n - 1))),
            format!("status = {}\n", bool_select(&many(50), &many(n - 1))),
            format!(
                "-t = T\n    .a = {}\nstatus = {{ -t.a ->\n    [x] x\n   *[y] {}\n}}\n",
                many(50),
                many(n - 51)
            ),
        ] {
            assert!(!ftl.contains(show));
            let formats = render(&ftl, "on", "false".into()).is_ok();
            assert_eq!(formats, n <= 100, "{n}\n{ftl}");
            assert_eq!(bool_is_accepted(&ftl), formats, "{n}\n{ftl}");
            let en = format!("# $on (Bool)\n{ftl}");
            assert_eq!(analyze(&[("en", &en)]).0, formats, "{n}\n{ftl}");
        }
    }
}

/// A structured message is formatted in parts.
#[test]
fn placeables_of_structured_messages_count_per_part() {
    use crate::ElementContract;
    use crate::prelude::L10nBundle;

    let many = |n: usize| "{ \"x\" }".repeat(n);
    let contract = MessageContract {
        message: "status",
        attribute: None,
        vars: &[],
        bool_vars: &[],
        elements: &[
            ElementContract {
                name: "icon",
                is_term: false,
            },
            ElementContract {
                name: "link",
                is_term: true,
            },
        ],
    };
    for (before, term, after) in [(100, 99, 100), (101, 1, 1), (1, 100, 1), (1, 1, 101)] {
        let ftl = format!(
            "-link = {}\nstatus = {}{{ $icon }}{}{{ -link }}{}\n",
            many(term),
            many(before),
            many(before),
            many(after)
        );
        let bundle = L10nBundle::new("en", ftl.as_str()).unwrap();
        let formats = bundle
            .msg_segments("status", &["icon"], &["link"], None)
            .is_ok();
        assert_eq!(formats, (before, term, after) == (100, 99, 100));
        assert_eq!(
            validate_ftl(ftl.as_bytes(), &[contract]).is_ok(),
            formats,
            "{before} {term}"
        );
        let en = ftl.replace("status =", "# $icon (Element)\n# -link (Element)\nstatus =");
        assert_eq!(
            analyze(&[("en", &en)]).0,
            formats,
            "{before} {term} {after}"
        );
    }
}

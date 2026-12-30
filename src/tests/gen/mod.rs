// These are generated fixtures; the manual `impl Default` is intentional
// (the default language is chosen at generation time).
#![allow(unused, clippy::derivable_impls)]
mod attrib_only_gen;
mod complex_gen;
mod mixed_args_gen;
mod msg_element_gen;
mod msg_number_gen;
mod msg_reference_gen;
mod msg_string_gen;
mod msg_text_gen;
mod msg_with_attrib_gen;
mod msg_with_var_gen;
mod res_msg_text_gen;
mod rust_names_gen;
mod shown_messages_gen;
mod test_locales_gen;
mod test_locales_missing_msg_gen;
mod test_locales_multi_resources_gen;

/// Keyword-named variables, a variable named like the accessor's own locals,
/// and a language name that needs escaping all compile and render.
#[test]
fn generated_names_are_escaped() {
    use rust_names_gen::{L10n, Nav};
    let strs = L10n::En.load();
    let plain = |s: String| s.replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(L10n::En.language_name(), r#"Say "hi" \ bye"#);
    assert_eq!(plain(strs.msg_kind("noun")), "Kind: noun");
    assert_eq!(plain(strs.msg_count(3)), "3 items");
    assert_eq!(plain(strs.msg_args("a", "b")), "a and b");
    assert_eq!(plain(strs.msg_menu_tooltip("x")), "Tooltip for x");
    let nav = strs.msg_nav("home");
    assert_eq!(nav.s0, "Go ");
    assert_eq!(plain(nav.s1), " to home");
    let _: Nav = strs.msg_nav("home");
}

#[test]
fn generated_bool_accessor_selects_both_branches() {
    let strings = msg_string_gen::L10n::En.load();
    assert_eq!(strings.msg_feature_status(true), "Enabled");
    assert_eq!(strings.msg_feature_status(false), "Disabled");
}

/// Accessors take the arguments of the messages they reference, and external
/// translations are held to the same contract.
#[test]
fn referenced_arguments_are_passed_through() {
    use msg_reference_gen::{L10n, L10nLanguage};
    let strs = L10n::En.load();
    let plain = |s: String| s.replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(plain(strs.msg_welcome("Ada")), "Hello, Ada! Welcome back.");
    // Its own arguments come first.
    assert_eq!(
        plain(strs.msg_inbox(3, "Ada")),
        "Hello, Ada! Welcome back. You have 3 unread."
    );
    assert_eq!(plain(strs.msg_page_tooltip("Ada")), "Title for Ada");
    assert_eq!(plain(strs.msg_status(true)), "Feature is on");
    let banner = strs.msg_banner("Ada");
    assert_eq!(banner.s0, "See ");
    assert_eq!(plain(banner.s1), " now. Hello, Ada!");

    let ftl = include_str!("msg_reference_gen.ftl");
    L10nLanguage::new_external("en", ftl).unwrap();
    // A translation may use the argument directly instead of the reference.
    let inlined = ftl.replace("{ greeting } Welcome", "Welcome { $name }");
    assert_ne!(inlined, ftl);
    L10nLanguage::new_external("en", inlined).unwrap();
}

#[test]
fn mixed_argument_types_are_passed_on() {
    let strs = mixed_args_gen::L10n::En.load();
    let plain = |s: String| s.replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(plain(strs.msg_own("s", 2, true, "x", 3)), "s 2 on x 3");
    assert_eq!(plain(strs.msg_own_attr("x", "s")), "x s");
    assert_eq!(plain(strs.msg_inferred("s", 1.5)), "s 1.5");
    let parts = strs.msg_structured(1, String::from("s"));
    assert_eq!(plain(parts.to_string()), "1  s");
}

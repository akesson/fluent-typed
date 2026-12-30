use super::assert_gen;

/// Arguments inferred through references: directly, through a chain, from an
/// attribute, next to a message's own variables, and in an `(Element)` message.
const FTL: &str = r#"
language-name = English

welcome = { greeting } Welcome back.

# $name (String) - The user's name.
greeting = Hello, { $name }!
    .title = Title for { $name }

# $count (Number) - Unread messages.
inbox = { welcome } You have { $count } unread.

page =
    .tooltip = { greeting.title }

# $on (Bool) - Whether it is on.
state = { $on ->
    [true] on
   *[false] off
}
status = Feature is { state }

# $icon (Element) - An icon.
banner = See { $icon } now. { greeting }
"#;

#[test]
fn typed_gen() {
    assert_gen(module_path!(), "test", FTL);
}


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

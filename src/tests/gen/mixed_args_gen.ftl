# $s (String)
# $n (Number)
# $b (Bool)
own = { $s } { $n } { $b ->
    [true] on
   *[false] off
} { $x } { $y }
    .attr = { $x } { $s }

# $s (String)
text = { $s }
untyped = { $x }
inferred = { text } { untyped }

# $s (String)
# $icon (Element)
structured = { $x } { $icon } { $s }

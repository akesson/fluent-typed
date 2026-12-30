plain = Text
# $n (Number)
number = { $n } files
# $s (String)
text = Hi { $s }
# $b (Bool)
flag = { $b ->
    [true] on
   *[false] off
}
untyped = Any { $x }
# $n (Number)
# $s (String)
mixed = { $n } { $s } { $x }
# $icon (Element)
structured = Click { $icon } now
    .tip = Tip { $x }
in-term = Term
-term = { in-term }
type = Keyword
unused = Never shown

all = { type } { plain } { number } { text } { flag } { untyped } { mixed }
    .tip = { all } { structured.tip }
nested = { all } { -term }
in-select = { $x ->
    [a] { plain }
   *[b] b
}
# $icon (Element)
banner = { $icon } { text }

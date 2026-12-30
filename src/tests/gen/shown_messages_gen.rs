// This file is generated. Do not edit it manually.
use crate::prelude::*;
use std::{fmt::Display, ops::Deref, slice::Iter, str::FromStr};

static LANG_DATA: &[u8] = include_bytes!("shown_messages_gen.ftl");
/// The message contract of every generated accessor: what an `.ftl` must
/// define for this API. Pass it to `fluent_typed::validate_ftl` to check a
/// translation without loading it (e.g. in CI).
#[allow(dead_code)]
pub static MESSAGE_CONTRACTS: &[MessageContract] = &[
    MessageContract {
        message: "plain",
        attribute: None,
        vars: &[],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "number",
        attribute: None,
        vars: &["n"],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "text",
        attribute: None,
        vars: &["s"],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "flag",
        attribute: None,
        vars: &["b"],
        bool_vars: &["b"],
        elements: &[],
    },
    MessageContract {
        message: "untyped",
        attribute: None,
        vars: &["x"],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "mixed",
        attribute: None,
        vars: &["n", "s", "x"],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "structured",
        attribute: None,
        vars: &[],
        bool_vars: &[],
        elements: &[ElementContract {
            name: "icon",
            is_term: false,
        }],
    },
    MessageContract {
        message: "structured",
        attribute: Some("tip"),
        vars: &["x"],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "in-term",
        attribute: None,
        vars: &[],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "type",
        attribute: None,
        vars: &[],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "unused",
        attribute: None,
        vars: &[],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "all",
        attribute: None,
        vars: &["n", "s", "b", "x"],
        bool_vars: &["b"],
        elements: &[],
    },
    MessageContract {
        message: "all",
        attribute: Some("tip"),
        vars: &["n", "s", "b", "x"],
        bool_vars: &["b"],
        elements: &[],
    },
    MessageContract {
        message: "nested",
        attribute: None,
        vars: &["n", "s", "b", "x"],
        bool_vars: &["b"],
        elements: &[],
    },
    MessageContract {
        message: "in-select",
        attribute: None,
        vars: &["x"],
        bool_vars: &[],
        elements: &[],
    },
    MessageContract {
        message: "banner",
        attribute: None,
        vars: &["s"],
        bool_vars: &[],
        elements: &[ElementContract {
            name: "icon",
            is_term: false,
        }],
    },
];
#[allow(dead_code)]
static ALL_LANGS: [L10n; 1] = [
    // languages as an array
    L10n::En,
];

/// The languages that have translations available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum L10n {
    En,
}

impl Default for L10n {
    fn default() -> Self {
        Self::En
    }
}

impl FromStr for L10n {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "en" => Ok(Self::En),
            _ => Err(format!("Unknown language: {}", s)),
        }
    }
}

impl Deref for L10n {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::En => "en",
        }
    }
}

impl AsRef<str> for L10n {
    fn as_ref(&self) -> &str {
        self
    }
}

impl Display for L10n {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.deref())
    }
}

// Language helpers: not every app uses all of them, and an unused one is not a
// stale translation, so they don't produce dead-code warnings.
#[allow(dead_code)]
impl L10n {
    /// All languages with built-in translations.
    pub fn iter() -> Iter<'static, L10n> {
        ALL_LANGS.iter()
    }

    fn byte_range(&self) -> std::ops::Range<usize> {
        match self {
            Self::En => 0..599,
        }
    }
    /// Load a L10nLanguage from the embedded data.
    pub fn load(&self) -> L10nLanguage {
        L10nLanguage::new(self, &LANG_DATA[self.byte_range()])
            .expect("fluent-typed: the embedded .ftl could not be loaded. This is a build-time bug; please report it.")
    }

    /// Load all languages (L10nLanguage) from the embedded data.
    pub fn load_all() -> L10nLanguageVec {
        L10nLanguageVec::load(
            LANG_DATA,
            Self::iter().map(|lang| (lang, lang.byte_range())),
        )
        .expect("fluent-typed: the embedded .ftl could not be loaded. This is a build-time bug; please report it.")
    }
}

/// A thin wrapper around the Fluent messages for one language.
///
/// It provides functions for each message that was found in
/// all the languages at build time.
#[derive(Debug)]
pub struct L10nLanguage(L10nBundle);

impl L10nLanguage {
    /// Load the L10n resources for the given language. The language
    /// has to be a valid LanguageIdentifier or otherwise
    /// an error is returned.
    ///
    /// The bytes are expected to be the contents of a .ftl file. An owned
    /// buffer (`Vec<u8>`, `String`) is moved in without copying; a borrowed
    /// one (`&[u8]`, `&str`) is copied once.
    #[allow(dead_code)]
    pub fn new(lang: impl AsRef<str>, bytes: impl Into<Vec<u8>>) -> Result<Self, L10nError> {
        Ok(Self(L10nBundle::new(lang, bytes)?))
    }

    /// Load external `.ftl` bytes — read from disk, downloaded, etc. — after
    /// validating them against the message contract compiled into this API.
    ///
    /// A translation where a message is missing or misspelled, uses a variable
    /// this API never passes, drops an `(Element)` marker, references a
    /// message or term that doesn't exist, or calls a function other than
    /// `NUMBER()` is rejected here with `L10nError::Validation` (listing every
    /// violation) instead of panicking later in an accessor.
    ///
    /// Use this to load a language that was not compiled in, or to hot-reload
    /// a translation under revision. Pass the buffer by value (e.g. straight
    /// from `std::fs::read`) to avoid a copy.
    #[allow(dead_code)]
    pub fn new_external(
        lang: impl AsRef<str>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<Self, L10nError> {
        let bytes = bytes.into();
        validate_ftl(&bytes, MESSAGE_CONTRACTS)?;
        Self::new(lang, bytes)
    }

    pub fn msg_plain(&self) -> String {
        self.0.msg("plain", None).unwrap()
    }
    /// $n (Number)
    pub fn msg_number<F0: Into<FluentNumber>>(&self, n: F0) -> String {
        let mut _args = FluentArgs::new();
        _args.set("n", n.into());
        self.0.msg("number", Some(_args)).unwrap()
    }
    /// $s (String)
    pub fn msg_text<F0: AsRef<str>>(&self, s: F0) -> String {
        let mut _args = FluentArgs::new();
        _args.set("s", s.as_ref());
        self.0.msg("text", Some(_args)).unwrap()
    }
    /// $b (Bool)
    pub fn msg_flag(&self, b: bool) -> String {
        let mut _args = FluentArgs::new();
        _args.set("b", if b { "true" } else { "false" });
        self.0.msg("flag", Some(_args)).unwrap()
    }
    pub fn msg_untyped<'a, F0: Into<FluentValue<'a>>>(&self, x: F0) -> String {
        let mut _args = FluentArgs::new();
        _args.set("x", x.into());
        self.0.msg("untyped", Some(_args)).unwrap()
    }
    /// $n (Number)
    /// $s (String)
    pub fn msg_mixed<'a, F0: Into<FluentNumber>, F1: AsRef<str>, F2: Into<FluentValue<'a>>>(
        &self,
        n: F0,
        s: F1,
        x: F2,
    ) -> String {
        let mut _args = FluentArgs::new();
        _args.set("n", n.into());
        _args.set("s", s.as_ref());
        _args.set("x", x.into());
        self.0.msg("mixed", Some(_args)).unwrap()
    }
    /// $icon (Element)
    pub fn msg_structured(&self) -> Structured {
        let _segments: [Segment; 3] = self
            .0
            .msg_segments("structured", &["icon"], &[], None)
            .unwrap()
            .try_into()
            .unwrap();
        let [_seg0, _, _seg2] = _segments;
        Structured {
            s0: _seg0.into_text(),
            icon: ElementGap,
            s1: _seg2.into_text(),
        }
    }
    pub fn msg_structured_tip<'a, F0: Into<FluentValue<'a>>>(&self, x: F0) -> String {
        let mut _args = FluentArgs::new();
        _args.set("x", x.into());
        self.0.attr("structured", "tip", Some(_args)).unwrap()
    }
    pub fn msg_in_term(&self) -> String {
        self.0.msg("in-term", None).unwrap()
    }
    pub fn msg_type(&self) -> String {
        self.0.msg("type", None).unwrap()
    }
    pub fn msg_unused(&self) -> String {
        self.0.msg("unused", None).unwrap()
    }
    pub fn msg_all<'a, F0: Into<FluentNumber>, F1: AsRef<str>, F3: Into<FluentValue<'a>>>(
        &self,
        n: F0,
        s: F1,
        b: bool,
        x: F3,
    ) -> String {
        // Shown as part of this message, so not unused.
        let _ = Self::msg_plain;
        let _ = Self::msg_number::<i32>;
        let _ = Self::msg_text::<&str>;
        let _ = Self::msg_flag;
        let _ = Self::msg_untyped::<&str>;
        let _ = Self::msg_mixed::<i32, &str, &str>;
        let _ = Self::msg_type;
        let mut _args = FluentArgs::new();
        _args.set("n", n.into());
        _args.set("s", s.as_ref());
        _args.set("b", if b { "true" } else { "false" });
        _args.set("x", x.into());
        self.0.msg("all", Some(_args)).unwrap()
    }
    pub fn msg_all_tip<'a, F0: Into<FluentNumber>, F1: AsRef<str>, F3: Into<FluentValue<'a>>>(
        &self,
        n: F0,
        s: F1,
        b: bool,
        x: F3,
    ) -> String {
        // Shown as part of this message, so not unused.
        let _ = Self::msg_structured_tip::<&str>;
        let _ = Self::msg_all::<i32, &str, &str>;
        let mut _args = FluentArgs::new();
        _args.set("n", n.into());
        _args.set("s", s.as_ref());
        _args.set("b", if b { "true" } else { "false" });
        _args.set("x", x.into());
        self.0.attr("all", "tip", Some(_args)).unwrap()
    }
    pub fn msg_nested<'a, F0: Into<FluentNumber>, F1: AsRef<str>, F3: Into<FluentValue<'a>>>(
        &self,
        n: F0,
        s: F1,
        b: bool,
        x: F3,
    ) -> String {
        // Shown as part of this message, so not unused.
        let _ = Self::msg_in_term;
        let _ = Self::msg_all::<i32, &str, &str>;
        let mut _args = FluentArgs::new();
        _args.set("n", n.into());
        _args.set("s", s.as_ref());
        _args.set("b", if b { "true" } else { "false" });
        _args.set("x", x.into());
        self.0.msg("nested", Some(_args)).unwrap()
    }
    pub fn msg_in_select<'a, F0: Into<FluentValue<'a>>>(&self, x: F0) -> String {
        // Shown as part of this message, so not unused.
        let _ = Self::msg_plain;
        let mut _args = FluentArgs::new();
        _args.set("x", x.into());
        self.0.msg("in-select", Some(_args)).unwrap()
    }
    /// $icon (Element)
    pub fn msg_banner<F0: AsRef<str>>(&self, s: F0) -> Banner {
        // Shown as part of this message, so not unused.
        let _ = Self::msg_text::<&str>;
        let mut _args = FluentArgs::new();
        _args.set("s", s.as_ref());
        let _segments: [Segment; 3] = self
            .0
            .msg_segments("banner", &["icon"], &[], Some(_args))
            .unwrap()
            .try_into()
            .unwrap();
        let [_seg0, _, _seg2] = _segments;
        Banner {
            s0: _seg0.into_text(),
            icon: ElementGap,
            s1: _seg2.into_text(),
        }
    }
}

/// Structured output for message 'structured'.
///
/// Render the fields in declaration order. To keep bidirectional text correct,
/// wrap each field — and each element the app injects — in an isolated bidi run
/// (an HTML `<bdi>`, or `unicode-bidi: isolate`), with the container set to the
/// locale's base direction.
#[derive(Debug, Clone, PartialEq)]
pub struct Structured {
    /// A resolved run of translated text.
    pub s0: String,
    /// Element slot: the app injects its own UI element here.
    pub icon: ElementGap,
    /// A resolved run of translated text.
    pub s1: String,
}

impl ::core::fmt::Display for Structured {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        write!(f, "{}{}", self.s0, self.s1)
    }
}

/// Structured output for message 'banner'.
///
/// Render the fields in declaration order. To keep bidirectional text correct,
/// wrap each field — and each element the app injects — in an isolated bidi run
/// (an HTML `<bdi>`, or `unicode-bidi: isolate`), with the container set to the
/// locale's base direction.
#[derive(Debug, Clone, PartialEq)]
pub struct Banner {
    /// A resolved run of translated text.
    pub s0: String,
    /// Element slot: the app injects its own UI element here.
    pub icon: ElementGap,
    /// A resolved run of translated text.
    pub s1: String,
}

impl ::core::fmt::Display for Banner {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        write!(f, "{}{}", self.s0, self.s1)
    }
}

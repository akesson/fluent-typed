//! The compiler's "never used" warnings are about messages nothing shows: a
//! message that is shown through another one is in use.

use std::{fs, path::Path, process::Command};

#[test]
fn a_message_shown_through_another_one_is_not_reported() {
    let dir = Path::new("target/test-unused-messages");
    let _ = fs::remove_dir_all(dir.join("locales"));
    let _ = fs::remove_dir_all(dir.join("gen"));
    for folder in ["src", "gen", "locales/en"] {
        fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let root = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    let write = |file: &str, content: &str| fs::write(dir.join(file), content).unwrap();
    write(
        "Cargo.toml",
        &format!(
            r#"[package]
name = "unused-messages"
version = "0.0.0"
edition = "2024"

[workspace]

[dependencies]
fluent-typed = {{ path = "{root}" }}

[build-dependencies]
fluent-typed = {{ path = "{root}", features = ["build"] }}
"#
        ),
    );
    write(
        "build.rs",
        r#"fn main() -> std::process::ExitCode {
    fluent_typed::build_from_locales_folder(
        fluent_typed::BuildOptions::default().with_output_file_path("gen/l10n.rs"),
    )
}
"#,
    );
    write(
        "src/main.rs",
        r#"mod l10n {
    include!("../gen/l10n.rs");
}

fn main() {
    println!("{}", l10n::L10n::En.load().msg_welcome("Ada"));
}
"#,
    );
    write(
        "locales/en/main.ftl",
        "# $name (String)\n\
         greeting = Hello, { $name }!\n\
         product = Acme\n\
         -signature = From { product }\n\
         welcome = { greeting } { -signature }\n\
         old-title = Old\n\
         old-page = { old-title }\n",
    );

    // Its own target folder, or this would wait for the running `cargo test`.
    let out = Command::new("cargo")
        .args(["check", "--message-format", "short"])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", "target")
        .env("CARGO_TERM_COLOR", "never")
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    let warnings: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("never used"))
        .collect();
    assert_eq!(warnings.len(), 1, "{stderr}");
    assert!(
        warnings[0].ends_with("methods `msg_old_title` and `msg_old_page` are never used"),
        "{stderr}"
    );
}

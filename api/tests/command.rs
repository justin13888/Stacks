//! The `stacks-api` program's arguments, by running it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::{Command, Output};

use stacks_link::SecretKey;

/// `stacks-api` with `argument` and no configuration, so that reading it would
/// fail.
fn run(argument: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stacks-api"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("WW_") {
            command.env_remove(name);
        }
    }
    // Away from the checkout, whose `.env` it would read.
    command
        .current_dir(std::env::temp_dir())
        .arg(argument)
        .output()
        .expect("stacks-api runs")
}

#[test]
fn a_link_key_is_made_before_anything_is_configured() {
    let output = run("generate-link-key");
    assert!(output.status.success(), "{output:?}");
    let told = String::from_utf8(output.stdout).unwrap();
    let secret = told
        .split_whitespace()
        .find(|word| word.starts_with("stacks-link-sk1_"))
        .expect("a secret");
    let key = SecretKey::from_encoded(secret).unwrap();
    assert!(told.contains(&key.fingerprint().to_string()));
}

#[test]
fn an_unknown_argument_is_refused_by_name() {
    let output = run("generate-link-keys");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("unknown command"), "{said}");
    assert!(said.contains("generate-link-keys"), "{said}");
}

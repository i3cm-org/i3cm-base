//! `--help` names the environment variables of the token and the database but never shows their
//! values.

use std::process::Command;

#[test]
fn help_names_the_secret_variables_but_not_their_values() {
    let out = Command::new(env!("CARGO_BIN_EXE_i3cm-loadtest"))
        .arg("--help")
        .env("I3CM_TOKEN", "tok-s3cret")
        .env("I3CM_LOADTEST_DATABASE_URL", "postgres://u:s3cret@h/db")
        .output()
        .expect("i3cm-loadtest");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("s3cret"), "--help shows a secret value:\n{text}");
    assert!(text.contains("I3CM_TOKEN"), "{text}");
    assert!(text.contains("I3CM_LOADTEST_DATABASE_URL"), "{text}");
}

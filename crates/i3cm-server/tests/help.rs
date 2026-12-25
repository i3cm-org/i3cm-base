//! `--help` names the environment variables of secret settings but never shows their values.

use std::process::Command;

const SECRET: &str = "s3cret";

fn help(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_i3cm-server"))
        .args(args)
        .arg("--help")
        .env("I3CM_DATABASE_URL", format!("postgres://u:{SECRET}@h/db"))
        .env("I3CM_PUBLIC_URL", format!("https://u:{SECRET}@i3cm.example"))
        .env("I3CM_REGISTRY", format!("https://u:{SECRET}@registry.example/registry.json"))
        .output()
        .expect("i3cm-server");
    assert!(out.status.success(), "{args:?} --help: {}", String::from_utf8_lossy(&out.stderr));
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!text.contains(SECRET), "{args:?} --help shows a secret value:\n{text}");
    text
}

#[test]
fn help_names_the_database_variable_but_not_its_value() {
    for args in [&[][..], &["module"], &["serve"], &["module", "install"]] {
        assert!(help(args).contains("I3CM_DATABASE_URL"), "{args:?} --help does not name I3CM_DATABASE_URL");
    }
}

#[test]
fn help_hides_the_values_of_other_urls() {
    assert!(help(&["module", "install"]).contains("I3CM_REGISTRY"));
    assert!(help(&["offers", "enable"]).contains("I3CM_PUBLIC_URL"));
    assert!(help(&["offers", "external"]).contains("I3CM_PUBLIC_URL"));
}

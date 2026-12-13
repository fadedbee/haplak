//! The shop's config, as its binary reads it: the file, the flags given over
//! it, and the defaults, the shop's own settings included; and a file with
//! a mistake in it refused, saying where.

use std::process::Command;

/// What `shop --config FILE FLAGS show-config` prints, and whether it
/// succeeded, for a config file holding `config`.
fn show(name: &str, config: &str, flags: &[&str]) -> (bool, String) {
    let dir = std::env::temp_dir()
        .join(format!("ch19-settings-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("n0.json");
    std::fs::write(&file, config).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shop"))
        .arg("--config")
        .arg(&file)
        .args(flags)
        .arg("show-config")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let printed = String::from_utf8_lossy(&out.stdout).into_owned();
    let said = String::from_utf8_lossy(&out.stderr);
    (out.status.success(), printed + &said)
}

// ANCHOR: show
#[test]
fn the_file_then_the_flags_given_then_the_defaults() {
    let config = r#"{
        "node": {"id": 0, "quiet": true},
        "http": "127.0.0.1:8080",
        "secret_file": "secret",
        "app": {"report_hour": 9}
    }"#;
    let flags = ["--http", "127.0.0.1:9000", "--low-stock", "5"];
    let (ok, shown) = show("order", config, &flags);
    assert!(ok, "{shown}");
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["app"]["report_hour"], 9); // the file's
    assert_eq!(shown["app"]["low_stock"], 5); // a flag's
    assert_eq!(shown["http"], "127.0.0.1:9000"); // a flag's
    assert_eq!(shown["node"]["quiet"], true); // the file's
    assert_eq!(shown["node"]["fsync"], false); // a default
}
// ANCHOR_END: show

// ANCHOR: mistake
#[test]
fn a_mistake_in_the_settings_is_refused() {
    let config = r#"{
        "http": "127.0.0.1:8080",
        "secret_file": "secret",
        "app": {"low_stok": 5}
    }"#;
    let (ok, said) = show("mistake", config, &[]);
    assert!(!ok);
    assert!(said.contains("n0.json"), "{said}");
    assert!(said.contains("unknown field `low_stok`"), "{said}");
}
// ANCHOR_END: mistake

// ANCHOR: mail
#[test]
fn a_mail_server_is_set_in_the_mail_object() {
    let config = r#"{
        "http": "127.0.0.1:8080",
        "secret_file": "/etc/shop/secret",
        "mail": {
            "from": "Kettle & Crumb <orders@kettle-and-crumb.example>",
            "smtp_host": "smtp.example.net",
            "smtp_username": "kettle",
            "smtp_password_file": "/etc/shop/smtp-password"
        }
    }"#;
    let (ok, shown) = show("mail", config, &[]);
    assert!(ok, "{shown}");
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["mail"]["smtp_security"], "starttls"); // port 587
}
// ANCHOR_END: mail

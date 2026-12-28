//! Runs the built program with its own settings folder.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn a_key_that_cannot_be_checked_is_still_reported_as_stored() {
    let dir = std::env::temp_dir().join(format!("dictate-key-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Nothing listens on port 1.
    std::fs::write(
        dir.join("config.toml"),
        "[openai]\nurl = \"http://127.0.0.1:1/v1\"\n",
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dictate"))
        .args(["key", "set", "openai"])
        .env("DICTATE_ANYTHING_CONFIG_DIR", &dir)
        .env("DICTATE_ANYTHING_DATA_DIR", &dir)
        .env_remove("OPENAI_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"made-up").unwrap();
    let out = child.wait_with_output().unwrap();
    let stored = std::fs::read_to_string(dir.join("credentials.toml"));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(stored.unwrap().contains("made-up"));
    assert!(!out.status.success(), "the check has to fail");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "Stored.");
}

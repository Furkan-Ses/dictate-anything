//! Runs the real `dictate` with its own folders, a stand-in for the running copy and a stand-in
//! `systemctl`, so nothing on this computer is touched.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn dictate(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dictate"));
    command.args(args).env_clear().env("PATH", root);
    for name in [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
    ] {
        command.env(name, root);
    }
    command
}

/// Changes the hotkey while a copy runs. Returns the result and what `systemctl` was asked.
fn change_hotkey(service_active: bool) -> (Output, String) {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("log");
    let systemctl = root.path().join("systemctl");
    let script = format!(
        "#!/bin/sh\necho \"$2\" >> '{}'\ncase \"$2\" in is-active) exit {};; esac\n",
        log.display(),
        if service_active { 0 } else { 3 }
    );
    std::fs::write(&systemctl, script).unwrap();
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let running = UnixListener::bind(root.path().join("dictate-anything.sock")).unwrap();
    std::thread::spawn(move || {
        for stream in running.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            stream.read_line(&mut String::new()).unwrap();
            stream.get_mut().write_all(b"idle\n").unwrap();
        }
    });
    let output = dictate(root.path(), &["hotkey", "f9"]).output().unwrap();
    let saved = std::fs::read_to_string(root.path().join("dictate-anything/config.toml")).unwrap();
    assert!(saved.contains("hotkey = \"f9\""));
    (output, std::fs::read_to_string(log).unwrap())
}

#[test]
fn a_copy_started_by_hand_does_not_become_a_service() {
    let (output, asked) = change_hotkey(false);
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("started by hand"), "{message}");
    assert!(
        !asked.lines().any(|l| l == "enable" || l == "restart"),
        "{asked}"
    );
}

#[test]
fn the_service_restarts_by_itself() {
    let (output, asked) = change_hotkey(true);
    assert!(output.status.success());
    assert!(asked.lines().any(|l| l == "restart"), "{asked}");
}

#[test]
fn a_reader_that_has_gone_is_no_crash() {
    let root = tempfile::tempdir().unwrap();
    let (reader, writer) = UnixStream::pair().unwrap();
    drop(reader);
    let output = dictate(root.path(), &["config", "show"])
        .stdout(Stdio::from(std::os::fd::OwnedFd::from(writer)))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

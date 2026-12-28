use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use super::keys::{Keyboards, codes, key_code};
use crate::config::{APP, COMMAND, Config, Hotkey};
use crate::ipc::{self, Request};
use crate::platform::Check;

fn keyboard_check(name: &'static str, hotkey: Hotkey, choose_cmd: &str) -> Check {
    let mut keyboards = Keyboards::new(codes(hotkey));
    keyboards.refresh();
    // Each part must be on some keyboard.
    let complete = hotkey.parts().all(|part| {
        part.keys().into_iter().filter_map(key_code).any(|code| {
            keyboards
                .iter_mut()
                .any(|k| k.device.supported_keys().is_some_and(|s| s.contains(code)))
        })
    });
    if complete {
        let n = keyboards.iter_mut().count();
        Check::ok(name, format!("{hotkey} on {n} device(s)"))
    } else {
        Check::failed(
            name,
            format!(
                "no readable keyboard has {hotkey}; allow access, or choose another with \
                 `{choose_cmd}`"
            ),
            permission_fix(),
        )
    }
}

const RULES: &str = include_str!("../../../packaging/linux/70-dictate-anything.rules");
const RULES_PATH: &str = "/etc/udev/rules.d/70-dictate-anything.rules";

fn permission_fix() -> String {
    format!(
        "sudo sh -c 'cat > {RULES_PATH} && modprobe uinput && udevadm control --reload && \
         udevadm trigger --subsystem-match=input --subsystem-match=misc && udevadm settle' \
         <<'RULES'\n{RULES}RULES"
    )
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// What must be allowed or installed on this system.
pub fn checks(config: &Config) -> Vec<Check> {
    let mut all = Vec::new();

    let wayland = !env("WAYLAND_DISPLAY").is_empty();
    let session = format!(
        "{} {}",
        if wayland { "Wayland" } else { "X11" },
        env("XDG_CURRENT_DESKTOP")
    );
    all.push(if wayland || !env("DISPLAY").is_empty() {
        Check::ok("session", session.trim())
    } else {
        Check::failed(
            "session",
            "no graphical session",
            format!("run `{COMMAND} doctor` in a terminal on your desktop"),
        )
    });

    all.push(keyboard_check(
        "keyboard",
        config.hotkey,
        &format!("{COMMAND} hotkey <keys>"),
    ));
    if let Some(cleanup) = config.cleanup.hotkey {
        all.push(keyboard_check(
            "cleanup key",
            cleanup,
            &format!("{COMMAND} config set cleanup.hotkey <keys>"),
        ));
    }

    all.push(
        match std::fs::OpenOptions::new().write(true).open("/dev/uinput") {
            Ok(_) => Check::ok("typing", "can create a virtual keyboard"),
            Err(e) => Check::failed("typing", format!("/dev/uinput: {e}"), permission_fix()),
        },
    );

    all.push(match arboard::Clipboard::new() {
        Ok(_) => {
            use wl_clipboard_rs::utils::is_primary_selection_supported;
            let way = if !wayland {
                "X11"
            } else if is_primary_selection_supported().is_ok() {
                "Wayland data-control"
            } else {
                "through XWayland"
            };
            Check::ok("clipboard", way)
        }
        Err(e) => Check::failed(
            "clipboard",
            e.to_string(),
            "try again in a new terminal; if that does not help, enable XWayland",
        ),
    });

    let installed = if systemd() {
        systemctl(&["is-enabled", &unit_name()]).is_ok()
    } else {
        autostart_path().is_some_and(|p| p.exists())
    };
    all.push(if installed {
        Check::ok("start at login", "installed")
    } else {
        Check::failed(
            "start at login",
            "not installed",
            format!("{COMMAND} service install"),
        )
    });
    all
}

/// True when the user asked the system for fewer animations.
pub fn reduced_motion() -> bool {
    let mut cmd = Command::new("gsettings");
    crate::config::clear_key_env(&mut cmd)
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| o.stdout.trim_ascii() == b"false")
}

/// Shows a desktop notification. Best effort.
pub fn notify(title: &str, body: &str) {
    let mut cmd = Command::new("notify-send");
    let child = crate::config::clear_key_env(&mut cmd)
        .args(["--app-name", APP, "--", title, body])
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || child.wait());
    }
}

fn unit_name() -> String {
    format!("{APP}.service")
}

fn unit_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("systemd/user").join(unit_name()))
}

fn autostart_path() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("autostart")
            .join(format!("{APP}.desktop")),
    )
}

fn systemctl(args: &[&str]) -> Result<()> {
    let mut cmd = Command::new("systemctl");
    let out = crate::config::clear_key_env(&mut cmd)
        .arg("--user")
        .args(args)
        .output()
        .context("cannot run systemctl")?;
    if !out.status.success() {
        bail!(
            "systemctl --user {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn systemd() -> bool {
    systemctl(&["show-environment"]).is_ok()
}

fn unit_file(exe: &str) -> String {
    let exe = exe
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!(
        "[Unit]\nDescription=Push-to-talk dictation\nPartOf=graphical-session.target\n\
         After=graphical-session.target\n\n[Service]\nExecStart=\"{exe}\" run\n\
         Restart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=graphical-session.target\n"
    )
}

fn desktop_file(exe: &str) -> String {
    let mut quoted = String::new();
    for c in exe.chars() {
        match c {
            // Escaped once for the quoted argument and once more for the file format.
            '\\' => quoted.push_str("\\\\\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName={APP}\nExec=\"{quoted}\" run\nTerminal=false\n"
    )
}

fn write(path: &Path, text: &str) -> Result<()> {
    crate::config::write_private_bytes(path, text.as_bytes())
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("cannot remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Asks a running instance to stop. There may be none.
fn quit_running() {
    // A thread of its own, because the caller may already be inside an async runtime.
    let _ = std::thread::spawn(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(ipc::send(Request::Quit))
    })
    .join();
}

/// Whether the program is set up to start at login and runs that way, so that `install_service`
/// only restarts it.
pub fn service_active() -> bool {
    if systemd() {
        ["is-enabled", "is-active"]
            .iter()
            .all(|check| systemctl(&[check, &unit_name()]).is_ok())
    } else {
        autostart_path().is_some_and(|p| p.exists())
    }
}

/// Starts the program at login and now. Running it again updates the installation.
pub fn install_service() -> Result<()> {
    let exe = std::env::current_exe().context("cannot find this program")?;
    let exe = exe
        .to_str()
        .filter(|e| !e.contains(['\n', '\r']))
        .context("the program's path has characters a service file cannot hold; move it")?;
    if systemd() {
        let unit = unit_path().context("no config folder")?;
        write(&unit, &unit_file(exe))?;
        // The service gets the display from the user manager; desktops usually set it already.
        // A terminal left over from an earlier login has a dead one, which must not replace it.
        let reachable = arboard::Clipboard::new().is_ok();
        let names: Vec<&str> = [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_CURRENT_DESKTOP",
        ]
        .into_iter()
        .filter(|n| reachable && !env(n).is_empty())
        .collect();
        if !names.is_empty() {
            systemctl(&[&["import-environment"], names.as_slice()].concat())?;
        }
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", &unit_name()])?;
        systemctl(&["restart", &unit_name()])
    } else {
        use std::os::unix::process::CommandExt;
        let entry = autostart_path().context("no config folder")?;
        write(&entry, &desktop_file(exe))?;
        quit_running();
        Command::new(exe)
            .arg("run")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .context("cannot start the program")?;
        Ok(())
    }
}

/// Stops the program and removes what `install_service` created.
pub fn uninstall_service() -> Result<()> {
    let unit = unit_path().context("no config folder")?;
    if systemd() && unit.exists() {
        systemctl(&["disable", "--now", &unit_name()])?;
        remove(&unit)?;
        systemctl(&["daemon-reload"])?;
    } else {
        remove(&unit)?;
    }
    let entry = autostart_path().context("no config folder")?;
    if entry.exists() {
        quit_running();
        remove(&entry)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_paths_are_escaped() {
        let path = r#"/opt/a b/%$"\x"#;
        assert!(unit_file(path).contains(r#"ExecStart="/opt/a b/%%$$\"\\x" run"#));
        assert!(desktop_file(path).contains(r#"Exec="/opt/a b/%%\\$\\"\\\\x" run"#));
    }

    #[test]
    fn service_files_are_written_private() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("systemd/user");
        let unit = dir.join("dictate-anything.service");
        write(&unit, &unit_file("/usr/bin/dictate")).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&unit).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

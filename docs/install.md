# Install

## Installer (recommended)

Linux (x86_64, aarch64) and macOS (Apple silicon, Intel):

```sh
curl -fsSL https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.sh | sh
```

Windows (x86_64), in PowerShell:

```powershell
irm https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.ps1 | iex
```

The installer downloads the latest release, checks its SHA-256 and installs to `~/.local/bin`, or on Windows to `%LOCALAPPDATA%\Programs\dictate-anything` (added to your user PATH). No `sudo`. A first install in a terminal then runs `dictate setup`, which asks for your languages and engine. Run the installer again to update, then `dictate service install` to restart.

Without questions:

```sh
curl -fsSL https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.sh | sh -s -- --engine local --language en
```

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.ps1))) --engine local --language en
```

What the check covers: `SHA256SUMS` comes from the same release as the archive, so it catches a broken or altered download, not a release or a server that was taken over. For that, check the provenance attestation (below). `DICTATE_BASE_URL` must be `https://`, or `http://` on this computer for tests; whoever controls that address controls what gets installed.

| Variable | Meaning |
|---|---|
| `DICTATE_VERSION` | Install a certain version, for example `0.1.0` |
| `DICTATE_INSTALL_DIR` | Install into another folder |
| `DICTATE_BASE_URL` | Download from another releases address (mirrors, testing) |

With `curl ... | sh`, put the variable on the `sh` side: `curl -fsSL <address> | DICTATE_VERSION=0.1.0 sh`.

## By hand

From the [releases page](https://github.com/Furkan-Ses/dictate-anything/releases) download `dictate-anything-<version>-<target>.tar.gz` (or `.zip`) and `SHA256SUMS`, verify, unpack, and put `dictate` somewhere on your PATH.

```sh
sha256sum -c SHA256SUMS --ignore-missing        # macOS: shasum -a 256 -c SHA256SUMS --ignore-missing
```

Releases of the public repository also carry a build provenance attestation:

```sh
gh attestation verify <archive> --repo Furkan-Ses/dictate-anything
```

## Build from source

You need [Rust](https://rustup.rs) (the minimum version is `rust-version` in `Cargo.toml`), a C toolchain and a network connection: the build downloads the prebuilt speech library.

| System | Also needed |
|---|---|
| Debian, Ubuntu | `sudo apt install build-essential pkg-config libasound2-dev` |
| Fedora | `sudo dnf install gcc-c++ pkg-config alsa-lib-devel` |
| macOS | `xcode-select --install` |
| Windows | Visual Studio Build Tools with the C++ workload |

The build script of the speech library downloads it from the [sherpa-onnx releases](https://github.com/k2-fsa/sherpa-onnx/releases) without checking it. The release builds check it first; to do the same, run `sh packaging/fetch-sherpa.sh <target> <folder>` and set `SHERPA_ONNX_ARCHIVE_DIR` to that folder.

```sh
git clone https://github.com/Furkan-Ses/dictate-anything
cd dictate-anything
cargo install --locked --path .
```

On Windows, first set `$env:RUSTFLAGS = "-C target-feature=+crt-static"`.

To build without the offline engine (cloud engines only), add `--no-default-features`.

## Set up and verify

```sh
dictate setup --engine local --language en
dictate doctor
```

`setup` saves the settings, downloads the model if needed, starts the program now and at every login, and runs the checks. For a cloud engine see [engines.md](engines.md).

## Uninstall

1. Stop it and remove it from login: `dictate service uninstall`
2. Delete the program:
   - Linux, macOS: `rm ~/.local/bin/dictate`
   - Windows: delete `%LOCALAPPDATA%\Programs\dictate-anything` and remove it from your user PATH
   - Built from source: `cargo uninstall dictate-anything`
3. Optionally delete settings, keys, models and the last failed recording:

| System | Settings and keys | Models and recordings |
|---|---|---|
| Linux | `~/.config/dictate-anything` | `~/.local/share/dictate-anything` |
| macOS | `~/Library/Application Support/dictate-anything` | same folder |
| Windows | `%APPDATA%\dictate-anything` | `%LOCALAPPDATA%\dictate-anything` |

On Linux, if you added the permission rule that `dictate doctor` printed, remove it: `sudo rm /etc/udev/rules.d/70-dictate-anything.rules`, then log out and in again.

Also remove any permission you granted for it in your system settings, and revoke API keys you no longer use on the provider's site.

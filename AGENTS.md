# Instructions for AI agents

Part 1 is for installing dictate-anything on a user's computer. Part 2 is for changing its code.

## Part 1: install it for a user

Rules:

- Never ask for an API key in the chat, never put one in a command you run, a file you write or an environment variable you set.
- Do not use `sudo` or administrator rights to install. If `dictate doctor` gives a fix that needs them, show the user the command and let them run or approve it.
- Before the user runs the Linux permission command, tell them what it does: every program they run can then read all keystrokes, passwords included, and type as the keyboard.
- Never open, print or copy the file that holds the API keys. If the user pastes a key into the chat anyway, do not use it; tell them to revoke it and make a new one.
- Run the steps in order. If one fails, read the message: it names the cause and usually the fix.

### 1. Find the system

`uname -sm` on Linux and macOS; on Windows you are in PowerShell. Supported: Linux x86_64 and aarch64 (glibc), macOS arm64 and x86_64, Windows x86_64.

### 2. Ask one question

Ask exactly once, then continue without further questions:

> Which languages do you dictate in, and which engine do you want: ElevenLabs (suggested; needs a free account and an API key, your audio goes to ElevenLabs, the free plan is not for commercial use) or offline (no account, audio stays on this computer, downloads a model)?

Turn the languages into two-letter codes (`en`, `de`, `tr`). Other engines, if the user asks: `soniox` (paid, also word by word), `openai` (see [docs/engines.md](docs/engines.md)).

If the user asks which model is best: [docs/engines.md](docs/engines.md) has our measured scores for the offline models and dated prices for the paid services. It has no accuracy scores for the paid ones; open the comparison linked there and tell the user what it shows today.

### 3. Install

Download the installer, read it, then run it.

Linux and macOS:

```sh
f=$(mktemp) && curl -fsSL https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.sh -o "$f" && echo "$f"
sh <the printed path>
```

Windows:

```powershell
irm https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.ps1 -OutFile "$env:TEMP\dictate-install.ps1"
& ([scriptblock]::Create((Get-Content -Raw "$env:TEMP\dictate-install.ps1")))
```

It needs the network and writes outside the project folder, so ask for approval if you run in a sandbox. If your tool blocks it, do not work around the block: give the user the one-line command from the [README](README.md#install) to run in their own terminal, then go on with step 4.

The program goes to `~/.local/bin/dictate` or `%LOCALAPPDATA%\Programs\dictate-anything\dictate.exe`. If `dictate` is not found by name, use that full path. In an interactive terminal the installer then asks two questions; stop there with Ctrl+C, the program is already installed. If the download fails because there is no release, build from source: [docs/install.md](docs/install.md#build-from-source).

### 4. API key (cloud engines only)

Tell the user to do this in their own terminal window, not through you or this chat:

1. Create a key: [docs/engines.md](docs/engines.md#get-an-elevenlabs-key).
2. Run `dictate key set elevenlabs`, paste the key at the prompt, press Enter. The key stays hidden while it is pasted.

Wait until they say it printed `Stored.`

### 5. Set up

Offline:

```sh
dictate setup --engine local --language en
```

ElevenLabs:

```sh
dictate setup --engine elevenlabs --language en
```

Several languages: `--language en,tr`. Another key or combination to hold: `--hotkey ctrl+super`. Without starting at login: `--no-service`. It is safe to run again. The offline setup downloads a model, which can take several minutes.

### 6. What needs the user's own click

- macOS asks for Microphone, Input Monitoring and Accessibility permission (System Settings > Privacy & Security). From macOS 27.3 on, "System & App Protection Override" takes the place of Accessibility. You cannot grant these; `dictate doctor` names the page. After granting, run `dictate service install` to restart.
- Linux may need a permission change before the program can watch the key or type. `dictate doctor` prints the exact command.

### 7. Verify

```sh
dictate doctor --json
```

Output shape (exit code 1 if anything failed):

```json
{ "ok": true, "checks": [ { "name": "engine", "ok": true, "detail": "local: ready" } ] }
```

- `ok` (top level): true only if every check passed.
- `checks[].name`: what was checked. `engine`, `microphone` and `running` are always there; some systems add more.
- `checks[].detail`: what was found.
- `checks[].fix`: only on failures; the command or click that fixes it.

| Failing check | Do this |
|---|---|
| `engine`, cloud | The user runs `dictate key set <engine>` |
| `engine`, local | `dictate models download` |
| `microphone` | Ask the user to connect or allow a microphone; `dictate config set microphone none` selects the system default |
| `running` | Wait a few seconds and run the check again; then `dictate service install` |
| any other | Apply its `fix`; if it needs `sudo` or administrator rights, show it and let the user run or approve it |

The `engine` check does not prove that a cloud key may transcribe. Finish by asking the user to click into a text field, hold Right Ctrl (macOS: Right Option), say a sentence and release. Only then report success.

In that final message also offer, without asking a question, that they can hold a different key or combination: `dictate hotkey` lists suggestions and `dictate hotkey <keys>` changes it. Everything else can be changed later on a page: `dictate settings` (it opens a browser and runs until the page is closed, so do not wait for it).

### Optional features

Offer these only if the user asks for them or names the problem they solve.

- A word is always written wrong: `dictate replace "cloud code" "Claude Code"`; `dictate replace` lists them, `--remove` deletes one.
- An earlier text is needed again: `dictate last`, or `dictate last 3` for the third last (up to 10).
- Text should be tidied by a language model: a second key does that. Set `cleanup.url`, `cleanup.model` and `cleanup.hotkey` with `dictate config set`, then run `dictate service install` and `dictate doctor --json`. If the server is not on this computer, tell the user that the text goes there, and have them run `dictate key set cleanup` in their own terminal. Example: [docs/configuration.md](docs/configuration.md#clean-up-key).

### Uninstall

```sh
dictate service uninstall
dictate models list                 # then: dictate models remove <name>
dictate key remove elevenlabs
```

Then delete the program and, if the user wants nothing left, its folders: [docs/install.md](docs/install.md#uninstall). Ask before deleting.

## Part 2: change the code

Rust, edition 2024, minimum version in `Cargo.toml`. One binary, `dictate`, and a library, `dictate_anything`.

| Path | Holds |
|---|---|
| `src/main.rs` | Command line |
| `src/config.rs` | Settings and API keys |
| `src/session.rs` | The running program: key presses in, typed text out |
| `src/gesture.rs` | Hold, double tap, Esc |
| `src/audio.rs`, `src/words.rs`, `src/ipc.rs` | Microphone and WAV, which words are safe to type, control socket |
| `src/replace.rs`, `src/cleanup.rs` | Streaming replacements and fillers, clean-up client and guard |
| `src/engine/` | One file per engine, `models.rs` for offline models |
| `src/platform/` | One file per system, same functions in each |
| `src/overlay/` | The recording indicator |

Before you finish:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Contracts:

- The functions in `src/platform/*.rs`, the `Window` trait in `src/overlay/mod.rs` and the signatures in `src/engine/mod.rs` and `src/engine/models.rs` are shared. Change them only together with every implementation.
- Engines receive 16 kHz mono `i16`. Text that has been typed is never taken back.
- Errors say the cause and the fix.
- Never log or commit API keys, recordings or dictated text.
- A new command, flag or setting is documented in `docs/` in the same change.
- Release archives are named `dictate-anything-<version>-<target>.tar.gz` or `.zip` with the program at the top level; the installers depend on it.

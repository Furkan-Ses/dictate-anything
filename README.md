# dictate-anything

Push-to-talk voice dictation for Linux, macOS and Windows: hold a key, speak, and the text appears at your cursor.

[![CI](https://github.com/Furkan-Ses/dictate-anything/actions/workflows/ci.yml/badge.svg)](https://github.com/Furkan-Ses/dictate-anything/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Furkan-Ses/dictate-anything)](https://github.com/Furkan-Ses/dictate-anything/releases)
[![Licence: MIT](https://img.shields.io/badge/licence-MIT-blue)](LICENSE)

<picture>
  <img src="docs/indicator.webp" width="480" alt="The recording indicator at the bottom of the screen: it follows your voice while you speak, shows that it is working, then confirms that the text was typed">
</picture>

## Install

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.ps1 | iex
```

Then pick your language. This sets up the offline engine, which needs no account:

```sh
dictate setup --engine local --language en
```

Or ask your AI coding agent. Copy this sentence:

> Install https://github.com/Furkan-Ses/dictate-anything for me by following its AGENTS.md.

The installers verify the download against the release's SHA-256 list and need no administrator rights. Other ways, including building from source: [docs/install.md](docs/install.md).

## Use

| You do | What happens |
|---|---|
| Hold **Right Ctrl** (macOS: **Right Option**) and speak | The text is typed into the app you are in; release to finish |
| Tap the key twice | Hands-free: speak as long as you like, tap once more to finish |
| Press **Esc** while hands-free | The dictation is thrown away |

Shortcuts such as Ctrl+C keep working. If your desktop does not let a program watch the key, bind `dictate toggle` to a shortcut of your own. If you move to another app while the text is being typed, typing stops and the whole text is put on your clipboard (Wayland does not let programs see the focused window, so there this works only between XWayland apps).

On Linux, a held Ctrl, Alt or Super key would turn typed text into shortcuts. With such a key the text therefore appears when you let go; to see it while you speak, go hands-free or [choose another key](#choose-your-key).

It types into the focused window, so you can dictate into a terminal, Claude Code, VS Code, a browser or a chat app.

## Choose your key

Hold any key or combination of up to four keys:

```sh
dictate hotkey              # what you hold now, and suggestions for your system
dictate hotkey ctrl+super   # choose; the running program restarts with it
```

| System | Suggestion | Why |
|---|---|---|
| Linux | `right_ctrl` (default) | One key; text appears when you let go |
| Linux | `pause`, `scroll_lock` or `f9` | Text appears while you speak; the focused app sees the key too |
| Linux | `ctrl+super` | For keyboards without a right Ctrl; text appears when you let go |
| macOS | `right_option` (default) | One key; text appears while you speak |
| macOS | `right_cmd` or `ctrl+cmd` | Text appears when you let go |
| Windows | `right_ctrl` (default) | One key that is rarely used on its own |
| Windows | `ctrl+win` | For keyboards without a right Ctrl |
| Windows | `f9` | No modifier; the focused app sees it too |

All names and rules: [docs/configuration.md](docs/configuration.md#hotkey).

## Choose an engine

| Engine | Where your audio goes | Text while you speak | Needs |
|---|---|---|---|
| `elevenlabs` (suggested) | ElevenLabs | yes | API key, free plan available |
| `soniox` | Soniox | yes | API key, paid |
| `openai` | Any OpenAI-compatible server, Groq by default | no | API key |
| `local` (built-in default) | Stays on your computer | depends on the model | one model download |

**Suggested: ElevenLabs.** Its free monthly allowance is enough for everyday use for most people, and there is a subscription if you need more. Check the current allowance on their [pricing page](https://elevenlabs.io/pricing/api), because it changes. Note that the free plan [does not allow commercial use and asks for attribution](https://help.elevenlabs.io/hc/en-us/articles/13313564601361-Can-I-publish-the-content-I-generate-on-the-platform). If you dictate for work, take a paid plan or use the offline engine.

```sh
dictate key set elevenlabs
dictate setup --engine elevenlabs --language en
```

The program's built-in default is still the offline engine, because it works without any account. Key steps, the other engines and offline models: [docs/engines.md](docs/engines.md).

## Languages

Give the languages you speak as two-letter codes, or leave them out to let the engine detect the language:

```sh
dictate config set languages en,de
dictate service install   # restart to apply
```

Which offline model suits which language: [docs/languages.md](docs/languages.md).

## Supported systems

| System | Release build | Status |
|---|---|---|
| Ubuntu and other glibc Linux, X11 and Wayland | x86_64, aarch64 | Early release |
| macOS | Apple silicon, Intel | Early release |
| Windows | x86_64 | Early release |

"Early release" means the first version: not yet widely tested on real machines. Desktops differ most on Linux, especially under Wayland. `dictate doctor` tells you what is missing on yours, and [bug reports](https://github.com/Furkan-Ses/dictate-anything/issues/new/choose) are welcome.

## Privacy

- **Offline engine:** audio and text stay on your computer. The network is used to download the model.
- **Cloud engines:** audio of each dictation, your language setting and, where the engine supports it, your vocabulary are sent to the provider you chose, under their terms.
- **Fallback:** if you set one, a failed dictation is sent to that engine too.
- A quick press that turns out not to be a dictation is not sent anywhere.
- If a dictation fails, its recording is kept on your computer so you can retry with `dictate transcribe --last`. The next failure replaces it.
- API keys are stored in a file in your settings folder (readable only by you on Linux and macOS) and are not printed by any command.
- **Linux:** text is typed by pasting it, and what was on your clipboard is put back afterwards. Clipboard history tools are asked not to keep it; most follow that, but not all may.
- There is no telemetry and no account with this project.
- **Linux:** the permission rule that `dictate doctor` asks you to add lets every program you run, not only this one, read all keystrokes (passwords included) and type as if it were your keyboard. [How to remove it](docs/install.md#uninstall).

## Settings and help

```sh
dictate doctor        # what is wrong and how to fix it
dictate config show   # all settings
dictate demo          # see the indicator, no microphone needed
```

[Settings](docs/configuration.md) · [Troubleshooting](docs/troubleshooting.md) · [How it works](docs/how-it-works.md) · [Uninstall](docs/install.md#uninstall)

## How it compares

Checked on 2026-12-27 from each project's own pages. Features change, so check them yourself.

| Tool | Licence | Systems | Speech recognition |
|---|---|---|---|
| dictate-anything | MIT | Linux, macOS, Windows | Offline or ElevenLabs, Soniox, OpenAI-compatible |
| [Handy](https://github.com/cjpais/Handy) | MIT | Linux, macOS, Windows | Offline |
| [voxtype](https://github.com/peteonrails/voxtype) | MIT | Linux, macOS | Offline, or cloud (Deepgram, Soniox) |
| [nerd-dictation](https://github.com/ideasman42/nerd-dictation) | GPL-3.0 | Linux | Offline (VOSK) |
| [Wispr Flow](https://wisprflow.ai/post/flow-on-linux) | Commercial | Has an official Linux app | See their site |

Handy is a good choice if you want a desktop app with a window. dictate-anything is a command you set up once, by hand or through an agent.

## FAQ

**How do I get voice typing on Ubuntu with Wayland?**
Run the install command above, then `dictate setup`, then `dictate doctor`. It lists anything your desktop still needs.

**Is there an open-source Wispr Flow alternative for Linux?**
Wispr Flow now has its own Linux app. If you want open source, or speech recognition that runs offline, this project and the ones in the table are options.

**Can I do speech to text offline?**
Yes: `dictate setup --engine local --language en`. After the model download no network is needed.

**Can I dictate into a terminal, Claude Code or VS Code?**
Yes, the text is typed into whatever has the focus.

**Can I use my own server?**
Yes, any server with an OpenAI-compatible `/audio/transcriptions` endpoint. See [docs/engines.md](docs/engines.md#openai-compatible-servers-including-groq).

## Contributing and security

[CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md) · [MIT licence](LICENSE)

The offline models have their own licences; `dictate models download` shows the licence before it downloads.

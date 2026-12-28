# dictate-anything

<img src="docs/indicator.webp" width="640" alt="The recording indicator: a ribbon of thin lines that moves with your voice while you speak, then pulls taut into a blue line while the last words arrive">

Free, open-source voice dictation for Linux, macOS and Windows. Hold a key, talk, and the words appear at your cursor in any app, while you speak. Speech to text runs offline on your computer or in the cloud with your own key. Your AI coding agent can set it up for you.

[![CI](https://github.com/Furkan-Ses/dictate-anything/actions/workflows/ci.yml/badge.svg)](https://github.com/Furkan-Ses/dictate-anything/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Furkan-Ses/dictate-anything)](https://github.com/Furkan-Ses/dictate-anything/releases)
[![Licence: MIT](https://img.shields.io/badge/licence-MIT-blue)](LICENSE)

## Install

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.ps1 | iex
```

It asks two questions: which languages you speak, and whether speech is recognised on your computer (free, no account) or by ElevenLabs or Soniox with your own API key (word by word). Then it starts, and starts again at every login.

Or ask your AI coding agent. Copy this sentence:

> Install https://github.com/Furkan-Ses/dictate-anything for me by following its AGENTS.md.

The installers verify the download against the release's SHA-256 list and need no administrator rights. Other ways, including building from source: [docs/install.md](docs/install.md).

## Use

| You do | What happens |
|---|---|
| Hold **Right Ctrl** (macOS: **Right Option**) and speak | The text is typed into the app you are in; release to finish |
| Tap the key twice | Hands-free: speak as long as you like, tap once more to finish |
| Press **Esc** while hands-free | The dictation is thrown away |

Shortcuts such as Ctrl+C keep working. If your desktop does not let a program watch the key, bind `dictate toggle` to a shortcut of your own. Text goes to the app you started in: if you move to another one before it is all typed, typing stops and the whole text is put on your clipboard (Wayland does not let programs see the focused window, so there this works only between XWayland apps).

On Linux, a held Ctrl, Alt or Super key would turn typed text into shortcuts. With such a key the text therefore appears when you let go; to see it while you speak, go hands-free or [choose another key](#choose-your-key).

It types into the focused window, so you can dictate into a terminal, Claude Code, VS Code, a browser or a chat app.

**Words it keeps getting wrong.** `dictate replace "cloud code" "Claude Code"` types the right one from then on, also while you speak. Sounds like "um" are left out for the languages you set.

**Text back.** `dictate last` puts your last dictation on the clipboard, `dictate last 3` the third last. The last ten are kept in memory only, never on disk.

**A second key that cleans up** (optional). Text spoken with it is not typed live. A language model of your choice first fixes punctuation, repeated words and corrections such as "Tuesday, no, Wednesday". If the model is slow, fails or answers instead of cleaning, your own words are typed. [How to set it up](docs/configuration.md#clean-up-key).

## Settings

```sh
dictate settings
```

opens a settings page in your browser: engine, API key, languages, key to hold, microphone, your own words, and a check of what is missing. The page comes from the program itself, only this computer can reach it, and it ends when you close it. Everything on it can also be done with commands.

![The settings page](docs/settings.webp)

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
| Windows | `right_ctrl` (default) | One key; text appears when you let go |
| Windows | `ctrl+win` | For keyboards without a right Ctrl; text appears when you let go |
| Windows | `f9` | Text appears while you speak; the focused app does not see the key |

All names and rules: [docs/configuration.md](docs/configuration.md#hotkey).

## Choose an engine

| Engine | Where your audio goes | Text while you speak | Needs |
|---|---|---|---|
| `elevenlabs` (suggested) | ElevenLabs | yes, word by word | API key, free plan available |
| `soniox` | Soniox | yes, word by word | API key, paid |
| `local` (built-in default) | Stays on your computer | at each pause | one model download |
| `openai` | Any OpenAI-compatible server, Groq by default | no, at the end | API key |

**Suggested: live streaming with ElevenLabs.** Words appear as you say them, nothing heavy runs on your computer, and one model covers 90+ languages. ElevenLabs calls it their most accurate live model; we have not measured it ourselves. The free plan includes 2.5 hours of live transcription a month (checked on 2026-12-27, about 5 minutes a day), and there are paid plans if you need more. Check the [pricing page](https://elevenlabs.io/pricing/api), because this changes. Note that the free plan [does not allow commercial use and asks for attribution](https://help.elevenlabs.io/hc/en-us/articles/13313564601361-Can-I-publish-the-content-I-generate-on-the-platform). If you dictate for work, take a paid plan or use the offline engine.

```sh
dictate key set elevenlabs
dictate setup --engine elevenlabs --language en
```

**Soniox** also types word by word and is paid: about $0.12 an hour. What the paid services cost: [docs/engines.md](docs/engines.md#paid-services-compared). To check their current accuracy scores, go to [Artificial Analysis](https://artificialanalysis.ai/speech-to-text).

The program's built-in default is still the offline engine, because it works without any account. Key steps, the other engines and offline models: [docs/engines.md](docs/engines.md).

**Prefer open models?** They are free, private and work without a network. The text comes at each pause instead of word by word, and speed depends on your computer.

We measured the open models ourselves on 2026-12-27, on 60 recordings per language. The program picks this model for your languages by itself:

| You speak | Model | Mistakes in 100 words |
|---|---|---|
| English | `parakeet-v3` | 4.9 |
| German, Spanish, French | `parakeet-v3` | 5.4, 3.5, 5.7 |
| Italian, Portuguese | `parakeet-v3` | 2.6, 4.7 |
| Russian, Ukrainian, Polish | `parakeet-v3` | 7.0, 7.1, 9.5 |
| Turkish | `whisper-turbo` | 5.5 |
| Japanese, Korean | `whisper-turbo` | 5.4, 4.3 (characters) |
| Chinese | `sense-voice` | 7.7 (characters) |

Parakeet and SenseVoice are fast on an ordinary processor. Whisper turbo is about seven times slower than Parakeet. All scores, the method and its limits: [benchmarks](benchmarks/README.md).

### Test it yourself

Try any engine or model on a recording of your own:

```sh
dictate transcribe me.wav --engine local --model whisper-turbo
dictate transcribe me.wav --engine elevenlabs
```

To get error rates, put a few recordings and what you really said in a folder and compare as many engines as you like. How to do that, and how to repeat our measurements: [benchmarks/README.md](benchmarks/README.md).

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
| Windows | x86_64 | Early release, **testers wanted** |

"Early release" means the first version: not yet widely tested on real machines. Desktops differ most on Linux, especially under Wayland. `dictate doctor` tells you what is missing on yours.

**Help wanted on Windows.** So far we have run the Windows version only on a virtual machine in the cloud (Windows Server 2025). There, installing, the push-to-talk key, typing and the indicator worked. Nobody has tried it yet on a Windows 10 or 11 computer with a real keyboard and microphone, so it may behave differently on yours. If you try it, please [tell us how it went](https://github.com/Furkan-Ses/dictate-anything/issues/new?template=tested.yml), even if everything worked.

## Privacy

- **Offline engine:** audio and text stay on your computer. The network is used to download the model.
- **Cloud engines:** audio of each dictation, your language setting and, where the engine supports it, your vocabulary are sent to the provider you chose, under their terms.
- **Fallback:** if you set one, a failed dictation is sent to that engine too.
- **Clean-up key:** if you set one up, the text you dictate with that key and your vocabulary also go to the server you chose. It can run on your own computer.
- A quick press that turns out not to be a dictation is not sent anywhere. ElevenLabs and Soniox receive the sound while you speak, so what you said before pressing Esc has already been sent.
- If a dictation fails, its recording is kept on your computer so you can retry with `dictate transcribe --last`. The next failure replaces it.
- API keys are stored in a file in your settings folder (readable only by you on Linux and macOS) and are not printed by any command.
- **Linux:** text is typed by pasting it, and what was on your clipboard is put back afterwards. Clipboard history tools are asked not to keep it; most follow that, but not all may.
- In hands-free mode the microphone hears everyone nearby. Tell them, and get their consent where the law asks for it; some US states, such as Maryland, need everyone's.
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
Run the install command above. At the end it lists anything your desktop still needs; `dictate doctor` shows the list again.

**Is there an open-source Wispr Flow alternative for Linux?**
Wispr Flow now has its own Linux app. If you want open source, or speech recognition that runs offline, this project and the ones in the table are options.

**Can I do speech to text offline?**
Yes: `dictate setup --engine local --language en`. After the model download no network is needed.

**Can I dictate into a terminal, Claude Code or VS Code?**
Yes, the text is typed into whatever has the focus.

**Can I use my own server?**
Yes, any server with an OpenAI-compatible `/audio/transcriptions` endpoint. See [docs/engines.md](docs/engines.md#openai-compatible-servers-including-groq).

## Contributing and security

Bug reports and pull requests are welcome; you do not have to ask first for a small fix. [CONTRIBUTING.md](CONTRIBUTING.md) shows the steps. Tried it on your system? [Tell us how it went](https://github.com/Furkan-Ses/dictate-anything/issues/new/choose), that helps as much as code.

[SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md) · [MIT licence](LICENSE)

The offline models have their own licences; `dictate models download` shows the licence before it downloads. [Who made them](docs/engines.md#offline-models).

dictate-anything is an independent project. It is not affiliated with or endorsed by ElevenLabs, Soniox, OpenAI, Groq, NVIDIA, Wispr or the other companies and projects named here. Their names are trademarks of their owners.

# Configuration

The easiest way to change settings is `dictate settings`, a page in your browser. It saves, checks a new API key and restarts the program for you if it starts at login.

Settings live in `config.toml`; `dictate config path` prints where. Change them with `dictate config set <name> <value>`, then restart with `dictate service install`. `dictate config show` prints the current values. A missing file means all defaults; an unknown name in the file is reported as an error. If `config.toml` is a link, for example into a dotfiles folder, the file it points to is changed and the link stays; that file becomes readable by you only.

`dictate hotkey`, `dictate replace` and the settings page restart the program themselves if it starts at login. A copy you started by hand with `dictate run` keeps the old settings until you stop it and start it again; you are told so.

## Settings

| Name | Default | Meaning |
|---|---|---|
| `engine` | `local` | `elevenlabs`, `soniox`, `openai` or `local` |
| `fallback` | unset | Engine used when `engine` fails before any text was typed |
| `languages` | empty | Two-letter codes, comma separated. Empty means detect |
| `vocabulary` | empty | Names and terms to spell your way, comma separated |
| `hotkey` | `right_ctrl`, macOS `right_option` | Key or combination to hold, see [Hotkey](#hotkey) |
| `live` | `true` | Type while you speak; `false` types everything at the end |
| `remove_fillers` | `true` | Leave out sounds like "um", for the languages in `languages` (English, German, French, Turkish) |
| `microphone` | unset | Microphone name as shown by `dictate doctor`; unset is the system default |
| `replacements` | empty | Heard text to wanted text table; manage with `dictate replace` |
| `cleanup.hotkey` | unset | Second key that cleans up the text before typing, see [Clean-up key](#clean-up-key) |
| `cleanup.url` | unset | OpenAI-compatible chat server up to `/v1` (`https://`, or `http://` on `localhost`) |
| `cleanup.model` | unset | Model name on the clean-up server |
| `overlay.enabled` | `true` | Show the recording indicator |
| `overlay.scale` | `1.0` | Indicator size on top of the screen's scaling |
| `overlay.reduced_motion` | unset | Calmer animation; unset follows the system |
| `elevenlabs.model` | `scribe_v3_live` | ElevenLabs model |
| `soniox.model` | `stt-rt-v6` | Soniox model |
| `openai.url` | `https://api.groq.com/openai/v1` | Server address up to and including `/v1`. It must use `https://`; plain `http://` works only for a server on this computer (`localhost`) |
| `openai.model` | `whisper-large-v3-turbo` | Model name on that server |
| `local.model` | `auto` | A name from `dictate models list`, or `auto` to choose by `languages` |
| `local.threads` | `0` | Processor threads; `0` chooses by core count |

`none` or an empty value clears `fallback`, `microphone`, `overlay.reduced_motion`, `cleanup.hotkey`, `cleanup.url` and `cleanup.model`.

## Hotkey

One to four keys joined by `+`, in any order: `right_ctrl`, `f9`, `ctrl+super`, `ctrl+alt+space`, `cmd+shift+d`. `dictate hotkey <keys>` checks it, saves it and restarts the running program; `dictate hotkey` alone shows the current one and suggestions.

| Keys | Names |
|---|---|
| A modifier on either side | `ctrl` (`control`), `alt` (`option`), `shift`, `super` (`cmd`, `command`, `win`, `meta`) |
| A modifier on one side | the same with `left_` or `right_` in front, for example `right_option`; `altgr` is `right_alt` |
| Letters and digits | `a` to `z`, `0` to `9` (not the number pad) |
| Function keys | `f1` to `f24` |
| Others | `space`, `tab`, `enter`, `backspace`, `delete`, `insert`, `home`, `end`, `page_up`, `page_down`, `up`, `down`, `left`, `right`, `caps_lock`, `scroll_lock`, `pause`, `menu` |

- Recording starts when all of them are down and no other Ctrl, Alt, Shift or Super key is held, and ends when you let go of any.
- Letters, digits, `space` and the text editing keys need `ctrl`, `alt` or `super` with them, so that normal typing keeps working.
- Esc cancels, so it cannot be part of a hotkey.
- macOS cannot use `caps_lock`, `scroll_lock`, `pause` or `f21` to `f24`. A combination with a key that is no modifier is not passed on to the focused app.
- On Windows, too, the key that completes a combination is not passed on, unless it is a modifier. Releasing a hotkey with `win` or `alt` in it opens no menu.
- Linux passes every key on to the focused app and the desktop as well, so avoid combinations they already use.
- A letter or digit means the key at its place on a US keyboard, whatever your layout prints on it.

## Clean-up key

A second key. What you say with it goes to a language model before it is typed. The model runs on any server with an OpenAI-compatible `/chat/completions` address: in the cloud, or on your own computer (Ollama, LM Studio, llama.cpp).

In the cloud, for example with [Groq](https://console.groq.com/keys):

```sh
dictate config set cleanup.url https://api.groq.com/openai/v1
dictate config set cleanup.model openai/gpt-oss-20b
dictate config set cleanup.hotkey f9
dictate key set cleanup
dictate service install
```

On your own computer, for example with [Ollama](https://ollama.com), if it has a graphics card that holds the model:

```sh
ollama pull gemma3:12b
dictate config set cleanup.url http://localhost:11434/v1
dictate config set cleanup.model gemma3:12b
dictate config set cleanup.hotkey f9
dictate service install
```

**Do not use a very small model.** We gave three open models 20 difficult sentences in six languages. Half of them had a correction, such as "Tuesday, no, Wednesday". The models ran on our own machine with llama.cpp in December 2026, not at a cloud provider:

| Model | Right | Your own words typed | Wrong or correction not applied |
|---|---|---|---|
| Gemma 3 12B | 17 | 2 | 1 |
| gpt-oss 20B | 16 | 1 | 3 |
| Gemma 3 4B | 9 | 2 | 9 |

When the two larger ones were wrong, they kept both versions ("Tuesday, Wednesday"). Gemma 3 4B sometimes kept only the wrong day or time.

- The clean-up key must not be the same as `hotkey`, contain it or be part of it.
- The model has 8 seconds. After that, on any error, and when its answer leaves out too much or has words you did not say, your own words are typed and a notification says why.
- No check catches everything. Read the text before you send something important.
- Your `vocabulary` is sent along as preferred spellings. Replacements also apply to the cleaned text.

## Commands

| Command | Does |
|---|---|
| `dictate setup [--engine E] [--language L] [--hotkey K] [--no-service]` | Choose an engine, download what it needs, start at login. The first time, without `--engine` and `--language`, it asks |
| `dictate settings [--no-browser]` | Open the settings page, or only print its address |
| `dictate doctor [--json]` | Check everything and say how to fix it |
| `dictate hotkey [keys]` | Show the hotkey with suggestions, or choose another |
| `dictate run` | Run in the foreground |
| `dictate toggle` | Start or finish a hands-free dictation |
| `dictate start`, `dictate stop`, `dictate cancel` | Start, finish, discard |
| `dictate status` | Idle or recording |
| `dictate last [n]` | Copy the newest (or `n`-th newest, up to 10) dictation to the clipboard |
| `dictate replace [from] [to] [--remove]` | List, add or remove text replacements |
| `dictate transcribe <file> [--engine E] [--model M]` | Turn a 16-bit WAV file into text |
| `dictate transcribe --last [--engine E] [--model M]` | Retry the last dictation that failed |
| `dictate key set E`, `dictate key remove E` | Store or delete an API key (`elevenlabs`, `soniox`, `openai`, `cleanup`) |
| `dictate config show`, `dictate config set N V`, `dictate config path` | Settings |
| `dictate models list [--json]` | Offline models |
| `dictate models download [name]`, `dictate models remove <name>` | Manage them |
| `dictate service install`, `dictate service uninstall` | Start at login, or stop doing so |
| `dictate demo` | Show the indicator states |
| `dictate --help`, `dictate --version` | Help and version |

## Folders

| Variable | Overrides |
|---|---|
| `DICTATE_ANYTHING_CONFIG_DIR` | Folder of `config.toml` and `credentials.toml` |
| `DICTATE_ANYTHING_DATA_DIR` | Folder of models and the last failed recording |

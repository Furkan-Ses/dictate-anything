# Configuration

Settings live in `config.toml`; `dictate config path` prints where. Change them with `dictate config set <name> <value>`, then restart with `dictate service install`. `dictate config show` prints the current values. A missing file means all defaults; an unknown name in the file is reported as an error.

## Settings

| Name | Default | Meaning |
|---|---|---|
| `engine` | `local` | `elevenlabs`, `soniox`, `openai` or `local` |
| `fallback` | unset | Engine used when `engine` fails before any text was typed |
| `languages` | empty | Two-letter codes, comma separated. Empty means detect |
| `vocabulary` | empty | Names and terms to spell your way, comma separated |
| `hotkey` | `right_ctrl`, macOS `right_alt` | Key to hold |
| `live` | `true` | Type while you speak; `false` types everything at the end |
| `remove_fillers` | `true` | Leave out filler words where the engine can |
| `microphone` | unset | Microphone name as shown by `dictate doctor`; unset is the system default |
| `overlay.enabled` | `true` | Show the recording indicator |
| `overlay.scale` | `1.0` | Indicator size on top of the screen's scaling |
| `overlay.reduced_motion` | unset | Calmer animation; unset follows the system |
| `elevenlabs.model` | `scribe_v2_realtime` | ElevenLabs model |
| `soniox.model` | `stt-rt-v6` | Soniox model |
| `openai.url` | `https://api.groq.com/openai/v1` | Server address up to and including `/v1`. It must use `https://`; plain `http://` works only for a server on this computer (`localhost`) |
| `openai.model` | `whisper-large-v3-turbo` | Model name on that server |
| `local.model` | `auto` | A name from `dictate models list`, or `auto` to choose by `languages` |
| `local.threads` | `0` | Processor threads; `0` chooses by core count |

`none` or an empty value clears `fallback`, `microphone` and `overlay.reduced_motion`.

## Keys you can hold

`left_ctrl`, `right_ctrl`, `left_alt`, `right_alt`, `left_super`, `right_super`, `caps_lock`, `scroll_lock`, `pause`, `menu`, `f1` to `f24`. Also accepted: `left_option`, `right_option`, `left_cmd`, `right_cmd`, `right_win`.

## Commands

| Command | Does |
|---|---|
| `dictate setup [--engine E] [--language L] [--hotkey K] [--no-service]` | Choose an engine, download what it needs, start at login |
| `dictate doctor [--json]` | Check everything and say how to fix it |
| `dictate run` | Run in the foreground |
| `dictate toggle` | Start or finish a hands-free dictation |
| `dictate start`, `dictate stop`, `dictate cancel` | Start, finish, discard |
| `dictate status` | Idle or recording |
| `dictate transcribe <file> [--engine E]` | Turn a 16-bit WAV file into text |
| `dictate transcribe --last [--engine E]` | Retry the last dictation that failed |
| `dictate key set E`, `dictate key remove E` | Store or delete an API key |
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

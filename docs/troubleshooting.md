# Troubleshooting

Start here. It names the cause and the fix:

```sh
dictate doctor
```

## Nothing happens when I hold the key

- `dictate status` should answer `idle`. If not, run `dictate service install`.
- Linux: watching a key needs permission on many desktops, especially Wayland. Follow the fix `doctor` prints.
- macOS: allow it under System Settings > Privacy & Security (Accessibility and Input Monitoring), then `dictate service install`. On macOS 27.3 and later: [see below](#macos-273-and-later-no-text-is-typed).
- Your keyboard may not have the key: `dictate hotkey` suggests others, `dictate hotkey f9` chooses one.
- Or bind `dictate toggle` to a shortcut in your desktop settings.

## The indicator appears but no text is typed

- Check the notification: it says what failed.
- If you moved to another app while it was typing, the text is on your clipboard.
- Retry the recording: `dictate transcribe --last`.

## macOS 27.3 and later: no text is typed

Apple moved this permission out of Accessibility. Under System Settings > Privacy & Security > System & App Protection Override:

1. Add `~/Applications/Dictate Anything.app` with the + button. If it is listed already, remove it first.
2. Choose Bypass System Protections. With only some apps chosen, macOS drops the typed text.
3. Run `dictate service install`.

This lets the program control your Mac, and macOS says so. It uses it to notice your key, to see which app is in front and to type.

## Linux: the text appears only when I let go of the key

A held Ctrl, Alt or Super key would turn the text into shortcuts, so it waits. Go hands-free (tap the key twice), or hold a key that is no modifier: `dictate hotkey pause`.

## Linux: it does not start after I log in again

Small window managers such as Sway or i3 often never tell systemd that a graphical session has started. Add this to their startup file:

```sh
systemctl --user import-environment DISPLAY WAYLAND_DISPLAY
systemctl --user start dictate-anything
```

## Linux: a black box around the indicator

X11 needs a compositor such as picom for transparency. Or switch the indicator off: `dictate config set overlay.enabled false`.

## The engine fails

- Cloud: store the key again with `dictate key set <engine>`, and check the account's remaining credit on the provider's site.
- Local: `dictate models download`.
- Set a fallback: `dictate config set fallback local`.

## The clean-up key typed the raw text

Nothing is lost when clean-up fails: the program types the raw text (after replacements) and shows a one-line notification with the reason. Common causes:

- The server could not be reached or did not finish within 8 seconds.
- The API key was missing or refused: run `dictate key set cleanup`.
- The model returned empty text, translated the text, answered a question, or added extra text; such answers are refused, as are those that leave out more than half. If this happens often, use a larger model.
- Run `dictate doctor` to check `cleanup.hotkey`, `cleanup.url`, `cleanup.model` and the key.

## Wrong language or spelling

See [languages.md](languages.md).

## The wrong microphone is used

`dictate doctor` lists them. `dictate config set microphone "<name>"`, then `dictate service install`.

## The microphone stopped, or cannot be opened

The dictation ends and a notification says why. What you said before that is still typed; if you are holding the key, let go of it first. Connect the microphone again, or choose another one as above, and dictate the rest.

## `dictate` is not found

Linux and macOS: add `export PATH="$HOME/.local/bin:$PATH"` to your shell profile. Windows: open a new terminal.

## The program does not start after installing

A message about `GLIBC` means your Linux is older than the release was built on: [build from source](install.md#build-from-source).

## Windows blocks or removes the program

The releases are not signed with a paid certificate, so Windows does not know the publisher.

- "Windows protected your PC" (SmartScreen, after a download in the browser): More info > Run anyway, or use the [installer](install.md).
- Smart App Control blocks unknown programs without a signature, so it may block `dictate.exe`. There is no fix on our side yet. Do not switch it off only for this program.
- Defender removes the file: compare its SHA-256 with `SHA256SUMS` on the release page, then [report it to Microsoft](https://www.microsoft.com/en-us/wdsi/filesubmission) as a false alarm.

## See what it is doing

Stop the background copy and run it in a terminal:

```sh
dictate service uninstall
RUST_LOG=debug dictate run
```

In PowerShell: `$env:RUST_LOG = "debug"; dictate run`. When done, `dictate service install`. Look through the output before you share it.

Still stuck? [Open an issue](https://github.com/Furkan-Ses/dictate-anything/issues/new/choose) with the output of `dictate doctor --json`.

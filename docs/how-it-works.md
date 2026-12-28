# How it works

1. A background program (`dictate run`) watches your hotkey, and an optional second key for clean-up (`src/platform/`).
2. When the key goes down the microphone starts, but nothing is shown or sent yet. `src/gesture.rs` decides whether it is a hold (at least 180 ms), a double tap (within 350 ms), or part of a shortcut to ignore.
3. Once it is a dictation, audio goes as 16 kHz mono to the engine (`src/engine/`) and the indicator appears (`src/overlay/`).
4. Engines report confirmed and tentative text. `src/words.rs` picks the words that are safe to type; `src/replace.rs` applies `[replacements]` and removes filler words before typing. Typed words are never taken back.
5. On release the engine returns the full text and whatever is still missing is typed. If the engine failed and a fallback is set, it gets the whole recording.
6. If the optional clean-up key (`[cleanup]`) is used, nothing is typed live; the finished text goes through `src/cleanup.rs` to the configured chat server, is checked by the guard, and is typed once (or falls back to the raw text on failure).
7. The running program keeps the last 10 finished texts in memory only, so `dictate last` can copy them to the clipboard.
8. `dictate toggle`, `start`, `stop`, `cancel`, `status` and `last` talk to the running program over a local socket (`src/ipc.rs`).

`dictate settings` (`src/settings.rs`) is a small web server that lives only as long as its page is open. It listens on `127.0.0.1` with a random port, answers only requests that name exactly that address, and needs a secret for every call. The address it opens contains a ticket that works once; the page exchanges it for the secret. Stored API keys are never sent to the page.

A forgotten hands-free recording ends by itself after 30 minutes.

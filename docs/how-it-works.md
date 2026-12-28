# How it works

1. A background program (`dictate run`) watches one key (`src/platform/`).
2. When the key goes down the microphone starts, but nothing is shown or sent yet. `src/gesture.rs` decides whether it is a hold (at least 180 ms), a double tap (within 350 ms), or part of a shortcut to ignore.
3. Once it is a dictation, audio goes as 16 kHz mono to the engine (`src/engine/`) and the indicator appears (`src/overlay/`).
4. Engines report confirmed and tentative text. `src/words.rs` picks the words that are safe to type; typed words are never taken back.
5. On release the engine returns the full text and whatever is still missing is typed. If the engine failed and a fallback is set, it gets the whole recording.
6. `dictate toggle`, `start`, `stop`, `cancel` and `status` talk to the running program over a local socket (`src/ipc.rs`).

A forgotten hands-free recording ends by itself after 30 minutes.

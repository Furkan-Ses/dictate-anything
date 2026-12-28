# Offline speech model benchmark

Which offline model should a dictation tool use for which language? Five open models,
13 languages, 60 recordings per language. A `-` means that the pair was not measured.

## Which model to pick

A model is "tied" when its difference from the best one is not statistically significant.
Among tied models we pick the fastest.

| Language | Pick | Why |
|---|---|---|
| English, German, Spanish, French, Italian, Portuguese, Polish, Russian, Ukrainian | Parakeet v3 | tied with Whisper turbo everywhere, about seven times faster |
| Turkish | Whisper turbo | clearly best; Parakeet does not support Turkish |
| Japanese, Korean | Whisper turbo | clearly better than SenseVoice, but about twelve times slower |
| Chinese | SenseVoice | clearly best, and the fastest model here |
| Anything else | Whisper turbo | not measured; it supports the most languages |

`dictate` follows this table when the model is set to `auto`. Cloud engines were not measured,
so this page cannot say which languages they would serve better.

## Results

Error rate in percent, lower is better: word error rate, or character error rate for
Chinese, Japanese and Korean. In brackets the 95% interval. Bold: best or tied with
best. `n` is the number of utterances, `minutes` their total length.

| Lang | n | minutes | Parakeet v3 | Whisper turbo | Whisper small | SenseVoice | Nemotron 3.5 |
|---|---|---|---|---|---|---|---|
| en | 60 | 9.5 | **4.9 (3.6-6.3)** | **4.9 (3.6-6.3)** | 6.3 (4.8-7.9) | 6.8 (5.2-8.6) | 9.7 (7.7-12.0) |
| tr | 60 | 12.3 | - | **5.5 (3.8-7.4)** | 15.3 (12.7-18.1) | - | 13.1 (10.2-16.2) |
| de | 60 | 13.4 | **5.4 (3.9-7.1)** | **4.8 (3.3-6.5)** | 9.2 (7.4-11.1) | - | 12.5 (9.8-15.5) |
| es | 60 | 11.6 | **3.5 (2.2-5.0)** | **3.3 (1.9-5.1)** | 5.2 (3.9-6.6) | - | 6.1 (4.2-8.0) |
| fr | 60 | 10.8 | **5.7 (4.2-7.4)** | **7.2 (5.3-9.5)** | 14.7 (12.1-17.7) | - | 12.9 (10.4-16.0) |
| it | 60 | 14.9 | **2.6 (1.7-3.5)** | **3.3 (2.0-4.8)** | - | - | 6.0 (4.3-7.7) |
| pt | 60 | 12.9 | **4.7 (3.3-6.3)** | **5.5 (3.4-8.7)** | - | - | 9.8 (7.5-12.3) |
| pl | 60 | 9.2 | **9.5 (7.1-12.2)** | **17.1 (7.7-33.3)** | - | - | 20.0 (16.4-23.5) |
| ru | 60 | 11.6 | **7.0 (5.0-9.0)** | **6.5 (4.7-8.4)** | - | - | 13.4 (10.6-16.3) |
| uk | 60 | 10.6 | **7.1 (5.3-9.3)** | **7.2 (5.4-9.1)** | - | - | 16.5 (13.5-19.5) |
| zh | 60 | 10.6 | - | 9.4 (5.8-13.2) | 13.8 (10.2-17.4) | **7.7 (4.2-11.6)** | 22.8 (18.1-27.7) |
| ja | 60 | 13.1 | - | **5.4 (4.0-7.2)** | - | 8.3 (6.1-10.9) | - |
| ko | 60 | 12.4 | - | **4.3 (2.6-6.2)** | - | 9.4 (7.1-12.1) | - |

Speed and memory on 4 threads of an AMD EPYC 9B14 (cloud VM, otherwise idle during this
step), over 6 English clips after one warm-up. "x real time" is seconds of audio per
second of computing; peak memory is for the whole Python process.

| Model | Download (MB) | x real time | Peak memory (MB) |
|---|---|---|---|
| Parakeet TDT 0.6b v3 int8 | 488 | 26.3 | 1012 |
| Whisper large-v3-turbo int8 | 564 | 3.6 | 1899 |
| Whisper small int8 | 639 | 5.0 | 1256 |
| SenseVoice small int8 (2024-07-17) | 163 | 43.3 | 415 |
| Nemotron 3.5 streaming 0.6b int8, 560 ms chunks | 475 | 4.2 | 1061 |

Not measured at all: Whisper base, Canary 180m flash, Qwen3-ASR 0.6B. The script
supports all three.

## Method

- **Data:** the test split of [FLEURS](https://huggingface.co/datasets/google/fleurs)
  (CC-BY-4.0) at a pinned revision. Per language, the first 60 clips of at most 30 s,
  in the order they appear in the audio archive. Every model gets the same clips.
- **Engine:** sherpa-onnx 2.0.4 on CPU, int8 models from its `asr-models` release.
  Archive checksums are in `results.json`. The language is always given to the model
  (Parakeet detects it itself). SenseVoice runs with inverse text normalisation on.
- **Normalisation,** the same for reference and output: Unicode NFKC; lower case
  (Turkish: `I` becomes `ı`, `İ` becomes `i`); apostrophes removed; other punctuation
  replaced by spaces; for Chinese, Traditional characters mapped to Simplified with
  the Unicode Unihan table (Whisper often writes Traditional ones); for character error
  rate, spaces removed. Nothing else: digits and filler words stay as they are.
- **Statistics:** 2000 bootstrap resamples over utterances. A model is tied with the
  best one if the 95% interval of the paired difference includes zero.

## Test your own voice

This tells you more than any table: your voice, your microphone, your words. Record a few
sentences as 16-bit WAV files, write exactly what you said into a text file of the same name,
and name the engines to compare:

    recordings/one.wav   recordings/one.txt
    recordings/two.wav   recordings/two.txt

    git clone https://github.com/Furkan-Ses/dictate-anything && cd dictate-anything
    pip install numpy
    python benchmarks/own.py recordings --lang en elevenlabs local:parakeet-v3 local:whisper-turbo

It uses the `dictate` you installed, with your settings, keys and downloaded models
(`dictate models download whisper-turbo`). Set your language first
(`dictate config set languages en`). `--show` prints what each engine understood. Another
format becomes a suitable WAV with `ffmpeg -i me.m4a -c:a pcm_s16le me.wav`. The time per
recording includes loading the model; in daily use it stays in memory.

## Rerun

    pip install sherpa-onnx==2.0.4 numpy
    python benchmarks/run.py --work /some/folder --extend 60    # published sample size
    python benchmarks/run.py --work /some/folder --report

To add only the missing pairs, copy `benchmarks/results.json` into the work folder
before the first command. Models and audio are downloaded there (several GB). A full
run takes hours of CPU time. `--models` and `--langs` narrow it down. Speed is measured
only when it is not yet in `results.json`.

## Limits

- The sample is small: 60 clips are about 10 to 15 minutes per language, and intervals
  are several points wide. A tie means "not told apart", not "equal".
- FLEURS is read speech, mostly clean. It is not dictation: no hesitations,
  self-corrections, commands, or your microphone and room.
- Digits against spelled-out numbers count as errors ("25" and "twenty five"). This
  penalises models that spell numbers out.
- A test clip can contain the same sentence as another one, read by another speaker.
- Speed comes from one server CPU. A laptop will differ.
- Punctuation and capitalisation quality are not scored.

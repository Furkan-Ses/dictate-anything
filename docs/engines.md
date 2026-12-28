# Engines

An engine turns speech into text. Set it with `dictate setup --engine <name>` or `dictate config set engine <name>` (then `dictate service install` to restart).

| Name | Runs | Live text | Cost |
|---|---|---|---|
| `elevenlabs` | ElevenLabs cloud | yes | free plan and subscriptions |
| `soniox` | Soniox cloud | yes | paid |
| `openai` | a server you choose | no, text arrives at the end | depends on the server |
| `local` | your computer | at each pause | free |

The suggested engine is ElevenLabs. The built-in default is `local`, because it needs no account.

## Paid services compared

Prices from the providers' own pages, checked on 2026-12-28:

| Service | Model the program uses | Price for an hour of speech | Free plan | Text while you speak |
|---|---|---|---|---|
| [ElevenLabs](https://elevenlabs.io/pricing/api) | `scribe_v3_live` | $0.22, with a vocabulary $0.27 | 2.5 hours a month, not for commercial use | word by word |
| [Soniox](https://soniox.com/pricing) | `stt-rt-v6` | about $0.12 | not stated on the pricing page | word by word |
| [Groq](https://console.groq.com/docs/models) | `whisper-large-v3-turbo` | $0.04; each dictation counts as at least 10 seconds | yes, with [limits](https://console.groq.com/docs/rate-limits) | no, at the end |

We have not measured how accurate the paid services are, so this table has no score for them. To check their current scores, go to [Artificial Analysis](https://artificialanalysis.ai/speech-to-text): it is independent, regularly updated, and also compares streaming models. Its scores are for English; for another language, [test it yourself](../benchmarks/README.md) with a few of your own sentences. Our own scores for the offline models are [below](#offline-models).

Services that are not in the table are not built in, unless they offer an OpenAI-compatible `/audio/transcriptions` address.

## ElevenLabs

Uses [Scribe v3 Live](https://elevenlabs.io/docs/overview/models#scribe-v3-live), their most accurate live model according to ElevenLabs. We have not measured it ourselves.

On 2026-12-27 the free plan included 2.5 hours of live transcription a month, and paid use cost $0.22 an hour, plus $0.05 an hour if you set a vocabulary. This changes, so check the [pricing page](https://elevenlabs.io/pricing/api).

Before you rely on the free plan: it [does not include a commercial licence and asks for attribution](https://help.elevenlabs.io/hc/en-us/articles/13313564601361-Can-I-publish-the-content-I-generate-on-the-platform) when you publish content made with it.

### Get an ElevenLabs key

1. [Sign up](https://elevenlabs.io/app/sign-up).
2. Open [API Keys](https://elevenlabs.io/app/developers/api-keys) (also in the sidebar).
3. Create a new key. Restrict it: allow only **Speech to Text**.
4. Set a **credit limit** for the key, so that a leaked key cannot use more than that.
5. Copy the key and store it:

```sh
dictate key set elevenlabs
dictate setup --engine elevenlabs --language en
```

Button names on their site may differ slightly; their [API key guide](https://elevenlabs.io/docs/overview/administration/workspaces/api-keys) describes the options.

## Soniox

Create a key in the [Soniox console](https://console.soniox.com) and check [their pricing](https://soniox.com/pricing).

```sh
dictate key set soniox
dictate setup --engine soniox --language en
```

## OpenAI-compatible servers, including Groq

Works with any server that offers `/audio/transcriptions`. The default is [Groq](https://console.groq.com/keys), which has a free plan with [rate limits](https://console.groq.com/docs/rate-limits).

```sh
dictate key set openai
dictate setup --engine openai --language en
```

Another server:

```sh
dictate config set openai.url https://example.com/v1
dictate config set openai.model your-model-name
dictate service install
```

## Offline models

No key, and no network after the download.

```sh
dictate models list                 # names, sizes, languages, what is installed
dictate models download             # the model that fits your languages
dictate models download <name>
dictate config set local.model <name>   # or "auto"
dictate models remove <name>
```

`auto` picks the model by your languages, from [our own measurement](../benchmarks/README.md) of 2026-12-27:

| Model | Download | Speed (seconds of speech per second) | Memory | Picked for |
|---|---|---|---|---|
| `parakeet-v3` | 488 MB | 26 | 1.0 GB | English and most European languages |
| `sense-voice` | 163 MB | 43 | 0.4 GB | Chinese and Cantonese, also together with English |
| `whisper-turbo` | 564 MB | 3.6 | 1.9 GB | everything else, or a mix that no other model covers |
| `whisper-small` | 639 MB | 5.0 | 1.3 GB | never; two to three times the mistakes of `whisper-turbo` in Turkish, German and French |
| `whisper-base` | 208 MB | not measured | not measured | never |

Speed and memory come from four threads of a cloud server; your computer will differ. Cantonese and the smaller European languages were not measured. For Japanese and Korean, `sense-voice` is about twelve times faster than `whisper-turbo`, but makes 1.5 to 2.2 times as many mistakes.

Each model has its own licence, shown when it is downloaded. Who made them:

- `parakeet-v3`: Parakeet TDT 0.6b v3 by NVIDIA, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), converted to int8 ONNX by k2-fsa.
- `sense-voice`: [SenseVoiceSmall](https://huggingface.co/FunAudioLLM/SenseVoiceSmall) by FunAudioLLM / FunASR, Alibaba Group, [own licence](https://github.com/QwenAudio/SenseVoice/blob/main/MODEL_LICENSE.md).
- `whisper-*`: Whisper by OpenAI, MIT.
- Silero VAD, which finds the pauses: by the Silero Team, MIT.

## API keys

`dictate key set <engine>` reads the key from standard input, so it does not end up in your shell history. `dictate key remove <engine>` deletes it. The environment variables `ELEVENLABS_API_KEY`, `SONIOX_API_KEY`, `OPENAI_API_KEY` and `CLEANUP_API_KEY` (for the clean-up key) take precedence over stored keys; a program started at login may not see variables from your shell, so prefer `key set`.

## Fallback

A second engine can take over when the first fails. It gets the whole recording, and what was not typed yet is typed. If the first engine had already typed part of the text and the two heard it differently, a word may be missing or appear twice there:

```sh
dictate config set fallback local
dictate models download
dictate service install
```

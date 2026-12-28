# Languages

Tell the program which languages you speak with two-letter codes:

```sh
dictate setup --language en
dictate config set languages en,tr
dictate service install        # restart to apply
```

Leave it empty to let the engine detect the language:

```sh
dictate config set languages none
```

Naming your languages helps the engine and, offline, decides which model `auto` picks.

## Cloud engines

Language coverage is the provider's: see [ElevenLabs speech to text](https://elevenlabs.io/docs/overview/capabilities/speech-to-text), [Soniox](https://soniox.com/docs) and, for Groq, [its speech to text page](https://console.groq.com/docs/speech-to-text).

## Offline models

`dictate models list` shows the languages of every model. The recommendation per language is in [engines.md](engines.md#offline-models).

## Names and special terms

Teach the engine how to spell them, where the engine supports it:

```sh
dictate config set vocabulary "Kubernetes,PostgreSQL"
```

//! ElevenLabs Scribe over its realtime WebSocket.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use super::{Audio, MAX_MESSAGES, MAX_STREAM_BYTES, MAX_TEXT, SAMPLE_RATE, Update, joined, wire};
use crate::config::{COMMAND, Config, EngineKind, api_key};

const BASE: &str = "wss://api.elevenlabs.io";
const MODELS: &str = "https://api.elevenlabs.io/v1/models";
const HEADER: &str = "xi-api-key";
const KIND: EngineKind = EngineKind::ElevenLabs;
/// 100 ms of audio per message.
const CHUNK: usize = SAMPLE_RATE as usize / 10;
/// The service starts working only after about two seconds of audio.
const SHORTEST: usize = 2 * SAMPLE_RATE as usize;
/// How long to wait for the answer to the last commit.
const FINISH: Duration = Duration::from_secs(8);
/// A commit for an earlier pause may arrive first; the last one follows within this.
const SETTLE: Duration = Duration::from_millis(700);

#[derive(Deserialize)]
struct Event {
    message_type: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    error: String,
}

pub async fn transcribe(
    config: &Config,
    audio: Audio,
    updates: UnboundedSender<Update>,
) -> Result<String> {
    transcribe_at(BASE, &api_key(KIND)?, config, audio, updates).await
}

pub async fn verify(_config: &Config) -> Result<String> {
    wire::check_key(KIND.name(), MODELS, HEADER, &api_key(KIND)?).await
}

fn address(base: &str, config: &Config) -> Result<String> {
    let mut query = vec![
        ("model_id", config.elevenlabs.model.as_str()),
        ("audio_format", "pcm_16000"),
        ("commit_strategy", "vad"),
    ];
    if let [one] = config.languages.as_slice() {
        query.push(("language_code", one));
    }
    if config.remove_fillers {
        query.push(("no_verbatim", "true"));
    }
    query.extend(config.vocabulary.iter().map(|t| ("keyterms", t.as_str())));
    let url =
        reqwest::Url::parse_with_params(&format!("{base}/v1/speech-to-text/realtime"), query)?;
    Ok(url.into())
}

fn message(samples: &[i16], commit: bool) -> Message {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    Message::text(
        json!({
            "message_type": "input_audio_chunk",
            "audio_base_64": STANDARD.encode(bytes),
            "commit": commit,
            "sample_rate": SAMPLE_RATE,
        })
        .to_string(),
    )
}

fn explain(kind: &str, detail: &str, secret: &str) -> anyhow::Error {
    let what = match kind {
        "auth_error" if detail.contains("permission") => format!(
            "the key may not use speech to text. Allow it for the key in your ElevenLabs \
             account, or run: {COMMAND} key set elevenlabs"
        ),
        "auth_error" => format!("the key was refused. Run: {COMMAND} key set elevenlabs"),
        "quota_exceeded" => "the quota is used up. Wait for the monthly reset, get a plan, or \
                             use the offline engine: dictate config set engine local"
            .into(),
        "rate_limited" => "too many requests. Wait a moment and try again".into(),
        "unaccepted_terms" => "accept the terms in your ElevenLabs account first".into(),
        _ => "the service reported an error. Try again in a moment".into(),
    };
    let detail = wire::safe_detail(detail, secret);
    anyhow!("elevenlabs: {what} ({kind}: {detail})")
}

enum Action {
    Continue,
    Break,
}

#[derive(Default)]
struct StreamState {
    text: String,
    guess: String,
    messages: usize,
    streamed_bytes: usize,
}

fn apply_message(
    raw: &str,
    secret: &str,
    state: &mut StreamState,
    updates: &UnboundedSender<Update>,
    deadline: &mut Option<Instant>,
    hard_deadline: Option<Instant>,
) -> Result<Action> {
    state.messages += 1;
    if state.messages > MAX_MESSAGES {
        bail!("elevenlabs: too many messages from the service");
    }
    let event = serde_json::from_str::<Event>(raw)
        .map_err(|_| anyhow!("elevenlabs: unreadable answer from the service"))?;
    match event.message_type.as_str() {
        "partial_transcript" => {
            let next_guess = joined(&state.text, &event.text);
            if state.text.len().saturating_add(next_guess.len()) > MAX_TEXT {
                bail!("elevenlabs: the answer is too long");
            }
            state.streamed_bytes = state.streamed_bytes.saturating_add(next_guess.len());
            if state.streamed_bytes > MAX_STREAM_BYTES {
                bail!("elevenlabs: the answer is too long");
            }
            state.guess = next_guess;
            if !updates.is_closed() {
                let _ = updates.send(Update {
                    tentative: state.guess.clone(),
                    ..Update::default()
                });
            }
        }
        "committed_transcript" => {
            let part = joined(&state.text, &event.text);
            if state.text.len().saturating_add(part.len()) > MAX_TEXT {
                bail!("elevenlabs: the answer is too long");
            }
            state.streamed_bytes = state.streamed_bytes.saturating_add(part.len());
            if state.streamed_bytes > MAX_STREAM_BYTES {
                bail!("elevenlabs: the answer is too long");
            }
            state.text.push_str(&part);
            state.guess.clear();
            if !updates.is_closed() {
                let _ = updates.send(Update {
                    confirmed: part,
                    utterance_done: true,
                    ..Update::default()
                });
            }
            if let Some(hard) = hard_deadline {
                *deadline = Some((Instant::now() + SETTLE).min(hard));
            }
        }
        // Nobody spoke.
        "insufficient_audio_activity" if deadline.is_some() => return Ok(Action::Break),
        // Nothing was left to commit. Without any text before it, the recording was not heard.
        "commit_throttled"
            if deadline.is_some() && !(state.text.is_empty() && state.guess.is_empty()) =>
        {
            return Ok(Action::Break);
        }
        "error"
        | "auth_error"
        | "quota_exceeded"
        | "commit_throttled"
        | "unaccepted_terms"
        | "rate_limited"
        | "queue_overflow"
        | "resource_exhausted"
        | "session_time_limit_exceeded"
        | "input_error"
        | "invalid_request"
        | "chunk_size_exceeded"
        | "insufficient_audio_activity"
        | "transcriber_error" => {
            return Err(explain(&event.message_type, &event.error, secret));
        }
        _ => {}
    }
    Ok(Action::Continue)
}

#[cfg(fuzzing)]
pub fn fuzz_messages(frames: &[&str], committed_phase: bool) -> Result<String> {
    let (updates, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut state = StreamState::default();
    let mut deadline = committed_phase.then(|| Instant::now() + FINISH);
    let hard_deadline = deadline;
    for raw in frames {
        match apply_message(raw, "k", &mut state, &updates, &mut deadline, hard_deadline)? {
            Action::Continue => {}
            Action::Break => break,
        }
        assert!(state.text.len().saturating_add(state.guess.len()) <= MAX_TEXT);
        assert!(state.streamed_bytes <= MAX_STREAM_BYTES);
    }
    Ok(state.text + &state.guess)
}

async fn transcribe_at(
    base: &str,
    key: &str,
    config: &Config,
    mut audio: Audio,
    updates: UnboundedSender<Update>,
) -> Result<String> {
    // Audio recorded meanwhile waits in the channel.
    let url = address(base, config)?;
    let (mut sink, mut stream) = wire::connect(KIND, &url, HEADER, key).await?.split();
    let mut pending: Vec<i16> = Vec::new();
    let mut sent = 0;
    let mut state = StreamState::default();
    // Set once the last commit is out.
    let mut deadline: Option<Instant> = None;
    let mut hard_deadline: Option<Instant> = None;
    loop {
        tokio::select! {
            chunk = audio.recv(), if deadline.is_none() => {
                let ended = chunk.is_none();
                pending.extend(chunk.unwrap_or_default());
                let mut out = Vec::new();
                while pending.len() >= CHUNK {
                    out.push(message(&pending[..CHUNK], false));
                    pending.drain(..CHUNK);
                    sent += CHUNK;
                }
                if ended {
                    if sent + pending.len() == 0 {
                        break;
                    }
                    pending.resize(pending.len().max(SHORTEST.saturating_sub(sent)).max(CHUNK), 0);
                    out.push(message(&pending, true));
                    let limit = Instant::now() + FINISH;
                    deadline = Some(limit);
                    hard_deadline = Some(limit);
                }
                for m in out {
                    // A failed send means the server is gone; what it said is read below.
                    if sink.send(m).await.is_err() {
                        break;
                    }
                }
            }
            received = stream.next() => {
                let raw = match received {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        bail!("elevenlabs: the service closed the connection early. Try again");
                    }
                    Some(Ok(_)) => continue,
                };
                if matches!(
                    apply_message(
                        &raw,
                        key,
                        &mut state,
                        &updates,
                        &mut deadline,
                        hard_deadline,
                    )?,
                    Action::Break
                ) {
                    break;
                }
            }
            () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)),
                if deadline.is_some() =>
            {
                if state.text.is_empty() && state.guess.is_empty() {
                    bail!("elevenlabs: no answer for the recording. Check the network");
                }
                break;
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
    Ok(state.text + &state.guess)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::mpsc;

    use super::*;
    use crate::engine::wire::mock;

    async fn run(url: &str, samples: usize) -> (Result<String>, String) {
        let (updates, seen) = mpsc::unbounded_channel();
        let config = Config::default();
        let result = transcribe_at(url, "k", &config, mock::audio(samples), updates).await;
        (result, mock::shown(seen))
    }

    /// Reads audio up to the commit and returns how many samples came.
    async fn until_commit(server: &mut mock::Server) -> usize {
        let mut samples = 0;
        loop {
            let m = mock::next(server).await;
            let v: serde_json::Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
            samples += STANDARD
                .decode(v["audio_base_64"].as_str().unwrap())
                .unwrap()
                .len()
                / 2;
            if v["commit"] == true {
                return samples;
            }
        }
    }

    #[tokio::test]
    async fn early_audio_survives_a_slow_connection_and_commits_are_joined() {
        let url = mock::websocket(Duration::from_millis(200), |mut s| async move {
            // 2.5 s of audio, then 100 ms of silence to carry the commit.
            assert_eq!(until_commit(&mut s).await, 41_600);
            mock::send(
                &mut s,
                r#"{"message_type":"committed_transcript","text":"Hello."}"#,
            )
            .await;
            mock::send(
                &mut s,
                r#"{"message_type":"partial_transcript","text":"By"}"#,
            )
            .await;
            mock::send(
                &mut s,
                r#"{"message_type":"committed_transcript","text":"Bye."}"#,
            )
            .await;
            mock::next(&mut s).await;
        })
        .await;
        let (result, shown) = run(&url, 40_000).await;
        assert_eq!(result.unwrap(), "Hello. Bye.");
        assert_eq!(shown, "Hello. Bye.");
    }

    #[tokio::test]
    async fn errors_and_early_closing_are_explained() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            mock::send(
                &mut s,
                r#"{"message_type":"quota_exceeded","error":"none left"}"#,
            )
            .await;
            mock::next(&mut s).await;
        })
        .await;
        let error = run(&url, 100).await.0.unwrap_err().to_string();
        assert!(error.contains("dictate config set engine local"), "{error}");

        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            until_commit(&mut s).await;
        })
        .await;
        let error = run(&url, 100).await.0.unwrap_err().to_string();
        assert!(error.contains("closed the connection early"), "{error}");
    }

    #[tokio::test]
    async fn a_refused_commit_is_an_error_only_if_no_text_came() {
        for (before, kind, expected) in [
            ("", "commit_throttled", None),
            ("", "insufficient_audio_activity", Some("")),
            ("Hello.", "commit_throttled", Some("Hello.")),
        ] {
            let url = mock::websocket(Duration::ZERO, move |mut s| async move {
                until_commit(&mut s).await;
                if !before.is_empty() {
                    let text = json!({ "message_type": "committed_transcript", "text": before });
                    mock::send(&mut s, &text.to_string()).await;
                }
                let refusal = json!({ "message_type": kind, "error": "too soon" });
                mock::send(&mut s, &refusal.to_string()).await;
                mock::next(&mut s).await;
            })
            .await;
            let text = run(&url, 40_000).await.0.ok();
            assert_eq!(text.as_deref(), expected, "{before} {kind}");
        }
    }

    #[tokio::test]
    async fn an_empty_recording_gives_empty_text() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            mock::next(&mut s).await;
        })
        .await;
        assert_eq!(run(&url, 0).await.0.unwrap(), "");
    }

    #[test]
    fn settings_reach_the_address() {
        let config = Config {
            languages: vec!["tr".into()],
            vocabulary: vec!["Ko Li".into()],
            ..Config::default()
        };
        let url = address("wss://h", &config).unwrap();
        assert!(
            url.contains("language_code=tr&no_verbatim=true&keyterms=Ko+Li"),
            "{url}"
        );
    }

    #[test]
    fn explain_bounds_and_sanitizes_server_error_detail() {
        let msg = explain("error", &format!("\x1b[31m{}\r\n", "x".repeat(1000)), "k").to_string();
        assert!(msg.len() < 400, "unbounded error length: {}", msg.len());
        assert!(
            !msg.chars().any(char::is_control),
            "control chars in error: {msg:?}"
        );
    }

    #[tokio::test]
    async fn error_event_redacts_echoed_api_key() {
        let key = "sk_CANARYKEY_elevenlabs_1234";
        let url = mock::websocket(Duration::ZERO, move |mut s| async move {
            mock::send(
                &mut s,
                &format!(r#"{{"message_type":"auth_error","error":"Invalid key: {key}"}}"#),
            )
            .await;
            mock::next(&mut s).await;
        })
        .await;
        let (updates, _seen) = mpsc::unbounded_channel();
        let err = transcribe_at(&url, key, &Config::default(), mock::audio(100), updates)
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains(key), "key leaked in error: {err}");
        assert!(err.contains("[redacted]"), "{err}");
    }

    #[tokio::test]
    async fn oversized_transcript_is_rejected() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            let chunk = format!(
                r#"{{"message_type":"committed_transcript","text":"{}"}}"#,
                "w".repeat(64 * 1024)
            );
            for _ in 0..20 {
                if s.send(Message::text(chunk.clone())).await.is_err() {
                    return;
                }
            }
            while s.next().await.is_some() {}
        })
        .await;
        let err = run(&url, 100).await.0.unwrap_err().to_string();
        assert!(err.contains("too long"), "{err}");
    }

    #[tokio::test]
    async fn partial_transcript_flood_is_rejected() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            let chunk = format!(
                r#"{{"message_type":"partial_transcript","text":"{}"}}"#,
                "p".repeat(128 * 1024)
            );
            for _ in 0..200 {
                if s.send(Message::text(chunk.clone())).await.is_err() {
                    return;
                }
            }
            while s.next().await.is_some() {}
        })
        .await;
        let err = run(&url, 100).await.0.unwrap_err().to_string();
        assert!(err.contains("too long"), "{err}");
    }
}

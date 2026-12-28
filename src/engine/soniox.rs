//! Soniox real-time speech-to-text over its WebSocket.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use super::{Audio, MAX_MESSAGES, MAX_STREAM_BYTES, MAX_TEXT, SAMPLE_RATE, Update, wire};
use crate::config::{Config, EngineKind, api_key};

const URL: &str = "wss://stt-rt.soniox.com/transcribe-websocket";
const MODELS: &str = "https://api.soniox.com/v1/models";
const KIND: EngineKind = EngineKind::Soniox;
/// How long to wait for the last words.
const FINISH: Duration = Duration::from_secs(8);

#[derive(Deserialize)]
struct Token {
    text: String,
    #[serde(default)]
    is_final: bool,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    tokens: Vec<Token>,
    #[serde(default)]
    finished: bool,
    error_code: Option<u16>,
    #[serde(default)]
    error_message: String,
}

pub async fn transcribe(
    config: &Config,
    audio: Audio,
    updates: UnboundedSender<Update>,
) -> Result<String> {
    transcribe_at(URL, &api_key(KIND)?, config, audio, updates).await
}

pub async fn verify(_config: &Config) -> Result<String> {
    let bearer = format!("Bearer {}", api_key(KIND)?);
    wire::check_key(KIND.name(), MODELS, "authorization", &bearer).await
}

fn start_message(config: &Config) -> Message {
    let mut start = json!({
        "model": config.soniox.model,
        "audio_format": "pcm_s16le",
        "sample_rate": SAMPLE_RATE,
        "num_channels": 1,
        "enable_endpoint_detection": true,
    });
    if !config.languages.is_empty() {
        start["language_hints"] = json!(config.languages);
    }
    if !config.vocabulary.is_empty() {
        start["context"] = json!({ "terms": config.vocabulary });
    }
    Message::text(start.to_string())
}

fn bytes(samples: &[i16]) -> Message {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    Message::binary(bytes)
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
) -> Result<bool> {
    state.messages += 1;
    if state.messages > MAX_MESSAGES {
        bail!("soniox: too many messages from the service");
    }
    let response = serde_json::from_str::<Response>(raw)
        .map_err(|_| anyhow!("soniox: unreadable answer from the service"))?;
    if let Some(code) = response.error_code {
        return Err(wire::refused(
            KIND.name(),
            code,
            &response.error_message,
            secret,
        ));
    }
    let mut update = Update {
        utterance_done: response.finished,
        ..Update::default()
    };
    for token in response.tokens {
        match token.text.as_str() {
            "<end>" | "<fin>" => update.utterance_done = true,
            t if token.is_final => update.confirmed.push_str(t),
            t => update.tentative.push_str(t),
        }
        if state
            .text
            .len()
            .saturating_add(update.confirmed.len())
            .saturating_add(update.tentative.len())
            > MAX_TEXT
        {
            bail!("soniox: the answer is too long");
        }
    }
    state.streamed_bytes = state
        .streamed_bytes
        .saturating_add(update.confirmed.len())
        .saturating_add(update.tentative.len());
    if state.streamed_bytes > MAX_STREAM_BYTES {
        bail!("soniox: the answer is too long");
    }
    state.text.push_str(&update.confirmed);
    state.guess.clone_from(&update.tentative);
    if !updates.is_closed() {
        let _ = updates.send(update);
    }
    Ok(response.finished)
}

#[cfg(fuzzing)]
pub fn fuzz_messages(frames: &[&str]) -> Result<String> {
    let (updates, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut state = StreamState::default();
    for raw in frames {
        let finished = apply_message(raw, "k", &mut state, &updates)?;
        assert!(state.text.len().saturating_add(state.guess.len()) <= MAX_TEXT);
        assert!(state.streamed_bytes <= MAX_STREAM_BYTES);
        if finished {
            break;
        }
    }
    Ok(state.text + &state.guess)
}

async fn transcribe_at(
    url: &str,
    key: &str,
    config: &Config,
    mut audio: Audio,
    updates: UnboundedSender<Update>,
) -> Result<String> {
    let lost = || anyhow!("soniox: the service closed the connection early. Try again");
    // Audio recorded meanwhile waits in the channel.
    let bearer = format!("Bearer {key}");
    let socket = wire::connect(KIND, url, "authorization", &bearer).await?;
    let (mut sink, mut stream) = socket.split();
    sink.send(start_message(config)).await.map_err(|_| lost())?;
    let mut state = StreamState::default();
    let mut heard = false;
    let mut deadline: Option<Instant> = None;
    loop {
        tokio::select! {
            chunk = audio.recv(), if deadline.is_none() => {
                let out = match chunk {
                    Some(samples) if samples.is_empty() => vec![],
                    Some(samples) => {
                        heard = true;
                        vec![bytes(&samples)]
                    }
                    None if !heard => break,
                    None => {
                        deadline = Some(Instant::now() + FINISH);
                        // A little silence helps with the last word; the empty frame ends it.
                        vec![bytes(&[0; SAMPLE_RATE as usize * 2 / 5]), Message::text("")]
                    }
                };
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
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Err(lost()),
                    Some(Ok(_)) => continue,
                };
                if apply_message(&raw, key, &mut state, &updates)? {
                    break;
                }
            }
            () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)),
                if deadline.is_some() =>
            {
                bail!("soniox: the last words did not arrive. Check the network");
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
    Ok(state.text + &state.guess)
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;
    use crate::engine::wire::mock;

    async fn run(url: &str, samples: usize) -> (Result<String>, String) {
        let (updates, seen) = mpsc::unbounded_channel();
        let config = Config::default();
        let result = transcribe_at(url, "k", &config, mock::audio(samples), updates).await;
        (result, mock::shown(seen))
    }

    /// Reads up to the empty frame and returns how many audio bytes came.
    async fn until_end(server: &mut mock::Server) -> usize {
        let mut total = 0;
        loop {
            match mock::next(server).await {
                Message::Binary(b) => total += b.len(),
                Message::Text(t) if t.is_empty() => return total,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn early_audio_survives_a_slow_connection() {
        let url = mock::websocket(Duration::from_millis(200), |mut s| async move {
            assert_eq!(until_end(&mut s).await, 2000 + 12800);
            mock::send(
                &mut s,
                r#"{"tokens":[{"text":"Hi","is_final":true},{"text":" the","is_final":false}]}"#,
            )
            .await;
            mock::send(
                &mut s,
                r#"{"tokens":[{"text":" there","is_final":true},{"text":"<end>","is_final":true}],"finished":true}"#,
            )
            .await;
            mock::next(&mut s).await;
        })
        .await;
        let (result, shown) = run(&url, 1000).await;
        assert_eq!(result.unwrap(), "Hi there");
        assert_eq!(shown, "Hi there");
    }

    #[tokio::test]
    async fn errors_and_early_closing_are_explained() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            mock::send(
                &mut s,
                r#"{"error_code":401,"error_message":"Invalid API key."}"#,
            )
            .await;
            mock::next(&mut s).await;
        })
        .await;
        let error = run(&url, 100).await.0.unwrap_err().to_string();
        assert!(error.contains("dictate key set soniox"), "{error}");

        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            until_end(&mut s).await;
        })
        .await;
        let error = run(&url, 100).await.0.unwrap_err().to_string();
        assert!(error.contains("closed the connection early"), "{error}");
    }

    #[tokio::test]
    async fn an_empty_recording_gives_empty_text() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            mock::next(&mut s).await;
        })
        .await;
        assert_eq!(run(&url, 0).await.0.unwrap(), "");
    }

    #[tokio::test]
    async fn oversized_transcript_is_rejected() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            let chunk = format!(
                r#"{{"tokens":[{{"text":"{}","is_final":true}}]}}"#,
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
    async fn error_event_redacts_echoed_api_key() {
        let key = "sk_CANARYKEY_soniox_5678";
        let url = mock::websocket(Duration::ZERO, move |mut s| async move {
            mock::send(
                &mut s,
                &format!(r#"{{"error_code":401,"error_message":"Bad key {key}"}}"#),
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
    async fn non_final_token_flood_is_rejected() {
        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            let chunk = format!(
                r#"{{"tokens":[{{"text":"{}","is_final":false}}]}}"#,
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

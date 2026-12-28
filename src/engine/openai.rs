//! Any server with an OpenAI-compatible `/audio/transcriptions` endpoint. The whole recording is
//! sent when it ends.

use anyhow::{Context, Result, bail};
use reqwest::multipart::{Form, Part};

use super::{Audio, wire};
use crate::config::{Config, EngineKind, api_key};

const KIND: EngineKind = EngineKind::OpenAi;
/// The upload limit of the common services.
const LIMIT: usize = 25 * 1024 * 1024;

pub async fn transcribe(config: &Config, audio: Audio) -> Result<String> {
    transcribe_at(&config.openai.url, &api_key(KIND)?, config, audio).await
}

pub async fn verify(config: &Config) -> Result<String> {
    let url = format!("{}/models", config.openai.url.trim_end_matches('/'));
    let bearer = format!("Bearer {}", api_key(KIND)?);
    wire::check_key(KIND, &url, "authorization", &bearer).await
}

fn form(config: &Config, wav: Vec<u8>) -> Form {
    let mut form = Form::new()
        .part("file", Part::bytes(wav).file_name("speech.wav"))
        .text("model", config.openai.model.clone())
        .text("response_format", "json");
    if let [one] = config.languages.as_slice() {
        form = form.text("language", one.clone());
    }
    if !config.vocabulary.is_empty() {
        form = form.text("prompt", config.vocabulary.join(", "));
    }
    form
}

async fn transcribe_at(base: &str, key: &str, config: &Config, mut audio: Audio) -> Result<String> {
    let mut samples = Vec::new();
    while let Some(chunk) = audio.recv().await {
        samples.extend(chunk);
    }
    if samples.is_empty() {
        return Ok(String::new());
    }
    let wav = crate::audio::write_wav(&samples);
    if wav.len() > LIMIT {
        bail!(
            "openai: the recording is over the 25 MB limit (about 13 minutes). Speak in shorter \
             parts, or use the offline engine: dictate config set engine local"
        );
    }
    let url = format!("{}/audio/transcriptions", base.trim_end_matches('/'));
    let client = wire::http()?;
    let mut retried = false;
    loop {
        let sent = client
            .post(&url)
            .bearer_auth(key)
            .multipart(form(config, wav.clone()))
            .send()
            .await;
        let trouble = match &sent {
            Ok(response) => response.status().is_server_error(),
            Err(e) => e.is_connect(),
        };
        if trouble && !retried {
            retried = true;
            continue;
        }
        let response =
            sent.with_context(|| format!("openai: cannot reach {base}. Check the network"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .context("openai: the answer broke off. Check the network")?;
        if !status.is_success() {
            return Err(wire::refused(KIND, status.as_u16(), &body));
        }
        let value: serde_json::Value = serde_json::from_str(&body)
            .context("openai: unreadable answer. Check openai.url in the settings")?;
        let text = value["text"]
            .as_str()
            .context("openai: the answer has no text. Check openai.url in the settings")?;
        return Ok(text.trim().to_string());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::engine::wire::mock;

    /// Answers one request per entry; `None` hangs up without an answer.
    async fn serve(answers: Vec<Option<(u16, &'static str)>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            for answer in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                tokio::time::sleep(Duration::from_millis(50)).await;
                // The form ends with its closing boundary.
                let mut request = Vec::new();
                while !request.ends_with(b"--\r\n") {
                    let mut buffer = [0; 4096];
                    let n = socket.read(&mut buffer).await.unwrap();
                    assert!(n > 0);
                    request.extend(&buffer[..n]);
                }
                if let Some((status, body)) = answer {
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(reply.as_bytes()).await.unwrap();
                }
            }
        });
        url
    }

    async fn run(url: &str, samples: usize) -> Result<String> {
        transcribe_at(url, "k", &Config::default(), mock::audio(samples)).await
    }

    #[tokio::test]
    async fn a_server_error_is_retried_once() {
        let url = serve(vec![Some((500, "")), Some((200, r#"{"text":" Hello. "}"#))]).await;
        assert_eq!(run(&url, 100).await.unwrap(), "Hello.");
    }

    #[tokio::test]
    async fn errors_and_early_closing_are_explained() {
        let url = serve(vec![Some((401, "no"))]).await;
        let error = run(&url, 100).await.unwrap_err().to_string();
        assert!(error.contains("dictate key set openai"), "{error}");
        let url = serve(vec![Some((429, "slow down"))]).await;
        let error = run(&url, 100).await.unwrap_err().to_string();
        assert!(error.contains("too many requests"), "{error}");
        let url = serve(vec![None]).await;
        let error = run(&url, 100).await.unwrap_err().to_string();
        assert!(error.contains("cannot reach"), "{error}");
    }

    #[tokio::test]
    async fn an_empty_recording_is_not_sent() {
        assert_eq!(run("http://127.0.0.1:9/v1", 0).await.unwrap(), "");
    }
}

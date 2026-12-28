//! Any server with an OpenAI-compatible `/audio/transcriptions` endpoint. The whole recording is
//! sent when it ends.

use anyhow::{Context, Result, bail};
use reqwest::multipart::{Form, Part};

use super::{Audio, MAX_TEXT, wire};
use crate::config::{Config, EngineKind, api_key};

const KIND: EngineKind = EngineKind::OpenAi;
/// The upload limit of the common services.
const LIMIT: usize = 25 * 1024 * 1024;

pub async fn transcribe(config: &Config, audio: Audio) -> Result<String> {
    transcribe_at(&config.openai.url, &api_key(KIND)?, config, audio).await
}

pub async fn verify(config: &Config) -> Result<String> {
    let url = endpoint(&config.openai.url, "models")?;
    let bearer = format!("Bearer {}", api_key(KIND)?);
    wire::check_key(KIND, &url, "authorization", &bearer).await
}

fn is_loopback(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    ip.parse::<std::net::IpAddr>()
        .is_ok_and(|addr| addr.is_loopback())
}

/// Checks `openai.url` before sending API keys or audio, requiring HTTPS except on loopback.
fn endpoint(base: &str, suffix: &str) -> Result<String> {
    if base.chars().any(char::is_control) {
        bail!("openai: invalid openai.url. Check the settings");
    }
    let parsed = reqwest::Url::parse(base)
        .with_context(|| format!("openai: invalid openai.url '{base}'. Check the settings"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("openai: openai.url must not contain credentials. Use: dictate key set openai");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("openai: openai.url must not have a query or fragment. Check the settings");
    }
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback(&parsed) => {}
        "http" => bail!(
            "openai: openai.url must use https:// so your API key and voice stay private \
             (http:// is allowed only for localhost)"
        ),
        other => bail!("openai: unsupported address scheme '{other}' in openai.url"),
    }
    if parsed.host_str().is_none() {
        bail!("openai: openai.url has no host. Check the settings");
    }
    Ok(format!(
        "{}/{suffix}",
        parsed.as_str().trim_end_matches('/')
    ))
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

fn parse_response(body: &str) -> Result<String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .context("openai: unreadable answer. Check openai.url in the settings")?;
    let text = value["text"]
        .as_str()
        .context("openai: the answer has no text. Check openai.url in the settings")?;
    Ok(text.trim().to_string())
}

#[cfg(fuzzing)]
pub fn fuzz_endpoint(base: &str, suffix: &str) -> Result<String> {
    endpoint(base, suffix)
}

#[cfg(fuzzing)]
pub fn fuzz_response(body: &str) -> Result<String> {
    parse_response(body)
}

#[cfg(fuzzing)]
pub fn fuzz_refused(status: u16, detail: &str) -> String {
    wire::refused(KIND, status, detail, "k").to_string()
}

pub(crate) async fn transcribe_at(
    base: &str,
    key: &str,
    config: &Config,
    mut audio: Audio,
) -> Result<String> {
    let url = endpoint(base, "audio/transcriptions")?;
    let auth = wire::sensitive_header(KIND, &format!("Bearer {key}"))?;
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
    let client = wire::http()?;
    let mut retried = false;
    loop {
        let sent = client
            .post(&url)
            .header("authorization", auth.clone())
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
        if !status.is_success() {
            let body = wire::read_error_body(response).await;
            return Err(wire::refused(KIND, status.as_u16(), &body, key));
        }
        let body = wire::read_body(KIND, response, MAX_TEXT).await?;
        return parse_response(&body);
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

    #[test]
    fn plain_http_is_allowed_only_for_loopback() {
        assert!(endpoint("https://api.groq.com/openai/v1", "models").is_ok());
        assert!(endpoint("http://127.0.0.1:8000/v1", "models").is_ok());
        assert!(endpoint("http://localhost:8000/v1", "models").is_ok());
        assert!(endpoint("http://[::1]:8000/v1", "models").is_ok());

        for bad in [
            "http://example.com/v1",
            "http://192.168.1.10:8000/v1",
            "http://127.0.0.1.example.com/v1",
            "ftp://example.com/v1",
            "https://user:pass@example.com/v1",
            "https://example.com/v1?x=1",
            "https://example.com/v1#frag",
            "\0http://[::1]/v1",
            "https://example.com/\x1b[31mv1",
        ] {
            assert!(endpoint(bad, "models").is_err(), "{bad} must be rejected");
        }
    }

    #[tokio::test]
    async fn oversized_response_body_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"--\r\n") {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend(&buffer[..n]);
            }
            let huge = format!(r#"{{"text":"{}"}}"#, "a".repeat(MAX_TEXT + 1024));
            let reply = format!(
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                huge.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.write_all(huge.as_bytes()).await;
        });
        let err = run(&url, 100).await.unwrap_err().to_string();
        assert!(err.contains("too long"), "{err}");
    }

    #[tokio::test]
    async fn error_body_redacts_echoed_api_key() {
        let key = "sk_CANARYKEY_openai_9012";
        let url = serve(vec![Some((
            401,
            r#"{"error":{"message":"Incorrect API key provided: Bearer sk_CANARYKEY_openai_9012"}}"#,
        ))])
        .await;
        let err = transcribe_at(&url, key, &Config::default(), mock::audio(100))
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains(key), "key leaked in error: {err}");
        assert!(err.contains("[redacted]"), "{err}");
    }
}

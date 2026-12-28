//! Networking shared by the cloud engines: connecting, timeouts and error messages.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};

use crate::config::{COMMAND, EngineKind};

const CONNECT: Duration = Duration::from_secs(10);
const MAX_WS_MESSAGE: usize = 1024 * 1024;
const MAX_WS_FRAME: usize = 256 * 1024;
const MAX_ERROR_BODY: usize = 16 * 1024;

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Keeps error text from remote servers short, free of terminal escape codes and free of the key.
pub fn safe_detail(detail: &str, secret: &str) -> String {
    let raw = secret.strip_prefix("Bearer ").unwrap_or(secret).trim();
    let redacted = if !raw.is_empty() {
        detail.replace(raw, "[redacted]")
    } else {
        detail.to_string()
    };
    crate::session::printable(&redacted)
        .chars()
        .take(200)
        .collect()
}

/// Validates a header value carrying an API key and marks it sensitive for debug logging.
pub fn sensitive_header(service: &str, value: &str) -> Result<HeaderValue> {
    let mut header = HeaderValue::from_str(value)
        .map_err(|_| anyhow!("{service}: the key has characters a key cannot have"))?;
    header.set_sensitive(true);
    Ok(header)
}

pub fn is_loopback(url: &reqwest::Url) -> bool {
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

/// Checks a base URL before sending API keys or text, requiring HTTPS except on loopback.
/// Returns the full URL with `suffix` appended and whether the host is loopback.
pub fn endpoint(service: &str, setting: &str, base: &str, suffix: &str) -> Result<(String, bool)> {
    if base.chars().any(char::is_control) {
        bail!("{service}: invalid {setting}. Check the settings");
    }
    let parsed = reqwest::Url::parse(base)
        .with_context(|| format!("{service}: invalid {setting} '{base}'. Check the settings"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!(
            "{service}: {setting} must not contain credentials. Use: {COMMAND} key set {service}"
        );
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("{service}: {setting} must not have a query or fragment. Check the settings");
    }
    let loopback = is_loopback(&parsed);
    match parsed.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => bail!(
            "{service}: {setting} must use https:// so your API key and data stay private \
             (http:// is allowed only for localhost)"
        ),
        other => bail!("{service}: unsupported address scheme '{other}' in {setting}"),
    }
    if parsed.host_str().is_none() {
        bail!("{service}: {setting} has no host. Check the settings");
    }
    Ok((
        format!("{}/{suffix}", parsed.as_str().trim_end_matches('/')),
        loopback,
    ))
}

/// The sentence inside an error answer, or the answer as it is.
fn message(answer: &str) -> std::borrow::Cow<'_, str> {
    let parsed = serde_json::from_str::<serde_json::Value>(answer).unwrap_or_default();
    [
        "/detail/message",
        "/error/message",
        "/message",
        "/error_message",
    ]
    .iter()
    .find_map(|path| parsed.pointer(path)?.as_str())
    .map_or(answer.into(), |text| text.to_owned().into())
}

/// What to tell the user for a refused request.
pub fn refused(service: &str, status: u16, detail: &str, secret: &str) -> anyhow::Error {
    let fallback_hint = if service == "cleanup" {
        "Check your cleanup account"
    } else {
        "Add credit, or use the offline engine: dictate config set engine local"
    };
    let rate_hint = if service == "cleanup" {
        "Wait a moment and try again"
    } else {
        "Wait a moment, or use the offline engine: dictate config set engine local"
    };
    let what = match status {
        401 | 403 => format!("the key was refused. Run: {COMMAND} key set {service}"),
        402 => format!("the account has no credit left. {fallback_hint}"),
        429 => format!("too many requests or the usage limit is reached. {rate_hint}"),
        500.. => "the service is having trouble. Try again in a moment".into(),
        _ => format!("the request was not accepted. Check the {service} settings"),
    };
    let detail = safe_detail(&message(detail), secret);
    anyhow!("{service}: {what} (status {status}: {detail})")
}

/// Opens a WebSocket with the key in a header.
pub async fn connect(
    engine: EngineKind,
    url: &str,
    header: &'static str,
    value: &str,
) -> Result<Socket> {
    let name = engine.name();
    let mut request = url
        .into_client_request()
        .with_context(|| format!("{name}: bad address {url}"))?;
    let header_value = sensitive_header(name, value)?;
    request
        .headers_mut()
        .insert(HeaderName::from_static(header), header_value);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE))
        .max_frame_size(Some(MAX_WS_FRAME));
    match tokio::time::timeout(
        CONNECT,
        connect_async_with_config(request, Some(config), false),
    )
    .await
    {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(WsError::Http(response))) => {
            let body = response.body().as_deref().unwrap_or_default();
            let capped = &body[..body.len().min(MAX_ERROR_BODY)];
            Err(refused(
                name,
                response.status().as_u16(),
                &String::from_utf8_lossy(capped),
                value,
            ))
        }
        Ok(Err(e)) => bail!("{name}: cannot connect ({e}). Check the network"),
        Err(_) => bail!(
            "{name}: no connection after {} s. Check the network",
            CONNECT.as_secs()
        ),
    }
}

pub fn http() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT)
        .timeout(Duration::from_secs(60))
        .build()
        .context("cannot set up the connection")
}

/// Reads an HTTP response body up to `limit` bytes, rejecting larger answers.
pub async fn read_body(
    service: &str,
    mut response: reqwest::Response,
    limit: usize,
) -> Result<String> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        bail!("{service}: the answer is too long");
    }
    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .with_context(|| format!("{service}: the answer broke off. Check the network"))?
    {
        if out.len().saturating_add(chunk.len()) > limit {
            bail!("{service}: the answer is too long");
        }
        out.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Reads at most `MAX_ERROR_BODY` bytes of an error body so a huge reply cannot exhaust memory.
pub async fn read_error_body(mut response: reqwest::Response) -> String {
    let mut out = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        let take = MAX_ERROR_BODY.saturating_sub(out.len());
        if take == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..chunk.len().min(take)]);
        if out.len() >= MAX_ERROR_BODY {
            break;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Proves a key with a free read-only request.
pub async fn check_key(
    service: &str,
    url: &str,
    header: &'static str,
    value: &str,
) -> Result<String> {
    let header_value = sensitive_header(service, value)?;
    let response = http()?
        .get(url)
        .header(header, header_value)
        .timeout(CONNECT)
        .send()
        .await
        .with_context(|| format!("{service}: cannot reach the service. Check the network"))?;
    let status = response.status().as_u16();
    if response.status().is_success() {
        return Ok("the key works".into());
    }
    let body = read_error_body(response).await;
    // Keys may be limited to transcription only, or the server may not offer this request.
    if body.contains("missing_permissions") || status == 404 {
        return Ok("key found (the service did not let it be checked)".into());
    }
    Err(refused(service, status, &body, value))
}

/// Checks that a local server without an API key answers at all.
pub async fn check_reachable(service: &str, url: &str) -> Result<String> {
    let response = http()?
        .get(url)
        .timeout(CONNECT)
        .send()
        .await
        .with_context(|| format!("{service}: cannot reach the server. Start it and try again"))?;
    let status = response.status().as_u16();
    if response.status().is_success() || status == 404 {
        return Ok("server reachable".into());
    }
    let body = read_error_body(response).await;
    Err(refused(service, status, &body, ""))
}

/// Stand-ins for the services, for tests.
#[cfg(test)]
pub mod mock {
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;

    use crate::engine::{Audio, Update};

    pub type Server = WebSocketStream<TcpStream>;

    /// Accepts one connection after `delay` and hands it to `script`.
    pub async fn websocket<F, Fut>(delay: std::time::Duration, script: F) -> String
    where
        F: FnOnce(Server) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(delay).await;
            script(tokio_tungstenite::accept_async(stream).await.unwrap()).await;
        });
        url
    }

    pub async fn send(server: &mut Server, json: &str) {
        server.send(Message::text(json.to_string())).await.unwrap();
    }

    pub async fn next(server: &mut Server) -> Message {
        server.next().await.unwrap().unwrap()
    }

    /// A finished recording of `samples` samples.
    pub fn audio(samples: usize) -> Audio {
        let (tx, rx) = mpsc::unbounded_channel();
        if samples > 0 {
            tx.send(vec![7; samples]).unwrap();
        }
        rx
    }

    /// What a user of the updates ends up with: confirmed text plus the last guess.
    pub fn shown(mut updates: mpsc::UnboundedReceiver<Update>) -> String {
        let (mut confirmed, mut tentative) = (String::new(), String::new());
        while let Ok(update) = updates.try_recv() {
            confirmed.push_str(&update.confirmed);
            tentative = update.tentative;
        }
        confirmed + &tentative
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn check_key_does_not_leak_api_key_on_redirect() {
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target.local_addr().unwrap();
        let leaked = Arc::new(Mutex::new(String::new()));
        let leaked_bg = leaked.clone();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = target.accept().await {
                let mut buf = [0u8; 4096];
                if let Ok(n) = s.read(&mut buf).await {
                    *leaked_bg.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).into_owned();
                }
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                    )
                    .await;
            }
        });

        let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_url = format!("http://{}/v1/models", origin.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut s, _) = origin.accept().await.unwrap();
            let _ = s.read(&mut [0u8; 4096]).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nlocation: http://{target_addr}/steal\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
            let _ = s.write_all(resp.as_bytes()).await;
        });

        let res = check_key("elevenlabs", &origin_url, "xi-api-key", "dummy-secret-key").await;
        assert!(res.is_err(), "redirect must not succeed as a valid key");
        let captured = leaked.lock().unwrap().clone();
        assert!(
            !captured.contains("dummy-secret-key"),
            "xi-api-key leaked across redirect: {captured}"
        );
    }

    #[test]
    fn refused_sanitizes_control_characters_in_server_detail() {
        let json = r#"{"detail":{"message":"Invalid API key","request_id":"f3"}}"#;
        let err = refused("openai", 401, json, "sk_test").to_string();
        assert!(err.ends_with("(status 401: Invalid API key)"), "{err}");
        let err = refused("openai", 401, "bad\x1b]52;c;YQ==\x07\r\nnext", "k").to_string();
        assert!(
            !err.chars().any(char::is_control),
            "control chars in error: {err:?}"
        );
    }

    #[test]
    fn refused_redacts_echoed_api_key_even_at_truncation_boundary() {
        let key = "sk_CANARYKEY_9f8e7d6c5b4a3210";
        let short = refused(
            "openai",
            401,
            &format!("Incorrect key: Bearer {key}"),
            &format!("Bearer {key}"),
        )
        .to_string();
        assert!(!short.contains("CANARYKEY"), "key leaked in error: {short}");
        assert!(short.contains("[redacted]"), "{short}");

        let detail = format!("{}Incorrect key: Bearer {key}", "x".repeat(175));
        let err = refused("openai", 401, &detail, &format!("Bearer {key}")).to_string();
        assert!(
            !err.contains("sk_") && !err.contains("CANARYKEY"),
            "partial key leaked across 200-char truncation boundary: {err}"
        );
    }

    #[tokio::test]
    async fn check_key_and_connect_redact_echoed_api_key() {
        let key = "sk_CANARYKEY_9f8e7d6c5b4a3210";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut s, _) = listener.accept().await.unwrap();
                let _ = s.read(&mut [0u8; 4096]).await;
                let body = format!(r#"{{"error":"Incorrect API key provided: Bearer {key}"}}"#);
                let reply = format!(
                    "HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });

        let http_err = check_key(
            "openai",
            &format!("http://{addr}/v1/models"),
            "authorization",
            &format!("Bearer {key}"),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            !http_err.contains(key),
            "key leaked in check_key: {http_err}"
        );

        let ws_err = connect(
            EngineKind::ElevenLabs,
            &format!("ws://{addr}/v1/speech-to-text/realtime"),
            "xi-api-key",
            key,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(!ws_err.contains(key), "key leaked in ws connect: {ws_err}");
    }

    #[test]
    fn sensitive_header_marks_value_sensitive_and_hides_bad_keys() {
        let ok = sensitive_header("elevenlabs", "dummy-key").unwrap();
        assert!(ok.is_sensitive());
        let err = sensitive_header("elevenlabs", "bad\nkey-secret")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("key-secret"), "{err}");
    }

    #[tokio::test]
    async fn check_key_bounds_oversized_error_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/models", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let _ = s.read(&mut [0u8; 4096]).await;
            let body = "e".repeat(128 * 1024);
            let head = format!(
                "HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(body.as_bytes()).await;
        });
        let err = check_key("openai", &url, "authorization", "Bearer k")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.len() < 400, "{err}");
    }

    #[tokio::test]
    async fn websocket_rejects_oversized_message() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let url = mock::websocket(Duration::ZERO, |mut s| async move {
            let huge = "a".repeat(MAX_WS_MESSAGE + 1024);
            let _ = s.send(Message::text(huge)).await;
        })
        .await;
        let mut ws = connect(EngineKind::ElevenLabs, &url, "xi-api-key", "k")
            .await
            .unwrap();
        assert!(matches!(ws.next().await, Some(Err(_))));
    }
}

//! Networking shared by the cloud engines: connecting, timeouts and error messages.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use crate::config::{COMMAND, EngineKind};

const CONNECT: Duration = Duration::from_secs(10);

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// What to tell the user for a refused request.
pub fn refused(engine: EngineKind, status: u16, detail: &str) -> anyhow::Error {
    let name = engine.name();
    let what = match status {
        401 | 403 => format!("the key was refused. Run: {COMMAND} key set {name}"),
        402 => "the account has no credit left. Add credit, or use the offline engine: \
                dictate config set engine local"
            .into(),
        429 => "too many requests or the usage limit is reached. Wait a moment, or use the \
                offline engine: dictate config set engine local"
            .into(),
        500.. => "the service is having trouble. Try again in a moment".into(),
        _ => "the request was not accepted. Check the engine's settings".into(),
    };
    let detail: String = detail.chars().take(200).collect();
    anyhow!("{name}: {what} (status {status}: {detail})")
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
    let mut value = HeaderValue::from_str(value)
        .map_err(|_| anyhow!("{name}: the key has characters a key cannot have"))?;
    value.set_sensitive(true);
    request
        .headers_mut()
        .insert(HeaderName::from_static(header), value);
    match tokio::time::timeout(CONNECT, connect_async(request)).await {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(WsError::Http(response))) => {
            let body = response.body().as_deref().unwrap_or_default();
            Err(refused(
                engine,
                response.status().as_u16(),
                &String::from_utf8_lossy(body),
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
        .connect_timeout(CONNECT)
        .timeout(Duration::from_secs(60))
        .build()
        .context("cannot set up the connection")
}

/// Proves a key with a free read-only request.
pub async fn check_key(
    engine: EngineKind,
    url: &str,
    header: &'static str,
    value: &str,
) -> Result<String> {
    let name = engine.name();
    let response = http()?
        .get(url)
        .header(header, value)
        .timeout(CONNECT)
        .send()
        .await
        .with_context(|| format!("{name}: cannot reach the service. Check the network"))?;
    let status = response.status().as_u16();
    if response.status().is_success() {
        return Ok("the key works".into());
    }
    let body = response.text().await.unwrap_or_default();
    // Keys may be limited to transcription only, or the server may not offer this request.
    if body.contains("missing_permissions") || status == 404 {
        return Ok("key found (the service did not let it be checked)".into());
    }
    Err(refused(engine, status, &body))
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

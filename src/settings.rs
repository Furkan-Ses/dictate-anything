//! The settings page. `dictate settings` serves it to this computer only, opens it in the browser
//! and ends when the page is closed.
//!
//! Other websites and other users of this computer must not reach it: the address answers only
//! under its own name, every call needs a secret, and the secret is handed out once, for the
//! ticket in the address that was opened. Stored API keys are never sent to the page.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use dictate_anything::config::{self, COMMAND, Config, EngineKind, KeyTarget};
use dictate_anything::engine::models;
use dictate_anything::ipc::{self, Request as Ask};
use dictate_anything::{audio, platform};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Bytes};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::Instant;

use crate::{SUGGESTIONS, checks, restart_if_running, wait_until_running};

const FILES: &[(&str, &str, &str)] = &[
    (
        "/",
        "text/html; charset=utf-8",
        include_str!("settings/page.html"),
    ),
    (
        "/page.css",
        "text/css; charset=utf-8",
        include_str!("settings/page.css"),
    ),
    (
        "/page.js",
        "text/javascript; charset=utf-8",
        include_str!("settings/page.js"),
    ),
];
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                      base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const MAX_BODY: usize = 256 * 1024;
/// How long a request may take to arrive, and how many are answered at once.
const PATIENCE: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 32;
/// A page in a background tab may be put to sleep, so this is generous.
const FORGOTTEN: Duration = Duration::from_secs(15 * 60);
/// Loading the page again must arrive within this after leaving it.
const LEFT: Duration = Duration::from_secs(3);

#[derive(Clone, Default, Serialize)]
struct Download {
    name: &'static str,
    percent: u64,
    done: bool,
    error: Option<String>,
    #[serde(skip)]
    start_after: bool,
}

impl Download {
    fn active(&self) -> bool {
        !self.done && self.error.is_none()
    }
}

struct Page {
    port: u16,
    host: String,
    ticket: Mutex<Option<String>>,
    secret: String,
    ends: Mutex<Instant>,
    download: Mutex<Option<Download>>,
    /// One change at a time, or the later one would undo the earlier one.
    writing: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn random() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).context("this system gives no random numbers")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub async fn run(open: bool) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let page = Page::new(listener.local_addr()?.port())?;
    let address = format!(
        "http://{}/#{}",
        page.host,
        lock(&page.ticket).as_deref().unwrap_or_default()
    );
    if open && open_browser(&address) {
        println!("The settings are open in your browser. Close the page when you are done.");
        println!("If no page opened, use this address (it works once): {address}");
    } else {
        println!("Open this address in your browser (it works once): {address}");
    }
    page.serve(listener).await;
    Ok(())
}

/// Other users can read the arguments of a running program: not on Windows, on Linux
/// `same_user` keeps them out, and on macOS the address is not passed as an argument.
#[cfg(target_os = "macos")]
fn open_browser(address: &str) -> bool {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    NSURL::URLWithString(&NSString::from_str(address))
        .is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
}

#[cfg(not(target_os = "macos"))]
fn open_browser(address: &str) -> bool {
    use std::process::{Command, Stdio};
    let mut command = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    } else {
        Command::new("xdg-open")
    };
    let child = config::clear_key_env(&mut command)
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    child
        .map(|mut child| std::thread::spawn(move || child.wait()))
        .is_ok()
}

/// Whether the other end of a connection belongs to the user who runs this program.
#[cfg(target_os = "linux")]
fn same_user(theirs: SocketAddr, ours: SocketAddr) -> bool {
    std::fs::read_to_string("/proc/net/tcp")
        .is_ok_and(|table| owner(&table, theirs, ours).is_some_and(|uid| uid == ipc::current_uid()))
}

#[cfg(not(target_os = "linux"))]
fn same_user(_: SocketAddr, _: SocketAddr) -> bool {
    true
}

/// The user of the open connection `from` one address `to` another in Linux's table. Both must
/// match in full: 127.0.0.2 can use a port that 127.0.0.1 is using.
#[cfg(target_os = "linux")]
fn owner(table: &str, from: SocketAddr, to: SocketAddr) -> Option<u32> {
    let text = |address: SocketAddr| match address.ip() {
        std::net::IpAddr::V4(ip) => {
            let ip = u32::from_ne_bytes(ip.octets());
            Some(format!("{ip:08X}:{:04X}", address.port()))
        }
        std::net::IpAddr::V6(_) => None,
    };
    let wanted = [text(from)?, text(to)?, "01".into()];
    table.lines().find_map(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        (fields.get(1..4)? == wanted).then(|| fields.get(7)?.parse().ok())?
    })
}

impl Page {
    fn new(port: u16) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            port,
            host: format!("127.0.0.1:{port}"),
            ticket: Mutex::new(Some(random()?)),
            secret: random()?,
            ends: Mutex::new(Instant::now() + FORGOTTEN),
            download: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
        }))
    }

    async fn serve(self: Arc<Self>, listener: TcpListener) {
        let places = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    };
                    if !same_user(peer, SocketAddr::from(([127, 0, 0, 1], self.port))) {
                        continue;
                    }
                    let Ok(place) = places.clone().try_acquire_owned() else { continue };
                    let page = self.clone();
                    tokio::spawn(async move {
                        let _place = place;
                        let service = service_fn(move |request| {
                            let page = page.clone();
                            async move { Ok::<_, std::convert::Infallible>(page.answer(request).await) }
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(PATIENCE)
                            .keep_alive(false)
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    });
                }
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            let downloading = lock(&self.download).as_ref().is_some_and(Download::active);
            let saving = self.writing.try_lock().is_err();
            if Instant::now() >= *lock(&self.ends) && !downloading && !saving {
                return;
            }
        }
    }

    async fn answer<B>(self: &Arc<Self>, request: Request<B>) -> Response<Full<Bytes>>
    where
        B: Body,
        B::Error: std::error::Error + Send + Sync + 'static,
    {
        let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
        // A website whose name was pointed at this computer sends its own name here.
        if header("host") != Some(&self.host) {
            return reply(StatusCode::FORBIDDEN, "text/plain", "forbidden");
        }
        let path = request.uri().path().to_string();
        if request.method() == Method::GET {
            return match FILES.iter().find(|(p, ..)| *p == path) {
                Some((_, kind, text)) => reply(StatusCode::OK, kind, *text),
                None => reply(StatusCode::NOT_FOUND, "text/plain", "not found"),
            };
        }
        // Another website cannot send this header, even with a wrong value.
        let secret = header("x-dictate");
        let allowed = secret == Some(&self.secret) || (path == "/api/open" && secret.is_some());
        if request.method() != Method::POST || !allowed {
            return reply(StatusCode::FORBIDDEN, "text/plain", "forbidden");
        }
        let body = Limited::new(request.into_body(), MAX_BODY).collect();
        let Ok(body) = tokio::time::timeout(PATIENCE, body).await else {
            return reply(StatusCode::REQUEST_TIMEOUT, "text/plain", "too slow");
        };
        let Ok(body) = body else {
            return as_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                &json!({ "error": "that is too much text" }),
            );
        };
        let body = serde_json::from_slice(&body.to_bytes()).unwrap_or(Value::Null);
        if path == "/api/open" {
            let mut ticket = lock(&self.ticket);
            if ticket.is_none() || body["ticket"].as_str() != ticket.as_deref() {
                return reply(StatusCode::FORBIDDEN, "text/plain", "forbidden");
            }
            *ticket = None;
            return as_json(StatusCode::OK, &json!({ "secret": self.secret }));
        }
        {
            // A last sign of life that was on its way does not undo closing the page.
            let mut ends = lock(&self.ends);
            if path != "/api/alive" || *ends > Instant::now() + LEFT {
                *ends = Instant::now() + FORGOTTEN;
            }
        }
        // On its own, so that closing the page does not stop a save half way.
        let page = self.clone();
        let done = tokio::spawn(async move { page.call(&path, body).await }).await;
        match done.unwrap_or_else(|_| Err(anyhow!("something went wrong. Try again"))) {
            Ok(value) => as_json(StatusCode::OK, &value),
            Err(e) => as_json(
                StatusCode::BAD_REQUEST,
                &json!({ "error": format!("{e:#}") }),
            ),
        }
    }

    async fn call(self: &Arc<Self>, path: &str, body: Value) -> Result<Value> {
        match path {
            "/api/state" => state().await,
            "/api/alive" => Ok(json!({
                "running": ipc::send(Ask::Status).await.is_ok(),
                "download": &*lock(&self.download),
            })),
            "/api/check" => Ok(json!(checks(&Config::load()?).await)),
            "/api/save" => {
                let _one = self.writing.lock().await;
                self.save(body).await
            }
            "/api/start" => {
                let _one = self.writing.lock().await;
                if !self.fetch_model(&Config::load()?, true)? {
                    start().await?;
                }
                state().await
            }
            "/api/close" => {
                *lock(&self.ends) = Instant::now() + LEFT;
                Ok(Value::Null)
            }
            _ => bail!("not found"),
        }
    }

    async fn save(self: &Arc<Self>, mut body: Value) -> Result<Value> {
        // Everything that can be refused is refused before anything is written.
        let old = Config::load()?;
        let mut keys = given_keys(&body["keys"])?;
        let chosen = body["config"].get("engine").is_some();
        let new = changed(&old, body["config"].take())?;
        if chosen {
            needs_key(new.engine, &keys)?;
        }
        self.missing_model(&new)?;
        // A key goes only to the server it was given for.
        for (target, before, after) in [
            (
                KeyTarget::OpenAi,
                Some(&*old.openai.url),
                Some(&*new.openai.url),
            ),
            (KeyTarget::Cleanup, old.cleanup.url(), new.cleanup.url()),
        ] {
            let moved = before.is_some() && host(before) != host(after);
            if moved && !keys.contains_key(target.name()) {
                keys.insert(target.name(), None);
            }
        }
        let mut notes = serde_json::Map::new();
        for (name, key) in &keys {
            let target = named(name)?;
            match key {
                Some(key) => config::store_key(target, key)?,
                None if config::remove_key(target)? => {
                    let text = "The key was removed. A new address needs its own key.";
                    let asked = body["keys"].get(*name).is_some();
                    let text = if asked { "Removed." } else { text };
                    notes.insert((*name).into(), json!({ "ok": true, "text": text }));
                }
                None => {}
            }
        }
        new.save()?;

        for (name, _) in keys.iter().filter(|(_, key)| key.is_some()) {
            let (ok, text) = match crate::verify_key(named(name)?).await {
                Ok(text) => (true, text),
                Err(e) => (false, format!("{e:#}")),
            };
            notes.insert((*name).into(), json!({ "ok": ok, "text": text }));
        }
        let warning = match self.fetch_model(&new, false) {
            Ok(true) => None,
            Ok(false) => restart_if_running("Your change").await.err(),
            Err(e) => Some(e),
        };
        let mut state = state().await?;
        state["notes"] = notes.into();
        state["warning"] = json!(warning.map(|e| format!("{e:#}")));
        Ok(state)
    }

    /// The offline model these settings need, if it is not there yet. An error if another one is
    /// being downloaded.
    fn missing_model(&self, config: &Config) -> Result<Option<&'static models::Model>> {
        if config.engine != EngineKind::Local && config.fallback != Some(EngineKind::Local) {
            return Ok(None);
        }
        let model = models::choose(config)?;
        if models::is_installed(model) {
            return Ok(None);
        }
        if let Some(d) = &*lock(&self.download)
            && d.active()
            && d.name != model.name
        {
            bail!(
                "{} is being downloaded. Save again when it is ready",
                d.name
            );
        }
        Ok(Some(model))
    }

    /// Downloads the offline model if the settings need one that is missing, and (re)starts the
    /// program when it is there. False if there is nothing to download.
    fn fetch_model(self: &Arc<Self>, config: &Config, start_after: bool) -> Result<bool> {
        let Some(model) = self.missing_model(config)? else {
            return Ok(false);
        };
        {
            let mut download = lock(&self.download);
            if let Some(d) = &mut *download
                && d.active()
            {
                d.start_after |= start_after;
                return Ok(true);
            }
            *download = Some(Download {
                name: model.name,
                start_after,
                ..Download::default()
            });
        }
        let page = self.clone();
        tokio::spawn(async move {
            let mut result = models::download(model, |done, total| {
                if let Some(d) = &mut *lock(&page.download) {
                    d.percent = done * 100 / total.max(1);
                }
            })
            .await;
            if result.is_ok() {
                let _one = page.writing.lock().await;
                let start_after = lock(&page.download).as_ref().is_some_and(|d| d.start_after);
                result = if start_after {
                    start().await
                } else {
                    restart_if_running("The model").await.map(|_| ())
                };
            }
            if let Some(d) = &mut *lock(&page.download) {
                match result {
                    Ok(()) => d.done = true,
                    Err(e) => d.error = Some(format!("{e:#}")),
                }
            }
        });
        Ok(true)
    }
}

/// Takes some seconds on some systems, so the page must not wait for it on this thread.
async fn start() -> Result<()> {
    tokio::task::block_in_place(platform::install_service)?;
    wait_until_running().await;
    Ok(())
}

fn reply(status: StatusCode, kind: &str, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body.into()));
    *response.status_mut() = status;
    for (name, value) in [
        ("content-type", kind),
        ("content-security-policy", POLICY),
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cross-origin-resource-policy", "same-origin"),
    ] {
        if let Ok(value) = value.parse() {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

fn as_json(status: StatusCode, value: &Value) -> Response<Full<Bytes>> {
    reply(status, "application/json", value.to_string())
}

/// Replaces only what is given, so that settings the page did not touch stay as they are.
fn merge(all: &mut Value, changes: Value) {
    match (all, changes) {
        (Value::Object(all), Value::Object(changes)) => {
            for (name, value) in changes {
                if name == "replacements" {
                    all.insert(name, value);
                } else {
                    merge(all.entry(name).or_insert(Value::Null), value);
                }
            }
        }
        (all, value) => *all = value,
    }
}

/// The settings with the given ones replaced, if the result is usable on this system.
fn changed(config: &Config, changes: Value) -> Result<Config> {
    let mut all = serde_json::to_value(config)?;
    if !changes.is_object() {
        bail!("nothing to save");
    }
    merge(&mut all, changes);
    let new: Config = serde_json::from_value(all)?;
    new.validate()?;
    models::check_language(&new)?;
    for key in [Some(new.hotkey), new.cleanup.hotkey].into_iter().flatten() {
        key.usable_here()?;
    }
    Ok(new)
}

const KEYS: [KeyTarget; 4] = [
    KeyTarget::ElevenLabs,
    KeyTarget::Soniox,
    KeyTarget::OpenAi,
    KeyTarget::Cleanup,
];

fn named(name: &str) -> Result<KeyTarget> {
    let target = KEYS.into_iter().find(|t| t.name() == name);
    target.context("unknown service")
}

/// Keys to store, and with null the ones to remove.
fn given_keys(keys: &Value) -> Result<BTreeMap<&'static str, Option<String>>> {
    let Some(keys) = keys.as_object() else {
        return Ok(BTreeMap::new());
    };
    keys.iter()
        .map(|(name, key)| {
            let key = match key {
                Value::Null => None,
                Value::String(key) => Some(config::check_key(key)?.to_owned()),
                _ => bail!("a key is text"),
            };
            Ok((named(name)?.name(), key))
        })
        .collect()
}

/// Refuses to change to a service that cannot work yet.
fn needs_key(engine: EngineKind, given: &BTreeMap<&str, Option<String>>) -> Result<()> {
    let (target, name) = match engine {
        EngineKind::ElevenLabs => (KeyTarget::ElevenLabs, "ElevenLabs"),
        EngineKind::Soniox => (KeyTarget::Soniox, "Soniox"),
        _ => return Ok(()),
    };
    let has = match given.get(target.name()) {
        Some(key) => key.is_some(),
        None => config::optional_key(target)?.is_some(),
    };
    if !has {
        bail!("{name} needs an API key. Paste it above, then save");
    }
    Ok(())
}

/// Scheme, host and port of an address.
fn host(url: Option<&str>) -> Option<String> {
    let parsed = reqwest::Url::parse(url?).ok()?;
    Some(parsed.origin().ascii_serialization())
}

async fn state() -> Result<Value> {
    let config = Config::load()?;
    let mut keys = serde_json::Map::new();
    for target in KEYS {
        keys.insert(
            target.name().into(),
            config::optional_key(target)?.is_some().into(),
        );
    }
    let mut languages: Vec<_> = models::MODELS.iter().flat_map(|m| m.languages).collect();
    languages.sort();
    languages.dedup();
    let wanted = config.microphone.clone();
    let microphones = tokio::task::spawn_blocking(move || {
        audio::microphones(wanted.as_deref())
            .or_else(|_| audio::microphones(None))
            .map(|(_, all)| all)
            .unwrap_or_default()
    })
    .await?;
    let suggestions = SUGGESTIONS
        .iter()
        .map(|(keys, why)| json!({ "keys": keys, "why": why }));
    let models = models::MODELS.iter().map(|m| {
        json!({
            "name": m.name,
            "megabytes": m.download_mb,
            "licence": m.licence,
            "installed": models::is_installed(m),
        })
    });
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "command": COMMAND,
        "model": models::choose(&config).map(|m| m.name).ok(),
        "models": models.collect::<Vec<_>>(),
        "suggestions": suggestions.collect::<Vec<_>>(),
        "languages": languages,
        "microphones": microphones,
        "keys": keys,
        "running": ipc::send(Ask::Status).await.is_ok(),
        "config": config,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send(
        page: &Arc<Page>,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request
            .body(Full::new(Bytes::from(body.to_owned())))
            .unwrap();
        let response = page.answer(request).await;
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn only_the_page_that_was_opened_gets_in() {
        let page = Page::new(1234).unwrap();
        let ticket = lock(&page.ticket).clone().unwrap();
        let host = ("host", "127.0.0.1:1234");
        let any = ("x-dictate", "open");
        let opening = format!(r#"{{"ticket":"{ticket}"}}"#);

        let (status, html) = send(&page, "GET", "/", &[host], "").await;
        assert_eq!(status, 200);
        assert!(!html.contains(&page.secret) && !html.contains(&ticket));

        for (method, path, headers, body) in [
            // Another name for this computer, as in DNS rebinding.
            ("GET", "/", vec![("host", "evil.example:1234")], ""),
            ("GET", "/", vec![], ""),
            ("POST", "/api/state", vec![host], ""),
            ("POST", "/api/state", vec![host, ("x-dictate", "")], ""),
            ("POST", "/api/open", vec![host, any], r#"{"ticket":"x"}"#),
            ("POST", "/api/open", vec![host, any], "{}"),
            // Another website can guess the port, but not send the header.
            ("POST", "/api/open", vec![host], &opening),
            (
                "PUT",
                "/api/alive",
                vec![host, ("x-dictate", &*page.secret)],
                "",
            ),
        ] {
            let (status, _) = send(&page, method, path, &headers, body).await;
            assert_eq!(status, 403, "{method} {path} {headers:?} {body}");
        }

        let (status, answer) = send(&page, "POST", "/api/open", &[host, any], &opening).await;
        assert_eq!(status, 200);
        assert!(answer.contains(&page.secret));
        // The address works once.
        for again in [&*opening, "{}", r#"{"ticket":null}"#] {
            assert_eq!(
                send(&page, "POST", "/api/open", &[host, any], again)
                    .await
                    .0,
                403
            );
        }

        let known = [host, ("x-dictate", &*page.secret)];
        assert_eq!(send(&page, "POST", "/api/close", &known, "").await.0, 200);
        assert_eq!(send(&page, "POST", "/api/nothing", &known, "").await.0, 400);
        // Closing holds, unless the page is loaded again.
        send(&page, "POST", "/api/close", &known, "").await;
        send(&page, "POST", "/api/alive", &known, "").await;
        assert!(*lock(&page.ends) <= Instant::now() + LEFT);
        let big = "x".repeat(MAX_BODY + 1);
        assert_eq!(send(&page, "POST", "/api/save", &known, &big).await.0, 413);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_connection_shows_its_user() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let ours = listener.local_addr().unwrap();
        let _client = tokio::net::TcpStream::connect(ours).await.unwrap();
        let (_stream, peer) = listener.accept().await.unwrap();
        assert!(same_user(peer, ours));
        // Someone else on another loopback address, with the same port.
        assert!(!same_user(
            SocketAddr::from(([127, 0, 0, 2], peer.port())),
            ours
        ));

        let row = |state| {
            let ip = u32::from_ne_bytes([127, 0, 0, 1]);
            format!("0: {ip:08X}:1F90 {ip:08X}:0050 {state} 0:0 00:0 0 1001 0 5")
        };
        let at = |port| SocketAddr::from(([127, 0, 0, 1], port));
        assert_eq!(owner(&row("01"), at(0x1F90), at(80)), Some(1001));
        assert_eq!(owner(&row("01"), at(80), at(0x1F90)), None);
        assert_eq!(owner(&row("06"), at(0x1F90), at(80)), None);
    }

    struct Never;

    impl Body for Never {
        type Data = Bytes;
        type Error = std::convert::Infallible;

        fn poll_frame(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
            std::task::Poll::Pending
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_never_ends_is_dropped() {
        let page = Page::new(1234).unwrap();
        let request = Request::post("/api/open")
            .header("host", "127.0.0.1:1234")
            .header("x-dictate", "open")
            .body(Never)
            .unwrap();
        assert_eq!(page.answer(request).await.status(), 408);
    }

    #[test]
    fn only_null_removes_a_key() {
        assert_eq!(
            given_keys(&json!({ "openai": null })).unwrap()["openai"],
            None
        );
        assert!(given_keys(&json!({ "openai": 123 })).is_err());
    }

    #[test]
    fn changes_are_checked_before_they_are_saved() {
        let old = Config::default();
        let new = changed(
            &old,
            json!({ "languages": ["tr"], "replacements": { "cloud": "Claude" }, "fallback": null }),
        )
        .unwrap();
        assert_eq!(new.languages, ["tr"]);
        assert_eq!(new.replacements["cloud"], "Claude");
        assert_eq!(new.hotkey, old.hotkey);
        let one = changed(&new, json!({ "overlay": { "enabled": false } })).unwrap();
        assert_eq!(one.overlay.scale, new.overlay.scale);
        assert!(!one.overlay.enabled);
        // Replacements are a list: what is not in it is gone.
        let gone = changed(&new, json!({ "replacements": {} })).unwrap();
        assert!(gone.replacements.is_empty());
        for wrong in [
            json!({ "languages": ["turkish"] }),
            json!({ "hotkey": "a" }),
            json!({ "engine": "nonsense" }),
            json!({ "surprise": 1 }),
            json!({ "openai": { "url": "http://example.org/v1" } }),
            json!({ "cleanup": { "url": "nonsense" } }),
            json!({ "cleanup": { "hotkey": old.hotkey.to_string() } }),
            json!([]),
        ] {
            assert!(changed(&old, wrong.clone()).is_err(), "{wrong}");
        }
    }
}

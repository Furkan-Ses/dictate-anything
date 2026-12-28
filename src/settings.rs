//! The settings page. `dictate settings` serves it to this computer only, opens it in the browser
//! and ends when the page is closed.
//!
//! Other websites and other users of this computer must not reach it: the address answers only
//! under its own name, every call needs a secret, and the secret is handed out once, for the
//! ticket in the address that was opened. Stored API keys are never sent to the page.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, bail};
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
}

struct Page {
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

fn open_browser(address: &str) -> bool {
    use std::process::{Command, Stdio};
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    } else {
        Command::new("xdg-open")
    };
    command
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

impl Page {
    fn new(port: u16) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            host: format!("127.0.0.1:{port}"),
            ticket: Mutex::new(Some(random()?)),
            secret: random()?,
            ends: Mutex::new(Instant::now() + FORGOTTEN),
            download: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
        }))
    }

    async fn serve(self: Arc<Self>, listener: TcpListener) {
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let page = self.clone();
                    tokio::spawn(async move {
                        let service = service_fn(move |request| {
                            let page = page.clone();
                            async move { Ok::<_, std::convert::Infallible>(page.answer(request).await) }
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(10))
                            .keep_alive(false)
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    });
                }
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            let downloading =
                matches!(&*lock(&self.download), Some(d) if !d.done && d.error.is_none());
            if Instant::now() >= *lock(&self.ends) && !downloading {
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
        let known = header("x-dictate") == Some(&self.secret);
        if request.method() != Method::POST || !(known || path == "/api/open") {
            return reply(StatusCode::FORBIDDEN, "text/plain", "forbidden");
        }
        let Ok(body) = Limited::new(request.into_body(), MAX_BODY).collect().await else {
            return reply(StatusCode::PAYLOAD_TOO_LARGE, "text/plain", "too large");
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
        *lock(&self.ends) = Instant::now() + FORGOTTEN;
        match self.call(&path, body).await {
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
                let keys = given_keys(&body["keys"])?;
                let config = changed(&Config::load()?, body["config"].clone())?;
                for (target, key) in &keys {
                    match key {
                        Some(key) => config::store_key(*target, key)?,
                        None => drop(config::remove_key(*target)?),
                    }
                }
                needs_key(&config, &body["config"])?;
                config.save()?;
                let mut notes = serde_json::Map::new();
                for (target, key) in keys {
                    let (ok, text) = match key {
                        None => (true, "Removed.".into()),
                        Some(_) => match crate::verify_key(target).await {
                            Ok(text) => (true, text),
                            Err(e) => (false, format!("{e:#}")),
                        },
                    };
                    notes.insert(target.name().into(), json!({ "ok": ok, "text": text }));
                }
                if !self.fetch_model(&config, false)? {
                    restart_if_running("Your change").await?;
                }
                let mut state = state().await?;
                state["notes"] = notes.into();
                Ok(state)
            }
            "/api/start" => {
                if !self.fetch_model(&Config::load()?, true)? {
                    platform::install_service()?;
                    wait_until_running().await;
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

    /// Starts the download of the offline model if the settings need one that is missing, and
    /// (re)starts the program when it is there. False if there is nothing to download.
    fn fetch_model(self: &Arc<Self>, config: &Config, start: bool) -> Result<bool> {
        if config.engine != EngineKind::Local && config.fallback != Some(EngineKind::Local) {
            return Ok(false);
        }
        let model = models::choose(config)?;
        if models::is_installed(model) {
            return Ok(false);
        }
        {
            let mut download = lock(&self.download);
            if matches!(&*download, Some(d) if !d.done && d.error.is_none()) {
                bail!("a model is being downloaded. Save again when it is ready");
            }
            *download = Some(Download {
                name: model.name,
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
                result = if start {
                    platform::install_service()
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

/// The settings with the given ones replaced, if the result is usable on this system.
fn changed(config: &Config, changes: Value) -> Result<Config> {
    let mut all = serde_json::to_value(config)?;
    let (Value::Object(all_fields), Value::Object(changes)) = (&mut all, changes) else {
        bail!("nothing to save");
    };
    all_fields.extend(changes);
    let new: Config = serde_json::from_value(all)?;
    new.validate()?;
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

/// Keys to store, and with null the ones to remove.
fn given_keys(keys: &Value) -> Result<Vec<(KeyTarget, Option<String>)>> {
    let Some(keys) = keys.as_object() else {
        return Ok(Vec::new());
    };
    keys.iter()
        .map(|(name, key)| {
            let target = KEYS.into_iter().find(|t| t.name() == name);
            Ok((
                target.context("unknown service")?,
                key.as_str().map(str::to_owned),
            ))
        })
        .collect()
}

/// Refuses to change to a service that cannot work yet.
fn needs_key(config: &Config, changes: &Value) -> Result<()> {
    let (target, name) = match config.engine {
        EngineKind::ElevenLabs => (KeyTarget::ElevenLabs, "ElevenLabs"),
        EngineKind::Soniox => (KeyTarget::Soniox, "Soniox"),
        _ => return Ok(()),
    };
    if changes.get("engine").is_some() && config::optional_key(target)?.is_none() {
        bail!("{name} needs an API key. Paste it above, then save");
    }
    Ok(())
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
            ("POST", "/api/open", vec![host], r#"{"ticket":"x"}"#),
            ("POST", "/api/open", vec![host], "{}"),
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

        let (status, answer) = send(&page, "POST", "/api/open", &[host], &opening).await;
        assert_eq!(status, 200);
        assert!(answer.contains(&page.secret));
        // The address works once.
        for again in [&*opening, "{}", r#"{"ticket":null}"#] {
            assert_eq!(
                send(&page, "POST", "/api/open", &[host], again).await.0,
                403
            );
        }

        let known = [host, ("x-dictate", &*page.secret)];
        assert_eq!(send(&page, "POST", "/api/close", &known, "").await.0, 200);
        assert_eq!(send(&page, "POST", "/api/nothing", &known, "").await.0, 400);
        let big = "x".repeat(MAX_BODY + 1);
        assert_eq!(send(&page, "POST", "/api/save", &known, &big).await.0, 413);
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
        for wrong in [
            json!({ "languages": ["turkish"] }),
            json!({ "hotkey": "a" }),
            json!({ "engine": "nonsense" }),
            json!({ "surprise": 1 }),
            json!({ "cleanup": { "hotkey": old.hotkey.to_string() } }),
            json!([]),
        ] {
            assert!(changed(&old, wrong.clone()).is_err(), "{wrong}");
        }
    }
}

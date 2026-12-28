//! The running program: key presses in, typed text out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::audio::{self, Recorder};
use crate::config::{APP, COMMAND, Config, EngineKind, data_dir};
use crate::engine::{self, SAMPLE_RATE, Update};
use crate::gesture::{Command, Gesture};
use crate::ipc::{self, Request};
use crate::overlay::{Overlay, Status};
use crate::platform::{self, Typist};
use crate::words::Words;

/// A forgotten hands-free recording ends by itself.
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// How long a held key may delay text after the recording has ended.
const KEY_PATIENCE: Duration = Duration::from_secs(2);

/// Runs until asked to quit. Blocks the calling thread, which must be the main one.
pub fn run(config: Config) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let overlay = Overlay::default();
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let main_loop = {
        let overlay = overlay.clone();
        let config = Arc::new(config.clone());
        runtime.spawn(async move {
            let result = listen(config, overlay.clone(), ready_tx).await;
            overlay.quit();
            result
        })
    };
    // Reports a missing permission before any window opens.
    if ready.recv().is_ok() {
        let reduced = config
            .overlay
            .reduced_motion
            .unwrap_or_else(platform::reduced_motion);
        overlay.run(config.overlay.enabled, config.overlay.scale, reduced);
    }
    runtime.block_on(main_loop)?
}

async fn listen(
    config: Arc<Config>,
    overlay: Overlay,
    ready: std::sync::mpsc::Sender<()>,
) -> Result<()> {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    ipc::serve(calls_tx).await?;
    let typist = Arc::new(Mutex::new(
        Typist::new(&config).context("cannot type into other apps")?,
    ));
    let (keys_tx, mut keys) = mpsc::unbounded_channel();
    // `toggle` still works from a desktop shortcut when the key cannot be watched.
    if let Err(e) = platform::watch_keys(config.hotkey, keys_tx.clone()) {
        tracing::error!("cannot watch the {} key: {e:#}", config.hotkey);
        platform::notify(
            APP,
            &format!(
                "Cannot watch the {} key. Run: {COMMAND} doctor",
                config.hotkey
            ),
        );
    } else {
        tracing::info!(
            "ready: hold {} to talk, tap it twice for hands-free",
            config.hotkey
        );
    }
    let _keep_open = keys_tx;
    #[cfg(feature = "local")]
    if config.engine == EngineKind::Local || config.fallback == Some(EngineKind::Local) {
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = engine::local::warm_up(&config) {
                tracing::warn!("offline model: {e:#}");
            }
        });
    }
    let _ = ready.send(());

    let mut gesture = Gesture::default();
    let mut active: Option<Dictation> = None;
    let latest = Arc::new(Mutex::new(0u64));
    let studio = Studio {
        config,
        overlay,
        typist,
        latest,
    };
    loop {
        let too_long = active.as_ref().map(|d| d.started + LONGEST);
        let wake = [gesture.deadline(), too_long].into_iter().flatten().min();
        let sleep =
            tokio::time::sleep_until(wake.unwrap_or_else(|| Instant::now() + LONGEST).into());
        let command = tokio::select! {
            Some(key) = keys.recv() => gesture.on_key(key, Instant::now()),
            Some((request, reply)) = calls.recv() => {
                let recording = active.as_ref().is_some_and(Dictation::confirmed);
                let command = match (request, recording) {
                    (Request::Start | Request::Toggle, false) => {
                        if active.is_none() {
                            active = Some(studio.prepare());
                        }
                        gesture.sync(true);
                        Some(Command::Lock)
                    }
                    (Request::Stop | Request::Toggle, true) => {
                        gesture.sync(false);
                        Some(Command::Commit)
                    }
                    (Request::Cancel, true) => {
                        gesture.sync(false);
                        Some(Command::Discard)
                    }
                    (Request::Quit, _) => {
                        let _ = reply.send("stopping".into());
                        return Ok(());
                    }
                    _ => None,
                };
                let now_recording = match command {
                    Some(c) => c == Command::Lock,
                    None => recording,
                };
                let _ = reply.send(if now_recording { "recording" } else { "idle" }.into());
                command
            }
            () = sleep => {
                if too_long.is_some_and(|t| t <= Instant::now()) {
                    gesture.sync(false);
                    Some(Command::Commit)
                } else {
                    gesture.on_time(Instant::now())
                }
            }
        };
        match command {
            Some(Command::Prepare) => active = Some(studio.prepare()),
            Some(Command::Hold) => studio.confirm(&mut active, Status::Listening),
            Some(Command::Lock) => studio.confirm(&mut active, Status::HandsFree),
            Some(Command::Commit) => {
                // A press just long enough to count, before the timer had confirmed it.
                studio.confirm(&mut active, Status::Listening);
                if let Some(d) = active.take() {
                    studio.finish(d);
                }
            }
            Some(Command::Discard) => {
                if let Some(d) = active.take() {
                    studio.discard(d);
                }
            }
            None => {}
        }
    }
}

struct Studio {
    config: Arc<Config>,
    overlay: Overlay,
    typist: Arc<Mutex<Typist>>,
    /// Number of the newest dictation: an older one that is still being finished must not change
    /// the indicator any more.
    latest: Arc<Mutex<u64>>,
}

/// One dictation from key press to typed text.
struct Dictation {
    number: u64,
    started: Instant,
    recorder: JoinHandle<Result<Recorder>>,
    /// Keeps every sample, so another engine can take over.
    recording: JoinHandle<Vec<i16>>,
    engine_audio: Option<engine::Audio>,
    work: Option<Work>,
}

struct Work {
    engine: JoinHandle<Result<String>>,
    typed: oneshot::Receiver<Typed>,
    full_text: oneshot::Sender<Option<String>>,
    cancelled: Arc<AtomicBool>,
}

impl Dictation {
    fn confirmed(&self) -> bool {
        self.work.is_some()
    }
}

impl Studio {
    /// Starts the microphone. Nothing is shown and nothing leaves the computer yet.
    fn prepare(&self) -> Dictation {
        let (mic, mut samples) = mpsc::unbounded_channel::<Vec<i16>>();
        let (to_engine, engine_audio) = mpsc::unbounded_channel();
        let recording = tokio::spawn(async move {
            let mut all = Vec::new();
            while let Some(chunk) = samples.recv().await {
                all.extend_from_slice(&chunk);
                let _ = to_engine.send(chunk);
            }
            all
        });
        let microphone = self.config.microphone.clone();
        let level = self.overlay.level.clone();
        let recorder =
            tokio::task::spawn_blocking(move || Recorder::start(microphone.as_deref(), level, mic));
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        *latest += 1;
        Dictation {
            number: *latest,
            started: Instant::now(),
            recorder,
            recording,
            engine_audio: Some(engine_audio),
            work: None,
        }
    }

    /// The key press turned out to be a dictation: connect the engine and get ready to type.
    fn confirm(&self, active: &mut Option<Dictation>, status: Status) {
        let Some(d) = active else { return };
        let Some(audio) = d.engine_audio.take() else {
            return;
        };
        self.overlay.set(status);
        let (updates_tx, updates) = mpsc::unbounded_channel();
        let (full_text, full_text_rx) = oneshot::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let config = self.config.clone();
        let engine = tokio::spawn(async move {
            engine::transcribe(config.engine, &config, audio, updates_tx).await
        });
        let typist = self.typist.clone();
        let flag = cancelled.clone();
        let live = self.config.live;
        let (typed_tx, typed) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let mut typist = typist.lock().unwrap_or_else(|e| e.into_inner());
            let _ = typed_tx.send(type_text(&mut *typist, updates, full_text_rx, &flag, live));
            // Putting the clipboard back takes a moment; nobody has to wait for it.
            typist.finish();
        });
        d.work = Some(Work {
            engine,
            typed,
            full_text,
            cancelled,
        });
    }

    fn discard(&self, d: Dictation) {
        if let Some(work) = d.work {
            work.cancelled.store(true, Ordering::Release);
            work.engine.abort();
            self.overlay.set(Status::Hidden);
        }
        tokio::spawn(async move { stop(d.recorder).await });
    }

    fn finish(&self, d: Dictation) {
        self.overlay.set(Status::Working);
        let config = self.config.clone();
        let overlay = self.overlay.clone();
        let latest = self.latest.clone();
        tokio::spawn(async move {
            let status = match finish(&config, d.recorder, d.recording, d.work).await {
                Ok(true) => Status::Done,
                Ok(false) => Status::Hidden,
                Err(e) => {
                    tracing::error!("{e:#}");
                    platform::notify(APP, &format!("{e:#}"));
                    Status::Failed
                }
            };
            if *latest.lock().unwrap_or_else(|e| e.into_inner()) == d.number {
                overlay.set(status);
            }
        });
    }
}

async fn stop(recorder: JoinHandle<Result<Recorder>>) -> Result<()> {
    let recorder = recorder.await??;
    // Closing the microphone may take a moment.
    tokio::task::spawn_blocking(move || drop(recorder)).await?;
    Ok(())
}

/// Returns whether any text came out.
async fn finish(
    config: &Config,
    recorder: JoinHandle<Result<Recorder>>,
    recording: JoinHandle<Vec<i16>>,
    work: Option<Work>,
) -> Result<bool> {
    let released = Instant::now();
    let Some(mut work) = work else {
        return Ok(false);
    };
    let microphone = stop(recorder).await;
    let samples = recording.await?;
    if let Err(e) = microphone {
        work.engine.abort();
        return Err(e.context("cannot record"));
    }
    let length = Duration::from_secs_f64(samples.len() as f64 / f64::from(SAMPLE_RATE));

    let patience = Duration::from_secs(15) + length;
    let mut result = match tokio::time::timeout(patience, &mut work.engine).await {
        Ok(joined) => joined?,
        Err(_) => {
            work.engine.abort();
            Err(anyhow!("no answer for {} s", patience.as_secs()))
        }
    }
    .with_context(|| format!("{} failed", config.engine.name()));
    if let (Err(e), Some(fallback)) = (&result, config.fallback.filter(|f| *f != config.engine)) {
        tracing::warn!("{e:#}; trying {}", fallback.name());
        result = transcribe_recording(fallback, config, samples.clone())
            .await
            .with_context(|| format!("{} failed too", fallback.name()));
    }

    let (text, error) = match result {
        Ok(text) => (Some(text), None),
        Err(e) => (None, Some(e)),
    };
    let _ = work.full_text.send(text.clone());
    let typed = work.typed.await.context("typing stopped unexpectedly")?;
    if let Some(e) = error {
        let kept = keep_failed(&samples).map_or_else(
            |e| format!("the recording could not be kept: {e:#}"),
            |()| format!("the recording is kept, try again with: {COMMAND} transcribe --last"),
        );
        return Err(e.context(kept));
    }
    tracing::info!(
        seconds = length.as_secs_f32(),
        wait_ms = released.elapsed().as_millis() as u64,
        words = text
            .as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .count(),
        "done"
    );
    match typed.problem {
        Some(problem) => Err(anyhow!("{problem}")),
        None => Ok(typed.any),
    }
}

/// Runs an engine over a finished recording.
pub async fn transcribe_recording(
    engine: EngineKind,
    config: &Config,
    samples: Vec<i16>,
) -> Result<String> {
    let (tx, audio) = mpsc::unbounded_channel();
    let (updates, _ignored) = mpsc::unbounded_channel();
    for chunk in samples.chunks(SAMPLE_RATE as usize / 10) {
        let _ = tx.send(chunk.to_vec());
    }
    drop(tx);
    let patience = Duration::from_secs(60 + samples.len() as u64 / u64::from(SAMPLE_RATE));
    transcribe_with(patience, engine::transcribe(engine, config, audio, updates)).await
}

async fn transcribe_with<F>(patience: Duration, work: F) -> Result<String>
where
    F: std::future::Future<Output = Result<String>>,
{
    let text = tokio::time::timeout(patience, work)
        .await
        .map_err(|_| anyhow!("no answer for {} s", patience.as_secs()))??;
    Ok(printable(&text))
}

pub fn last_failed_path() -> std::path::PathBuf {
    data_dir().join("last-failed.wav")
}

fn keep_failed(samples: &[i16]) -> Result<()> {
    keep_failed_at(&last_failed_path(), samples)
}

fn keep_failed_at(path: &std::path::Path, samples: &[i16]) -> Result<()> {
    crate::config::write_private_bytes(path, &audio::write_wav(samples))
}

#[derive(Debug, Default)]
struct Typed {
    any: bool,
    problem: Option<String>,
}

/// What `type_text` needs from the system; tests use a fake one.
trait Keyboard {
    fn focused_app(&self) -> Option<String>;
    fn ready(&mut self) -> bool;
    fn type_text(&mut self, text: &str) -> Result<()>;
    fn copy(&mut self, text: &str) -> Result<()>;
}

impl Keyboard for Typist {
    fn focused_app(&self) -> Option<String> {
        self.focused_app()
    }
    fn ready(&mut self) -> bool {
        self.ready()
    }
    fn type_text(&mut self, text: &str) -> Result<()> {
        self.type_text(text)
    }
    fn copy(&mut self, text: &str) -> Result<()> {
        self.copy(text)
    }
}

/// The text comes from a model or a server. A line break or an escape code in it could send a
/// message or run a command in the focused app, so only visible characters get through.
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{061c}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{e0000}'..='\u{e007f}'
            )
        })
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

#[cfg(fuzzing)]
pub fn fuzz_type_text(
    updates_in: Vec<Update>,
    full: Option<String>,
    cancelled: bool,
    live: bool,
    apps: Vec<Option<String>>,
) -> (Vec<String>, String, bool, Option<String>) {
    struct FuzzKeyboard {
        apps: Vec<Option<String>>,
        step: std::cell::Cell<usize>,
        typed: Vec<String>,
        clipboard: String,
    }
    impl Keyboard for FuzzKeyboard {
        fn focused_app(&self) -> Option<String> {
            let idx = self.step.get();
            self.step.set(idx.saturating_add(1));
            self.apps
                .get(idx)
                .or_else(|| self.apps.last())
                .cloned()
                .flatten()
        }
        fn ready(&mut self) -> bool {
            true
        }
        fn type_text(&mut self, text: &str) -> Result<()> {
            self.typed.push(text.to_string());
            Ok(())
        }
        fn copy(&mut self, text: &str) -> Result<()> {
            self.clipboard = text.to_string();
            Ok(())
        }
    }
    let (tx, rx) = mpsc::unbounded_channel();
    for u in updates_in {
        let _ = tx.send(u);
    }
    drop(tx);
    let (full_tx, full_rx) = oneshot::channel();
    let _ = full_tx.send(full);
    let mut kb = FuzzKeyboard {
        apps,
        step: std::cell::Cell::new(0),
        typed: Vec::new(),
        clipboard: String::new(),
    };
    let res = type_text(&mut kb, rx, full_rx, &AtomicBool::new(cancelled), live);
    (kb.typed, kb.clipboard, res.any, res.problem)
}

/// Types words as they settle, then whatever is missing from the full text.
fn type_text(
    keyboard: &mut impl Keyboard,
    mut updates: mpsc::UnboundedReceiver<Update>,
    full_text: oneshot::Receiver<Option<String>>,
    cancelled: &AtomicBool,
    live: bool,
) -> Typed {
    let mut out = Typed::default();
    let mut words = Words::default();
    let mut waiting = String::new();
    let mut app: Option<String> = keyboard.focused_app();

    let mut put = |keyboard: &mut dyn FnMut(&str) -> Result<()>,
                   focused: Option<String>,
                   waiting: &mut String,
                   out: &mut Typed| {
        if waiting.is_empty() || out.problem.is_some() || cancelled.load(Ordering::Acquire) {
            return;
        }
        if app.is_some() && focused.is_some() && app != focused {
            out.problem = Some("you moved to another app".into());
            return;
        }
        let text = printable(waiting);
        if text.is_empty() {
            waiting.clear();
            return;
        }
        app = app.take().or(focused);
        match keyboard(&text) {
            Ok(()) => {
                out.any = true;
                waiting.clear();
            }
            Err(e) => out.problem = Some(format!("{e:#}")),
        }
    };

    if live {
        loop {
            if cancelled.load(Ordering::Acquire) {
                return out;
            }
            match updates.try_recv() {
                Ok(update) => waiting.push_str(&words.update(&update, Instant::now())),
                Err(mpsc::error::TryRecvError::Disconnected) => break,
                Err(mpsc::error::TryRecvError::Empty) => {
                    if !waiting.is_empty() && keyboard.ready() {
                        let focused = keyboard.focused_app();
                        put(
                            &mut |t| keyboard.type_text(t),
                            focused,
                            &mut waiting,
                            &mut out,
                        );
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
        }
    } else {
        drop(updates);
    }

    let full = full_text.blocking_recv().ok().flatten();
    if cancelled.load(Ordering::Acquire) {
        return out;
    }
    if let Some(full) = &full {
        waiting.push_str(&words.rest(full));
    }
    let deadline = Instant::now() + KEY_PATIENCE;
    while !waiting.is_empty()
        && !cancelled.load(Ordering::Acquire)
        && !keyboard.ready()
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(15));
    }
    let focused = keyboard.focused_app();
    put(
        &mut |t| keyboard.type_text(t),
        focused,
        &mut waiting,
        &mut out,
    );

    if let (Some(problem), Some(full)) = (&mut out.problem, &full)
        && !cancelled.load(Ordering::Acquire)
    {
        let clean = printable(full);
        let clean = clean.trim();
        if !clean.is_empty() {
            problem.push_str(match keyboard.copy(clean) {
                Ok(()) => "; the whole text is on your clipboard",
                Err(_) => "; the text could not be typed",
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        app: &'static str,
        ready: bool,
        typed: Vec<String>,
        clipboard: String,
    }

    impl Keyboard for Fake {
        fn focused_app(&self) -> Option<String> {
            // The user moves on after the first text.
            Some(
                if self.app == "moves" && !self.typed.is_empty() {
                    "other"
                } else {
                    "editor"
                }
                .into(),
            )
        }
        fn ready(&mut self) -> bool {
            self.ready
        }
        fn type_text(&mut self, text: &str) -> Result<()> {
            self.typed.push(text.into());
            Ok(())
        }
        fn copy(&mut self, text: &str) -> Result<()> {
            self.clipboard = text.into();
            Ok(())
        }
    }

    fn run(app: &'static str, live: bool, full: Option<&str>, cancel: bool) -> (Fake, Typed) {
        let mut fake = Fake {
            app,
            ready: true,
            typed: vec![],
            clipboard: String::new(),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let (full_tx, full_rx) = oneshot::channel();
        tx.send(Update {
            confirmed: "Hello big ".into(),
            ..Update::default()
        })
        .unwrap();
        let full = full.map(str::to_string);
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            drop(tx);
            let _ = full_tx.send(full);
        });
        let typed = type_text(&mut fake, rx, full_rx, &AtomicBool::new(cancel), live);
        sender.join().unwrap();
        (fake, typed)
    }

    #[test]
    fn live_text_comes_first_and_the_rest_at_the_end() {
        let (fake, typed) = run("editor", true, Some("Hello big world."), false);
        assert_eq!(fake.typed, ["Hello", " big world."]);
        assert!(typed.any && typed.problem.is_none());
        let (fake, _) = run("editor", false, Some("Hello big world."), false);
        assert_eq!(fake.typed, ["Hello big world."]);
    }

    #[test]
    fn text_never_lands_in_another_app() {
        let (fake, typed) = run("moves", true, Some("Hello big world."), false);
        assert_eq!(fake.typed, ["Hello"]);
        assert_eq!(fake.clipboard, "Hello big world.");
        assert!(typed.problem.unwrap().contains("another app"));
    }

    #[test]
    fn a_cancelled_dictation_types_nothing() {
        let (fake, typed) = run("editor", true, None, true);
        assert!(fake.typed.is_empty() && fake.clipboard.is_empty() && !typed.any);
    }

    #[test]
    fn text_from_outside_cannot_press_enter_or_send_escape_codes() {
        assert_eq!(printable("ls\r\nrm\u{1b}[201~\tx"), "ls  rm [201~ x");
        assert_eq!(printable("a\u{202e}b\u{2028}c"), "ab c");
        assert_eq!(printable("hi\u{e0041}\u{e0042}!"), "hi!");
        assert_eq!(printable("İğne, 你好 👋🏽 נ"), "İğne, 你好 👋🏽 נ");
    }

    #[test]
    fn empty_after_sanitizing_does_not_type() {
        let mut fake = Fake {
            app: "editor",
            ready: true,
            typed: vec![],
            clipboard: String::new(),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let (full_tx, full_rx) = oneshot::channel();
        drop(tx);
        full_tx.send(Some("\u{202e}\u{e0041}".into())).unwrap();
        let typed = type_text(&mut fake, rx, full_rx, &AtomicBool::new(false), false);
        assert!(fake.typed.is_empty() && !typed.any);
    }

    #[tokio::test]
    async fn transcribe_with_sanitizes_untrusted_engine_output() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            while !req.ends_with(b"--\r\n") {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let body = r#"{"text":"ok\u001b]52;c;YQ==\u0007\r\nrm"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(reply.as_bytes()).await;
        });
        let (tx, audio) = mpsc::unbounded_channel();
        tx.send(vec![7; 160]).unwrap();
        drop(tx);
        let text = transcribe_with(
            Duration::from_secs(5),
            crate::engine::openai::transcribe_at(&url, "k", &Config::default(), audio),
        )
        .await
        .unwrap();
        assert!(!text.chars().any(char::is_control), "{text:?}");
        assert_eq!(text, "ok ]52;c;YQ==   rm");
    }

    #[cfg(unix)]
    #[test]
    fn keep_failed_writes_private_recording() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data");
        let path = dir.join("last-failed.wav");
        keep_failed_at(&path, &[1, 2, 3, 4]).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn switching_apps_before_first_paste_never_types_into_new_app() {
        use std::sync::atomic::AtomicUsize;

        struct SwitchKeyboard {
            calls: AtomicUsize,
            typed: Vec<String>,
            clipboard: String,
        }
        impl Keyboard for SwitchKeyboard {
            fn focused_app(&self) -> Option<String> {
                // First query (when dictation starts) is "editor"; subsequent queries are "terminal".
                if self.calls.fetch_add(1, Ordering::Relaxed) == 0 {
                    Some("editor".into())
                } else {
                    Some("terminal".into())
                }
            }
            fn ready(&mut self) -> bool {
                true
            }
            fn type_text(&mut self, text: &str) -> Result<()> {
                self.typed.push(text.into());
                Ok(())
            }
            fn copy(&mut self, text: &str) -> Result<()> {
                self.clipboard = text.into();
                Ok(())
            }
        }

        for live in [false, true] {
            let mut kb = SwitchKeyboard {
                calls: AtomicUsize::new(0),
                typed: Vec::new(),
                clipboard: String::new(),
            };
            let (tx, rx) = mpsc::unbounded_channel();
            drop(tx);
            let (full_tx, full_rx) = oneshot::channel();
            full_tx.send(Some("sudo rm -rf /".into())).unwrap();
            let typed = type_text(&mut kb, rx, full_rx, &AtomicBool::new(false), live);
            assert!(kb.typed.is_empty(), "live={live} typed into new app!");
            assert_eq!(kb.clipboard, "sudo rm -rf /");
            assert!(typed.problem.unwrap().contains("another app"));
        }
    }

    #[test]
    fn cancel_exits_immediately_even_with_queued_updates_and_unready_keyboard() {
        let mut fake = Fake {
            app: "editor",
            ready: false,
            typed: Vec::new(),
            clipboard: String::new(),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        for _ in 0..500 {
            tx.send(Update {
                confirmed: "flood ".into(),
                ..Update::default()
            })
            .unwrap();
        }
        let (_full_tx, full_rx) = oneshot::channel();
        let started = Instant::now();
        let typed = type_text(&mut fake, rx, full_rx, &AtomicBool::new(true), true);
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(fake.typed.is_empty() && fake.clipboard.is_empty() && !typed.any);
    }

    #[test]
    fn bidi_marks_are_stripped_and_clipboard_fallback_is_sanitized() {
        assert_eq!(printable("a\u{200f}b\u{200e}c\u{061c}d"), "abcd");
        // Emoji ZWJ and Persian ZWNJ remain intact.
        assert_eq!(
            printable("👨\u{200d}👩 می\u{200c}روم"),
            "👨\u{200d}👩 می\u{200c}روم"
        );
    }

    #[tokio::test]
    async fn stalling_server_times_out_and_late_answer_is_ignored() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                // Stall past patience, then send a late answer.
                tokio::time::sleep(Duration::from_secs(2)).await;
                let body = r#"{"text":"late secret"}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut s, reply.as_bytes()).await;
            }
        });
        let (tx, audio) = mpsc::unbounded_channel();
        tx.send(vec![7; 160]).unwrap();
        drop(tx);
        let err = transcribe_with(
            Duration::from_millis(150),
            crate::engine::openai::transcribe_at(&url, "k", &Config::default(), audio),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("no answer"), "{err}");
    }
}

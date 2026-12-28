//! The running program: key presses in, typed text out.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinError, JoinHandle};

use crate::audio::{self, Recorder};
use crate::cleanup;
use crate::config::{APP, COMMAND, Config, EngineKind, data_dir};
use crate::engine::{self, SAMPLE_RATE, Update};
use crate::gesture::{Command, Gesture};
use crate::ipc::{self, Request};
use crate::overlay::{Overlay, Status};
use crate::platform::{self, KeyEdge, Typist};
use crate::replace::Replacer;
use crate::words::Words;

/// Number of recent dictated texts kept in memory only for `dictate last`.
pub const HISTORY_LIMIT: usize = 10;
/// A forgotten hands-free recording ends by itself.
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// How long a held key may delay text after the recording has ended.
const KEY_PATIENCE: Duration = Duration::from_secs(2);
/// How long `dictate last` waits for a dictation to be typed; its caller gives up after 5 s.
const COPY_PATIENCE: Duration = Duration::from_secs(3);

/// Runs until asked to quit. Blocks the calling thread, which must be the main one.
pub fn run(config: Config) -> Result<()> {
    config.hotkey.usable_here()?;
    if let Some(cleanup) = config.cleanup.hotkey {
        cleanup.usable_here()?;
    }
    config.validate_hotkeys()?;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Direct,
    Cleanup,
}

/// Coordinates the main hotkey and the optional clean-up hotkey so only one gesture is active at
/// a time; edges of the other key are ignored while one is in use.
#[derive(Debug, Default)]
struct Arbiter {
    gesture: Gesture,
    owner: Option<Mode>,
}

impl Arbiter {
    fn on_key(&mut self, from: Mode, edge: KeyEdge, now: Instant) -> Option<(Mode, Command)> {
        if let Some(owner) = self.owner {
            if owner != from {
                return None;
            }
            return self.gesture.on_key(edge, now).map(|c| (owner, c));
        }
        let cmd = self.gesture.on_key(edge, now);
        if cmd.is_some() || !self.gesture.is_idle() {
            self.owner = Some(from);
        }
        cmd.map(|c| (from, c))
    }

    fn deadline(&self) -> Option<Instant> {
        self.gesture.deadline()
    }

    fn on_time(&mut self, now: Instant) -> Option<(Mode, Command)> {
        let owner = self.owner?;
        self.gesture.on_time(now).map(|c| (owner, c))
    }

    fn sync(&mut self, recording: bool, mode: Mode) {
        self.gesture.sync(recording);
        self.owner = recording.then_some(mode);
    }

    fn release_if_idle(&mut self, has_active: bool) {
        if self.gesture.is_idle() && !has_active {
            self.owner = None;
        }
    }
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

    let (cleanup_keys_tx, mut cleanup_keys) = mpsc::unbounded_channel();
    if config.cleanup.is_enabled()
        && let Some(cleanup_key) = config.cleanup.hotkey
    {
        if let Err(e) = platform::watch_keys(cleanup_key, cleanup_keys_tx.clone()) {
            tracing::error!("cannot watch the clean-up key {cleanup_key}: {e:#}");
            platform::notify(
                APP,
                &format!("Cannot watch the clean-up key {cleanup_key}. Run: {COMMAND} doctor"),
            );
        } else {
            tracing::info!("clean-up key ready: {cleanup_key}");
        }
    } else if config.cleanup.any_set() {
        tracing::warn!(
            "clean-up is only partly configured (missing: {}); run `{COMMAND} doctor`",
            config.cleanup.missing().join(", ")
        );
    }
    let _keep_cleanup_open = cleanup_keys_tx;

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

    let mut arbiter = Arbiter::default();
    let mut active: Option<Dictation> = None;
    let latest = Arc::new(Mutex::new(0u64));
    let history = Arc::new(Mutex::new(VecDeque::with_capacity(HISTORY_LIMIT)));
    let studio = Studio {
        config,
        overlay,
        typist,
        latest,
        history,
    };
    loop {
        let too_long = active.as_ref().map(|d| d.started + LONGEST);
        let wake = [arbiter.deadline(), too_long].into_iter().flatten().min();
        let sleep =
            tokio::time::sleep_until(wake.unwrap_or_else(|| Instant::now() + LONGEST).into());
        let event = tokio::select! {
            Some(key) = keys.recv() => arbiter.on_key(Mode::Direct, key, Instant::now()),
            Some(key) = cleanup_keys.recv() => arbiter.on_key(Mode::Cleanup, key, Instant::now()),
            Some((request, reply)) = calls.recv() => {
                if let Request::Last(n) = request {
                    studio.copy_last(n, reply);
                    None
                } else {
                    let recording = active.as_ref().is_some_and(Dictation::confirmed);
                    let command = match (request, recording) {
                        (Request::Start | Request::Toggle, false) => {
                            if active.is_none() {
                                active = Some(studio.prepare(Mode::Direct));
                            }
                            arbiter.sync(true, Mode::Direct);
                            Some((Mode::Direct, Command::Lock))
                        }
                        (Request::Stop | Request::Toggle, true) => {
                            let mode = active.as_ref().map_or(Mode::Direct, |d| d.mode);
                            arbiter.sync(false, mode);
                            Some((mode, Command::Commit))
                        }
                        (Request::Cancel, true) => {
                            let mode = active.as_ref().map_or(Mode::Direct, |d| d.mode);
                            arbiter.sync(false, mode);
                            Some((mode, Command::Discard))
                        }
                        (Request::Quit, _) => {
                            let _ = reply.send("stopping".into());
                            return Ok(());
                        }
                        _ => None,
                    };
                    let now_recording = match command {
                        Some((_, c)) => c == Command::Lock,
                        None => recording,
                    };
                    let _ = reply.send(if now_recording { "recording" } else { "idle" }.into());
                    command
                }
            }
            problem = microphone_trouble(&mut active) => {
                let mode = active.as_ref().map_or(Mode::Direct, |d| d.mode);
                if let Some(problem) = &problem {
                    platform::notify(APP, problem);
                }
                if problem.is_some() && arbiter.gesture.is_holding() {
                    // The held key would turn the text into shortcuts, so its release ends this.
                    studio.overlay.set(Status::Working);
                    None
                } else {
                    arbiter.sync(false, mode);
                    Some((mode, Command::Commit))
                }
            }
            () = sleep => {
                if too_long.is_some_and(|t| t <= Instant::now()) {
                    let mode = active.as_ref().map_or(Mode::Direct, |d| d.mode);
                    arbiter.sync(false, mode);
                    Some((mode, Command::Commit))
                } else {
                    arbiter.on_time(Instant::now())
                }
            }
        };
        match event {
            Some((mode, Command::Prepare)) => active = Some(studio.prepare(mode)),
            Some((_, Command::Hold)) => studio.confirm(&mut active, Status::Listening),
            Some((_, Command::Lock)) => studio.confirm(&mut active, Status::HandsFree),
            Some((_, Command::Commit)) => {
                // A press just long enough to count, before the timer had confirmed it.
                studio.confirm(&mut active, Status::Listening);
                if let Some(d) = active.take() {
                    studio.finish(d);
                }
            }
            Some((_, Command::Discard)) => {
                if let Some(d) = active.take() {
                    studio.discard(d);
                }
            }
            None => {}
        }
        arbiter.release_if_idle(active.is_some());
    }
}

struct Studio {
    config: Arc<Config>,
    overlay: Overlay,
    typist: Arc<Mutex<Typist>>,
    /// Number of the newest dictation: an older one that is still being finished must not change
    /// the indicator any more.
    latest: Arc<Mutex<u64>>,
    /// Last `HISTORY_LIMIT` finished texts, in memory only.
    history: Arc<Mutex<VecDeque<String>>>,
}

/// One dictation from key press to typed text.
struct Dictation {
    number: u64,
    mode: Mode,
    started: Instant,
    recorder: JoinHandle<Result<Recorder>>,
    /// Keeps every sample, so another engine can take over.
    recording: JoinHandle<Vec<i16>>,
    engine_audio: Option<engine::Audio>,
    /// Why no more sound comes; `None` in it if the microphone never opened, which `finish` reports.
    trouble: Option<mpsc::UnboundedReceiver<Option<String>>>,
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

/// Waits until a confirmed dictation loses its microphone, and says so once.
async fn microphone_trouble(active: &mut Option<Dictation>) -> Option<String> {
    if let Some(d) = active
        && d.confirmed()
        && let Some(trouble) = &mut d.trouble
        && let Some(problem) = trouble.recv().await
    {
        d.trouble = None;
        return problem;
    }
    std::future::pending().await
}

impl Studio {
    /// Starts the microphone. Nothing is shown and nothing leaves the computer yet.
    fn prepare(&self, mode: Mode) -> Dictation {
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
        let (trouble_tx, trouble) = mpsc::unbounded_channel();
        let recorder = tokio::task::spawn_blocking(move || {
            let lost = trouble_tx.clone();
            let recorder = Recorder::start(microphone.as_deref(), level, mic, move |e| {
                let _ = lost.send(Some(format!(
                    "The microphone stopped ({e}). What you said before that is still typed; if you \
                     are holding the key, let go. Connect the microphone again and dictate the rest."
                )));
            });
            if recorder.is_err() {
                let _ = trouble_tx.send(None);
            }
            recorder
        });
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        *latest += 1;
        Dictation {
            number: *latest,
            mode,
            started: Instant::now(),
            recorder,
            recording,
            engine_audio: Some(engine_audio),
            trouble: Some(trouble),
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
        let live = d.mode == Mode::Direct && self.config.live;
        let replacer = (d.mode == Mode::Direct).then(|| Replacer::from_config(&self.config));
        let (typed_tx, typed) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            // Before the lock: an earlier dictation may hold it until the user is somewhere else.
            let app = platform::focused_app();
            let mut typist = typist.lock().unwrap_or_else(|e| e.into_inner());
            let _ = typed_tx.send(type_text(
                &mut *typist,
                app,
                updates,
                full_text_rx,
                &flag,
                live,
                replacer,
            ));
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
        let history = self.history.clone();
        tokio::spawn(async move {
            let status =
                match finish(&config, d.mode, d.recorder, d.recording, d.work, &history).await {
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

    /// Copies the `n`-th newest dictation onto the clipboard on a blocking thread so the main
    /// event loop never stalls.
    fn copy_last(&self, n: usize, reply: oneshot::Sender<String>) {
        let lookup = {
            let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
            (history.get(n.saturating_sub(1)).cloned(), history.len())
        };
        match lookup {
            (Some(text), _) => {
                let typist = self.typist.clone();
                tokio::task::spawn_blocking(move || {
                    let Some(mut typist) = lock_within(&typist, COPY_PATIENCE) else {
                        let _ = reply.send(
                            "error: a dictation is still going on. Finish it and try again".into(),
                        );
                        return;
                    };
                    let msg = match typist.copy(&text) {
                        Ok(()) if n == 1 => "Copied the last dictation to the clipboard.".into(),
                        Ok(()) => format!("Copied dictation #{n} to the clipboard."),
                        Err(e) => format!("error: {e:#}"),
                    };
                    let _ = reply.send(msg);
                });
            }
            (None, 0) => {
                let _ = reply.send("No dictations in memory yet.".into());
            }
            (None, 1) => {
                let _ = reply.send("Only 1 dictation is in memory.".into());
            }
            (None, count) => {
                let _ = reply.send(format!("Only {count} dictations are in memory."));
            }
        }
    }
}

fn record_history(history: &Mutex<VecDeque<String>>, text: Option<String>) {
    let Some(text) = text.filter(|t| !t.is_empty()) else {
        return;
    };
    let mut history = history.lock().unwrap_or_else(|e| e.into_inner());
    history.push_front(text);
    history.truncate(HISTORY_LIMIT);
}

fn lock_within<T>(mutex: &Mutex<T>, patience: Duration) -> Option<MutexGuard<'_, T>> {
    let deadline = Instant::now() + patience;
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() >= deadline => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

async fn stop(recorder: JoinHandle<Result<Recorder>>) -> Result<()> {
    let recorder = recorder.await??;
    // Closing the microphone may take a moment.
    tokio::task::spawn_blocking(move || drop(recorder)).await?;
    Ok(())
}

/// Applies clean-up and replacements to a finished transcript; on any failure returns the raw
/// text (after replacements) and a one-line explanation for a notification.
async fn finalize_cleanup<F, Fut>(
    config: &Config,
    raw_text: &str,
    cleaner: F,
) -> (String, Option<String>)
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    let raw_one_line = printable(&raw_text.replace(['\r', '\n'], " "))
        .trim()
        .to_string();
    let replacer = Replacer::from_config(config);
    let raw_replaced = printable(&replacer.replace_all(&raw_one_line))
        .trim()
        .to_string();
    if raw_one_line.is_empty() || raw_replaced.is_empty() {
        return (String::new(), None);
    }
    match cleaner(raw_one_line).await {
        Ok(cleaned) => {
            let final_text = printable(&replacer.replace_all(&cleaned))
                .trim()
                .to_string();
            if final_text.is_empty() {
                (
                    raw_replaced,
                    Some("Clean-up returned empty text; typed raw text".into()),
                )
            } else {
                (final_text, None)
            }
        }
        Err(e) => (
            raw_replaced,
            Some(format!("Clean-up skipped ({e:#}); typed raw text")),
        ),
    }
}

/// Returns whether any text came out.
async fn finish(
    config: &Config,
    mode: Mode,
    recorder: JoinHandle<Result<Recorder>>,
    recording: JoinHandle<Vec<i16>>,
    work: Option<Work>,
    history: &Mutex<VecDeque<String>>,
) -> Result<bool> {
    let released = Instant::now();
    let Some(mut work) = work else {
        return Ok(false);
    };
    let microphone = stop(recorder).await;
    if let Err(e) = microphone {
        work.engine.abort();
        return Err(e.context("cannot record"));
    }
    let samples = recording.await?;
    let length = Duration::from_secs_f64(samples.len() as f64 / f64::from(SAMPLE_RATE));

    let patience = Duration::from_secs(15) + length;
    let mut result = match tokio::time::timeout(patience, &mut work.engine).await {
        Ok(joined) => engine_answer(joined),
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
        Ok(raw) if mode == Mode::Cleanup => {
            let (final_text, notice) =
                finalize_cleanup(
                    config,
                    &raw,
                    |t| async move { cleanup::clean(config, &t).await },
                )
                .await;
            if let Some(notice) = notice {
                tracing::warn!("{notice}");
                platform::notify(APP, &notice);
            }
            (Some(final_text), None)
        }
        Ok(text) => (Some(text), None),
        Err(e) => (None, Some(e)),
    };
    let _ = work.full_text.send(text);
    let typed = work.typed.await.context("typing stopped unexpectedly")?;
    if let Some(e) = error {
        let kept = keep_failed(&samples).map_or_else(
            |e| format!("the recording could not be kept: {e:#}"),
            |()| format!("the recording is kept, try again with: {COMMAND} transcribe --last"),
        );
        return Err(e.context(kept));
    }
    let word_count = typed
        .final_text
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .count();
    record_history(history, typed.final_text);
    tracing::info!(
        seconds = length.as_secs_f32(),
        wait_ms = released.elapsed().as_millis() as u64,
        words = word_count,
        "done"
    );
    match typed.problem {
        Some(problem) => Err(anyhow!("{problem}")),
        None if !typed.any && no_sound(&samples) => Err(anyhow!(
            "the microphone gave no sound. Is it muted? Run: {COMMAND} doctor"
        )),
        None => Ok(typed.any),
    }
}

/// A crashed engine is a failure like any other, so that the recording is kept. The crash message
/// is left out: it may quote the text.
fn engine_answer(joined: Result<Result<String>, JoinError>) -> Result<String> {
    joined.unwrap_or_else(|_| Err(anyhow!("the engine stopped unexpectedly")))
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

/// True for over a second of digital silence. The quietest speech is far louder, and so is the
/// noise of an open microphone.
fn no_sound(samples: &[i16]) -> bool {
    samples.len() > SAMPLE_RATE as usize && samples.iter().all(|s| s.unsigned_abs() <= 8)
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
    /// Final sanitized text (after replacements and clean-up) for in-memory history.
    final_text: Option<String>,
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
        platform::focused_app()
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
                    | '\u{200b}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{feff}'
                    | '\u{e0000}'..='\u{e007f}'
                    | '\u{e0100}'..='\u{e01ef}'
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
    let app = kb.focused_app();
    let res = type_text(
        &mut kb,
        app,
        rx,
        full_rx,
        &AtomicBool::new(cancelled),
        live,
        None,
    );
    (kb.typed, kb.clipboard, res.any, res.problem)
}

/// Types words as they settle, then whatever is missing from the full text. `app` is the one the
/// dictation started in, if the system tells.
fn type_text(
    keyboard: &mut impl Keyboard,
    mut app: Option<String>,
    mut updates: mpsc::UnboundedReceiver<Update>,
    mut full_text: oneshot::Receiver<Option<String>>,
    cancelled: &AtomicBool,
    live: bool,
    mut replacer: Option<Replacer>,
) -> Typed {
    let mut out = Typed::default();
    let mut words = Words::default();
    let mut waiting = String::new();
    let replacer_whole = replacer.clone();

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

    // Set early if the full text is there while the engine still holds `updates`: the offline one
    // cannot be stopped in the middle, and the next dictation must not wait for it.
    let mut full = None;
    if live {
        loop {
            if cancelled.load(Ordering::Acquire) {
                return out;
            }
            match updates.try_recv() {
                Ok(update) => {
                    let chunk = words.update(&update, Instant::now());
                    let ready = match &mut replacer {
                        Some(r) => r.push(&chunk),
                        None => chunk,
                    };
                    waiting.push_str(&ready);
                }
                Err(mpsc::error::TryRecvError::Disconnected) => break,
                Err(mpsc::error::TryRecvError::Empty) => {
                    if let Ok(text) = full_text.try_recv() {
                        full = Some(text);
                        break;
                    }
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

    let full = full.unwrap_or_else(|| full_text.blocking_recv().ok().flatten());
    if cancelled.load(Ordering::Acquire) {
        return out;
    }
    let clean_full = full.as_deref().map(|f| {
        let one_line = f.replace(['\r', '\n'], " ");
        let replaced = match &replacer_whole {
            Some(r) => r.replace_all(one_line.trim()),
            None => one_line.trim().to_string(),
        };
        printable(&replaced).trim().to_string()
    });
    out.final_text = clean_full.clone().filter(|s| !s.is_empty());

    if let Some(full) = &full {
        let tail = words.rest(full);
        match &mut replacer {
            Some(r) => {
                waiting.push_str(&r.push(&tail));
                waiting.push_str(&r.finish());
            }
            None => waiting.push_str(&tail),
        }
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

    if let (Some(problem), Some(clean)) = (&mut out.problem, &clean_full)
        && !cancelled.load(Ordering::Acquire)
        && !clean.is_empty()
    {
        problem.push_str(match keyboard.copy(clean) {
            Ok(()) => "; the whole text is on your clipboard",
            Err(_) => "; the text could not be typed",
        });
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
        let typed = type_text(
            &mut fake,
            Some("editor".into()),
            rx,
            full_rx,
            &AtomicBool::new(cancel),
            live,
            None,
        );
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
        let typed = type_text(
            &mut fake,
            Some("editor".into()),
            rx,
            full_rx,
            &AtomicBool::new(false),
            false,
            None,
        );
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
            let started_in = kb.focused_app();
            let typed = type_text(
                &mut kb,
                started_in,
                rx,
                full_rx,
                &AtomicBool::new(false),
                live,
                None,
            );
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
        let typed = type_text(
            &mut fake,
            Some("editor".into()),
            rx,
            full_rx,
            &AtomicBool::new(true),
            true,
            None,
        );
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

    #[test]
    fn replacer_agrees_across_live_final_and_clipboard_fallback() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("cloud code".into(), "Claude Code".into());
        let replacer = Replacer::new(&map, true, &["en".into()]);

        let mut fake = Fake {
            app: "editor",
            ready: true,
            typed: Vec::new(),
            clipboard: String::new(),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let (full_tx, full_rx) = oneshot::channel();
        tx.send(Update {
            confirmed: "Um, cloud ".into(),
            ..Update::default()
        })
        .unwrap();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            tx.send(Update {
                confirmed: "code works.".into(),
                utterance_done: true,
                ..Update::default()
            })
            .unwrap();
            drop(tx);
            let _ = full_tx.send(Some("Um, cloud code works.".into()));
        });
        let typed = type_text(
            &mut fake,
            Some("editor".into()),
            rx,
            full_rx,
            &AtomicBool::new(false),
            true,
            Some(replacer.clone()),
        );
        sender.join().unwrap();
        assert_eq!(fake.typed.concat(), "Claude Code works.");
        assert_eq!(typed.final_text.as_deref(), Some("Claude Code works."));

        // Clipboard fallback receives the exact same replaced text.
        let mut moved = Fake {
            app: "moves",
            ready: true,
            typed: Vec::new(),
            clipboard: String::new(),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let (full_tx, full_rx) = oneshot::channel();
        tx.send(Update {
            confirmed: "Hello big ".into(),
            ..Update::default()
        })
        .unwrap();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            drop(tx);
            let _ = full_tx.send(Some("Hello big, um, cloud code.".into()));
        });
        let typed = type_text(
            &mut moved,
            Some("editor".into()),
            rx,
            full_rx,
            &AtomicBool::new(false),
            true,
            Some(replacer),
        );
        sender.join().unwrap();
        assert_eq!(moved.clipboard, "Hello big, Claude Code.");
        assert_eq!(typed.final_text.as_deref(), Some("Hello big, Claude Code."));
    }

    #[test]
    fn history_keeps_last_ten_newest_first() {
        let history = Mutex::new(VecDeque::new());
        for i in 1..=12 {
            record_history(&history, Some(format!("text {i}")));
        }
        record_history(&history, Some(String::new()));
        record_history(&history, None);
        let items: Vec<String> = history.lock().unwrap().iter().cloned().collect();
        assert_eq!(items.len(), HISTORY_LIMIT);
        assert_eq!(items[0], "text 12");
        assert_eq!(items[2], "text 10");
        assert_eq!(items[9], "text 3");
    }

    #[test]
    fn arbiter_ignores_second_key_while_one_gesture_is_active() {
        let start = Instant::now();
        let mut a = Arbiter::default();
        assert_eq!(
            a.on_key(Mode::Cleanup, KeyEdge::TriggerDown, start),
            Some((Mode::Cleanup, Command::Prepare))
        );
        // Primary key edges are ignored while clean-up owns the gesture.
        assert_eq!(
            a.on_key(
                Mode::Direct,
                KeyEdge::TriggerDown,
                start + Duration::from_millis(50)
            ),
            None
        );
        assert_eq!(
            a.on_time(start + Duration::from_millis(200)),
            Some((Mode::Cleanup, Command::Hold))
        );
        assert_eq!(
            a.on_key(
                Mode::Cleanup,
                KeyEdge::TriggerUp,
                start + Duration::from_millis(400)
            ),
            Some((Mode::Cleanup, Command::Commit))
        );
        a.release_if_idle(false);
        // Now the primary key can start a gesture.
        assert_eq!(
            a.on_key(
                Mode::Direct,
                KeyEdge::TriggerDown,
                start + Duration::from_millis(500)
            ),
            Some((Mode::Direct, Command::Prepare))
        );
    }

    #[tokio::test]
    async fn cleanup_falls_back_to_replaced_raw_and_runs_replacements_on_cleaned() {
        let mut config = Config::default();
        config
            .replacements
            .insert("cloud code".into(), "Claude Code".into());
        config.languages = vec!["en".into()];

        // Clean-up succeeds: replacements still run on the cleaned text.
        let (text, notice) = finalize_cleanup(&config, "um cloud code works", |_| async {
            Ok("Cloud code works.".into())
        })
        .await;
        assert_eq!(text, "Claude Code works.");
        assert!(notice.is_none());

        // Clean-up fails: raw text after replacements and fillers is kept, with one-line reason.
        let (text, notice) = finalize_cleanup(&config, "Um, cloud code works", |_| async {
            Err(anyhow!("timed out"))
        })
        .await;
        assert_eq!(text, "Claude Code works");
        assert!(notice.unwrap().contains("timed out"));

        // Blank transcript never calls the clean-up function.
        let (text, notice) = finalize_cleanup(&config, "   ", |_| async {
            panic!("blank transcript must never be sent")
        })
        .await;
        assert_eq!(text, "");
        assert!(notice.is_none());
    }

    #[test]
    fn only_a_dead_microphone_counts_as_no_sound() {
        let second = SAMPLE_RATE as usize;
        assert!(no_sound(&vec![0; 2 * second]));
        assert!(!no_sound(&vec![0; second / 2]), "too short to tell");
        let mut whisper = vec![0; 2 * second];
        whisper[second] = 40;
        assert!(!no_sound(&whisper));
    }

    #[test]
    fn invisible_characters_are_not_typed_and_emoji_stay_whole() {
        assert_eq!(printable("a\u{200b}b\u{feff}c\u{e0100}\u{e01ef}d"), "abcd");
        let family = "\u{1f468}\u{200d}\u{1f469} \u{2764}\u{fe0f}";
        assert_eq!(printable(family), family);
    }

    #[test]
    fn an_engine_that_cannot_be_stopped_holds_nobody_up() {
        let mut fake = Fake {
            app: "editor",
            ready: true,
            typed: vec![],
            clipboard: String::new(),
        };
        // Kept open, as by an engine that is still working after its time was up.
        let (_updates, rx) = mpsc::unbounded_channel();
        let (full_tx, full_rx) = oneshot::channel();
        full_tx.send(None).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let app = Some("editor".into());
            let never = AtomicBool::new(false);
            let typed = type_text(&mut fake, app, rx, full_rx, &never, true, None);
            let _ = done.send(typed.any);
        });
        assert_eq!(finished.recv_timeout(Duration::from_secs(5)), Ok(false));
    }

    /// Two dictations started in one app; the user leaves while the first is still being typed.
    #[test]
    fn a_waiting_dictation_keeps_the_app_it_started_in() {
        let mut fake = Fake {
            app: "editor",
            ready: true,
            typed: vec![],
            clipboard: String::new(),
        };
        let (_, rx) = mpsc::unbounded_channel();
        let (full_tx, full_rx) = oneshot::channel();
        full_tx.send(Some("second".into())).unwrap();
        // `editor` has the focus by the time the typist is free.
        let started_in = Some("mail".into());
        let typed = type_text(
            &mut fake,
            started_in,
            rx,
            full_rx,
            &AtomicBool::new(false),
            false,
            None,
        );
        assert!(fake.typed.is_empty());
        assert_eq!(fake.clipboard, "second");
        assert!(typed.problem.unwrap().contains("another app"));
    }

    fn dictation(trouble: mpsc::UnboundedReceiver<Option<String>>, confirmed: bool) -> Dictation {
        Dictation {
            number: 1,
            mode: Mode::Direct,
            started: Instant::now(),
            recorder: tokio::spawn(async { Err(anyhow!("no microphone found")) }),
            // A microphone that hangs never closes its channel.
            recording: tokio::spawn(std::future::pending()),
            engine_audio: None,
            trouble: Some(trouble),
            work: confirmed.then(|| Work {
                engine: tokio::spawn(std::future::pending()),
                typed: oneshot::channel().1,
                full_text: oneshot::channel().0,
                cancelled: Arc::default(),
            }),
        }
    }

    #[tokio::test]
    async fn a_lost_microphone_is_reported_once_and_only_in_a_real_dictation() {
        let wait = Duration::from_millis(50);
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(Some("lost".to_string())).unwrap();
        tx.send(Some("lost".to_string())).unwrap();
        // A press that may still be a shortcut.
        let mut active = Some(dictation(rx, false));
        let told = tokio::time::timeout(wait, microphone_trouble(&mut active)).await;
        assert!(told.is_err());

        let rx = active.unwrap().trouble.unwrap();
        let mut active = Some(dictation(rx, true));
        let told = tokio::time::timeout(wait, microphone_trouble(&mut active)).await;
        assert_eq!(told.unwrap().as_deref(), Some("lost"));
        let told = tokio::time::timeout(wait, microphone_trouble(&mut active)).await;
        assert!(told.is_err());
    }

    #[tokio::test]
    async fn a_microphone_that_does_not_open_fails_at_once() {
        let d = dictation(mpsc::unbounded_channel().1, true);
        let history = Mutex::default();
        let config = Config::default();
        let work = finish(&config, d.mode, d.recorder, d.recording, d.work, &history);
        let result = tokio::time::timeout(Duration::from_secs(5), work).await;
        let error = format!("{:#}", result.unwrap().unwrap_err());
        assert_eq!(error, "cannot record: no microphone found");
    }

    #[test]
    fn the_hotkey_works_again_after_the_microphone_ended_a_dictation() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut a = Arbiter::default();
        a.on_key(Mode::Direct, KeyEdge::TriggerDown, at(0));
        a.on_time(at(200));
        a.sync(false, Mode::Direct);
        a.release_if_idle(false);
        // The key is still down and is let go later.
        assert_eq!(a.on_key(Mode::Direct, KeyEdge::TriggerUp, at(900)), None);
        a.release_if_idle(false);
        assert_eq!(
            a.on_key(Mode::Direct, KeyEdge::TriggerDown, at(1500)),
            Some((Mode::Direct, Command::Prepare))
        );
    }

    #[test]
    fn copying_gives_up_while_a_dictation_goes_on() {
        let typist = Mutex::new(());
        let busy = typist.lock().unwrap();
        assert!(lock_within(&typist, Duration::from_millis(50)).is_none());
        drop(busy);
        assert!(lock_within(&typist, Duration::ZERO).is_some());
    }

    #[tokio::test]
    async fn a_crashed_engine_is_an_ordinary_failure_without_its_message() {
        let crashed = tokio::spawn(async { panic!("dictated text") }).await;
        let error = engine_answer(crashed).unwrap_err().to_string();
        assert_eq!(error, "the engine stopped unexpectedly");
    }
}

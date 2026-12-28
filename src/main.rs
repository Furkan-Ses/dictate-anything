use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use dictate_anything::config::{self, COMMAND, Config, EngineKind, Hotkey, KeyTarget};
use dictate_anything::engine::{self, models};
use dictate_anything::ipc::{self, Request};
use dictate_anything::overlay::{Overlay, Status};
use dictate_anything::platform::{self, Check};
use dictate_anything::replace::Replacer;
use dictate_anything::{audio, cleanup, session};

/// Like the standard one, but a reader that has gone, as in `dictate doctor | head`, is no error.
macro_rules! println {
    ($($text:tt)*) => {
        $crate::print_line(format_args!($($text)*))
    };
}

mod settings;

fn print_line(text: std::fmt::Arguments) {
    if let Err(e) = writeln!(std::io::stdout(), "{text}")
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        panic!("failed printing to stdout: {e}");
    }
}

/// Push-to-talk voice dictation: hold a key, speak, and the text appears at your cursor.
#[derive(Parser)]
#[command(name = COMMAND, version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Choose an engine, download what it needs and start at login. Safe to run again.
    Setup(Setup),
    /// Check everything dictation needs and say how to fix what is missing.
    Doctor {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Run in the foreground (this is what starts at login).
    Run,
    /// Start or finish a hands-free dictation. Bind it to any desktop shortcut.
    Toggle,
    /// Start a hands-free dictation.
    Start,
    /// Finish the dictation and type the text.
    Stop,
    /// Throw the current dictation away.
    Cancel,
    /// Say whether the program is idle or recording.
    Status,
    /// Copy a recent dictation to the clipboard (1 is the newest, up to 10).
    Last {
        /// Which recent dictation to copy (1 to 10).
        #[arg(default_value_t = 1)]
        number: usize,
    },
    /// Manage word and phrase replacements.
    Replace {
        /// Text as heard by the engine.
        from: Option<String>,
        /// Text to type instead.
        to: Option<String>,
        /// Remove this replacement.
        #[arg(long, conflicts_with = "to")]
        remove: bool,
    },
    /// Turn a 16-bit WAV file into text.
    Transcribe {
        #[arg(required_unless_present = "last")]
        file: Option<PathBuf>,
        /// Use the last dictation that failed.
        #[arg(long, conflicts_with = "file")]
        last: bool,
        #[arg(long)]
        engine: Option<EngineKind>,
        /// Use another model of that engine, this time only.
        #[arg(long)]
        model: Option<String>,
    },
    /// Store or remove an API key.
    Key {
        #[command(subcommand)]
        action: KeyAction,
    },
    /// Open the settings page in your browser.
    Settings {
        /// Only print the address.
        #[arg(long)]
        no_browser: bool,
    },
    /// Read or change settings.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Show the key to hold with suggestions, or choose another.
    Hotkey {
        /// One key or a combination, for example `f9` or `ctrl+super`.
        keys: Option<String>,
    },
    /// Manage offline models.
    Models {
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Start at login, or stop doing so.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Show every state of the recording indicator, without a microphone.
    Demo,
}

#[derive(Args)]
struct Setup {
    /// Speech engine. Keeps the current one if left out.
    #[arg(long)]
    engine: Option<EngineKind>,
    /// Languages you speak, for example `en` or `en,tr`.
    #[arg(long, value_delimiter = ',')]
    language: Vec<String>,
    /// Key or combination to hold, for example `right_ctrl` or `ctrl+super`.
    #[arg(long)]
    hotkey: Option<String>,
    /// Do not start at login.
    #[arg(long)]
    no_service: bool,
}

#[derive(Subcommand)]
enum KeyAction {
    /// Read the key from standard input, so it never shows up in the shell history.
    Set {
        target: KeyTarget,
    },
    Remove {
        target: KeyTarget,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print all settings.
    Show,
    /// Change one setting, for example: config set languages en,tr
    Set { name: String, value: String },
    /// Print where the settings file is.
    Path,
}

#[derive(Subcommand)]
enum ModelAction {
    List {
        #[arg(long)]
        json: bool,
    },
    /// Download a model; without a name, the one that fits your languages.
    Download {
        name: Option<String>,
    },
    Remove {
        name: String,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    Install,
    Uninstall,
}

/// Wire-level transport crates log raw headers (including API keys) and WebSocket payloads
/// (spoken text, vocabulary, audio) at debug/trace even when headers are marked sensitive.
const QUIET_WIRE: &[&str] = &[
    "tungstenite",
    "tokio_tungstenite",
    "h2",
    "hyper",
    "hyper_util",
    "reqwest",
];

fn log_filter(spec: Option<&str>) -> tracing_subscriber::EnvFilter {
    let cleaned = spec
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|part| {
                    if part.is_empty() {
                        return false;
                    }
                    let target = part.split_once('=').map_or(*part, |(t, _)| t).trim();
                    !QUIET_WIRE.iter().any(|&w| {
                        target == w
                            || target
                                .strip_prefix(w)
                                .is_some_and(|rest| rest.starts_with("::"))
                    })
                })
                .collect::<Vec<_>>()
                .join(",")
        })
        .filter(|s| !s.is_empty());
    let mut filter = cleaned
        .as_deref()
        .and_then(|s| tracing_subscriber::EnvFilter::try_new(s).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new("warn,dictate_anything=info"));
    for target in QUIET_WIRE {
        if let Ok(directive) = format!("{target}=warn").parse() {
            filter = filter.add_directive(directive);
        }
    }
    filter
}

/// Prevents crashes from dumping in-memory API keys, recordings or clipboard contents to disk.
#[cfg(unix)]
fn disable_core_dumps() {
    #[repr(C)]
    struct Rlimit {
        cur: u64,
        max: u64,
    }
    const RLIMIT_CORE: i32 = 4;
    unsafe extern "C" {
        fn setrlimit(resource: i32, rlim: *const Rlimit) -> i32;
    }
    let zero = Rlimit { cur: 0, max: 0 };
    // SAFETY: `zero` is a valid `rlimit` struct for the duration of the call.
    unsafe {
        setrlimit(RLIMIT_CORE, &zero);
    }
    #[cfg(target_os = "linux")]
    {
        const PR_SET_DUMPABLE: i32 = 4;
        unsafe extern "C" {
            fn prctl(
                option: i32,
                arg2: std::ffi::c_ulong,
                arg3: std::ffi::c_ulong,
                arg4: std::ffi::c_ulong,
                arg5: std::ffi::c_ulong,
            ) -> i32;
        }
        // SAFETY: PR_SET_DUMPABLE with 0 disables core dumps and non-root ptrace attachment.
        unsafe {
            prctl(PR_SET_DUMPABLE, 0, 0, 0, 0);
        }
    }
}

#[cfg(not(unix))]
fn disable_core_dumps() {}

fn main() -> ExitCode {
    disable_core_dumps();
    let filter = log_filter(std::env::var("RUST_LOG").ok().as_deref());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    match execute(Cli::parse().command) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn execute(command: Command) -> Result<ExitCode> {
    match command {
        // These two need the main thread for the indicator.
        Command::Run => session::run(Config::load()?)?,
        Command::Demo => demo()?,
        other => {
            return tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?
                .block_on(execute_async(other));
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn execute_async(command: Command) -> Result<ExitCode> {
    match command {
        Command::Setup(options) => return setup(options).await,
        Command::Doctor { json } => return report(&checks(&Config::load()?).await, json),
        Command::Toggle => println!("{}", ipc::send(Request::Toggle).await?),
        Command::Start => println!("{}", ipc::send(Request::Start).await?),
        Command::Stop => println!("{}", ipc::send(Request::Stop).await?),
        Command::Cancel => println!("{}", ipc::send(Request::Cancel).await?),
        Command::Status => println!("{}", ipc::send(Request::Status).await?),
        Command::Last { number } => {
            if !(1..=session::HISTORY_LIMIT).contains(&number) {
                bail!(
                    "give a number from 1 to {} (1 is the newest)",
                    session::HISTORY_LIMIT
                );
            }
            let reply = ipc::send(Request::Last(number)).await?;
            if let Some(err) = reply.strip_prefix("error: ") {
                bail!("{err}");
            }
            println!("{reply}");
        }
        Command::Replace { from, to, remove } => manage_replace(from, to, remove).await?,
        Command::Transcribe {
            file,
            engine,
            model,
            ..
        } => {
            let mut config = Config::load()?;
            let path = file.unwrap_or_else(session::last_failed_path);
            let bytes =
                std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            let samples = audio::read_wav(&bytes)?;
            let engine = engine.unwrap_or(config.engine);
            if let Some(model) = model {
                config.set(&format!("{}.model", engine.name()), &model)?;
            }
            let raw = session::transcribe_recording(engine, &config, samples).await?;
            let text = Replacer::from_config(&config).replace_all(raw.trim());
            println!("{}", session::printable(&text).trim());
        }
        Command::Key {
            action: KeyAction::Set { target },
        } => {
            config::store_key(target, &read_key(target)?)?;
            println!("Stored.");
            println!("{}", verify_key(target).await?);
        }
        Command::Key {
            action: KeyAction::Remove { target },
        } => {
            let found = config::remove_key(target)?;
            println!(
                "{}",
                if found {
                    "Removed."
                } else {
                    "There was no key."
                }
            );
        }
        Command::Settings { no_browser } => settings::run(!no_browser).await?,
        Command::Config { action } => match action {
            ConfigAction::Show => {
                println!("{}", toml::to_string_pretty(&Config::load()?)?.trim_end())
            }
            ConfigAction::Path => println!("{}", config::config_path().display()),
            ConfigAction::Set { name, value } => {
                let mut config = Config::load()?;
                config.set(&name, &value)?;
                models::check_language(&config)?;
                if name == "hotkey" {
                    config.hotkey.usable_here()?;
                } else if name == "cleanup.hotkey"
                    && let Some(cleanup) = config.cleanup.hotkey
                {
                    cleanup.usable_here()?;
                }
                config.save()?;
                println!("Saved. Restart to apply: {COMMAND} service install");
            }
        },
        Command::Hotkey { keys: None } => show_hotkeys(&Config::load()?),
        Command::Hotkey { keys: Some(keys) } => choose_hotkey(&keys).await?,
        Command::Models { action } => manage_models(action).await?,
        Command::Service {
            action: ServiceAction::Install,
        } => {
            platform::install_service()?;
            println!("Running now and after every login.");
        }
        Command::Service {
            action: ServiceAction::Uninstall,
        } => {
            platform::uninstall_service()?;
            println!("Stopped and removed from login.");
        }
        Command::Run | Command::Demo => unreachable!("handled on the main thread"),
    }
    Ok(ExitCode::SUCCESS)
}

/// The two questions of a first setup by hand: languages and engine. Enter takes the default.
fn ask(config: &mut Config, input: &mut impl BufRead, out: &mut impl Write) -> Result<()> {
    let mut answer = |question: &str| -> Result<String> {
        write!(out, "{question}")?;
        out.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            bail!("setup was not finished. Run it again: {COMMAND} setup");
        }
        Ok(line.trim().to_lowercase())
    };
    loop {
        let languages = answer(
            "\n1/2  Which languages do you speak? Two letters each, for example en or en,tr [en]: ",
        )?;
        let languages = if languages.is_empty() {
            "en"
        } else {
            &languages
        };
        match config.set("languages", languages) {
            Ok(()) if !config.languages.is_empty() => break,
            Ok(()) => {}
            Err(e) => println!("{e:#}"),
        }
    }
    let megabytes = models::choose(config)?.download_mb;
    let question = format!(
        "\n2/2  What should turn your speech into text?\n\
         \x20 1  This computer. Free, no account, your voice stays here. Downloads {megabytes} MB.\n\
         \x20 2  ElevenLabs. Words appear as you say them. Needs your own API key, and your voice\n\
         \x20    is sent to them. There is a free plan, not for commercial use.\n\
         \x20 3  Soniox. The same, paid.\n\
         Choose 1, 2 or 3 [1]: "
    );
    config.engine = loop {
        match answer(&question)?.as_str() {
            "" | "1" => break EngineKind::Local,
            "2" => break EngineKind::ElevenLabs,
            "3" => break EngineKind::Soniox,
            _ => println!("Please type 1, 2 or 3."),
        }
    };
    if config.engine != EngineKind::Local && config::api_key(config.engine).is_err() {
        println!(
            "\nCreate a key: {}",
            if config.engine == EngineKind::Soniox {
                "https://console.soniox.com"
            } else {
                "https://elevenlabs.io/app/developers/api-keys (allow only Speech to Text)"
            }
        );
    }
    Ok(())
}

/// False for what `setup --no-service` leaves undone on purpose, under its name on each system.
fn is_not_about_service(check: &Check) -> bool {
    !["running", "start at login", "service", "autostart"].contains(&check.name)
}

async fn setup(options: Setup) -> Result<ExitCode> {
    let mut config = Config::load()?;
    let first_by_hand = options.engine.is_none()
        && options.language.is_empty()
        && !config::config_path().exists()
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal();
    if first_by_hand {
        ask(
            &mut config,
            &mut std::io::stdin().lock(),
            &mut std::io::stdout(),
        )?;
    }
    if let Some(engine) = options.engine {
        config.engine = engine;
    }
    if !options.language.is_empty() {
        config.set("languages", &options.language.join(","))?;
    }
    if let Some(key) = &options.hotkey {
        config.hotkey = parse_hotkey(key)?;
        config.validate_hotkeys()?;
    }
    models::check_language(&config)?;
    if config.engine.key_variable().is_some() && config::api_key(config.engine).is_err() {
        if !std::io::stdin().is_terminal() {
            bail!(
                "no API key for {0}. Run first: {COMMAND} key set {0}",
                config.engine.name()
            );
        }
        config::store_api_key(config.engine, &read_key(config.engine.into())?)?;
    }
    config.save()?;
    if config.engine == EngineKind::Local || config.fallback == Some(EngineKind::Local) {
        fetch(models::choose(&config)?).await?;
    }
    if !options.no_service {
        platform::install_service()?;
        wait_until_running().await;
    }
    let mut checks = checks(&config).await;
    if options.no_service {
        checks.retain(is_not_about_service);
    }
    let code = report(&checks, false)?;
    if code == ExitCode::SUCCESS && options.no_service {
        println!("\nStart it with: {COMMAND} run");
    } else if code == ExitCode::SUCCESS {
        println!(
            "\nHold {} and speak. Tap it twice for hands-free, once more to finish.\n\
             Change anything later: {COMMAND} settings",
            config.hotkey
        );
    }
    Ok(code)
}

/// The new process needs a moment before it answers.
async fn wait_until_running() {
    for _ in 0..50 {
        if ipc::send(Request::Status).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Keys that neither the system nor the desktop already uses on their own.
const SUGGESTIONS: &[(&str, &str)] = if cfg!(target_os = "macos") {
    &[
        (
            "right_option",
            "the default; one key, text appears while you speak",
        ),
        (
            "right_cmd",
            "one key under the right thumb; text appears when you let go",
        ),
        (
            "ctrl+cmd",
            "hard to press by accident; text appears when you let go",
        ),
    ]
} else if cfg!(windows) {
    &[
        ("right_ctrl", "the default; text appears when you let go"),
        (
            "ctrl+win",
            "works on keyboards without a right Ctrl; text appears when you let go",
        ),
        (
            "f9",
            "text appears while you speak; the focused app does not see the key",
        ),
    ]
} else {
    &[
        ("right_ctrl", "the default; text appears when you let go"),
        (
            "pause",
            "text appears while you speak; the focused app sees the key too",
        ),
        (
            "scroll_lock",
            "text appears while you speak; the focused app sees the key too",
        ),
        (
            "f9",
            "text appears while you speak; some apps use F9 themselves",
        ),
        (
            "ctrl+super",
            "works on keyboards without a right Ctrl; text appears when you let go",
        ),
    ]
};

fn parse_hotkey(keys: &str) -> Result<Hotkey> {
    let hotkey: Hotkey = keys.parse()?;
    hotkey.usable_here()?;
    Ok(hotkey)
}

fn show_hotkeys(config: &Config) {
    println!(
        "You hold: {}\n\nSuggestions for this system:",
        config.hotkey
    );
    for (keys, reason) in SUGGESTIONS {
        println!("  {keys:<13} {reason}");
    }
    println!(
        "\nChoose one, or any other key or combination: {COMMAND} hotkey <keys>\n\
         Join up to four with +, for example ctrl+alt+space."
    );
}

/// Restarts the background service if it is currently running. Returns true if restarted. A copy
/// started by hand is left alone: installing the service for it would also start it at every login.
async fn restart_if_running(what: &str) -> Result<bool> {
    if ipc::send(Request::Status).await.is_ok() {
        if !tokio::task::block_in_place(platform::service_active) {
            bail!(
                "{what} is saved, but the running copy was started by hand and still has the old \
                 settings. Stop it (Ctrl+C in its terminal) and start it again: {COMMAND} run"
            );
        }
        tokio::task::block_in_place(platform::install_service)
            .with_context(|| format!("{what} is saved, but the program could not be restarted"))?;
        wait_until_running().await;
        Ok(true)
    } else {
        Ok(false)
    }
}

async fn choose_hotkey(keys: &str) -> Result<()> {
    let mut config = Config::load()?;
    config.hotkey = parse_hotkey(keys)?;
    config.validate_hotkeys()?;
    config.save()?;
    let hotkey = config.hotkey;
    if restart_if_running(&hotkey.to_string()).await? {
        println!("Saved. Hold {hotkey} and speak; tap it twice for hands-free.");
    } else {
        println!(
            "Saved. Start the program with `{COMMAND} service install`, then hold {hotkey} and speak."
        );
    }
    Ok(())
}

async fn manage_replace(from: Option<String>, to: Option<String>, remove: bool) -> Result<()> {
    let mut config = Config::load()?;
    match (from, to, remove) {
        (None, None, false) => {
            if config.replacements.is_empty() {
                println!(
                    "No replacements set. Add one with: {COMMAND} replace \"cloud code\" \"Claude Code\""
                );
            } else {
                for (from, to) in &config.replacements {
                    println!("{from} -> {to}");
                }
            }
            Ok(())
        }
        (None, _, true) => {
            bail!("name the replacement to remove: {COMMAND} replace \"<from>\" --remove")
        }
        (Some(from), None, false) => {
            bail!(
                "missing replacement text for '{from}'. Use: {COMMAND} replace \"{from}\" \"<to>\" \
                 or {COMMAND} replace \"{from}\" --remove"
            )
        }
        (Some(from), None, true) => {
            let trimmed = from.trim();
            let removed = config.replacements.remove(trimmed).is_some()
                || config
                    .replacements
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(trimmed))
                    .cloned()
                    .and_then(|k| config.replacements.remove(&k))
                    .is_some();
            if !removed {
                println!("There was no replacement for \"{trimmed}\".");
                return Ok(());
            }
            config.save()?;
            if restart_if_running("Replacement removal").await? {
                println!("Removed \"{trimmed}\" and restarted.");
            } else {
                println!("Removed \"{trimmed}\".");
            }
            Ok(())
        }
        (Some(from), Some(to), false) => {
            let trimmed = from.trim();
            if trimmed.is_empty() {
                bail!("the heard text cannot be empty. Use: {COMMAND} replace \"<from>\" \"<to>\"");
            }
            config.replacements.insert(trimmed.to_string(), to.clone());
            config.save()?;
            if restart_if_running("Replacement").await? {
                println!("Saved \"{trimmed}\" -> \"{to}\" and restarted.");
            } else {
                println!("Saved \"{trimmed}\" -> \"{to}\".");
            }
            Ok(())
        }
        (None, Some(_), _) | (_, Some(_), true) => {
            unreachable!("clap rejects <to> without <from> or with --remove")
        }
    }
}

/// Asks the service whether the stored key works.
async fn verify_key(target: KeyTarget) -> Result<String> {
    let config = Config::load()?;
    match target {
        KeyTarget::ElevenLabs => engine::verify(EngineKind::ElevenLabs, &config).await,
        KeyTarget::Soniox => engine::verify(EngineKind::Soniox, &config).await,
        KeyTarget::OpenAi => engine::verify(EngineKind::OpenAi, &config).await,
        KeyTarget::Local => unreachable!("local has no key"),
        KeyTarget::Cleanup if config.cleanup.url().is_some() => cleanup::verify(&config).await,
        KeyTarget::Cleanup => Ok("Set cleanup.url and cleanup.model to enable clean-up.".into()),
    }
}

fn read_key(target: KeyTarget) -> Result<String> {
    if std::io::stdin().is_terminal() {
        let prompt = format!(
            "Paste your {} API key and press Enter (it stays hidden): ",
            target.name()
        );
        return Ok(rpassword::prompt_password(prompt)?);
    }
    let mut key = String::new();
    std::io::stdin().take(4096).read_to_string(&mut key)?;
    Ok(key)
}

async fn checks(config: &Config) -> Vec<Check> {
    let mut all = Vec::new();
    all.push(match engine::verify(config.engine, config).await {
        Ok(detail) => Check::ok("engine", format!("{}: {detail}", config.engine.name())),
        Err(e) => {
            let fix = match config.engine {
                EngineKind::Local if models::check_language(config).is_err() => {
                    format!("{COMMAND} config set languages <code>")
                }
                EngineKind::Local => format!("{COMMAND} models download"),
                other => format!("{COMMAND} key set {}", other.name()),
            };
            Check::failed("engine", format!("{}: {e:#}", config.engine.name()), fix)
        }
    });
    all.push(
        match tokio::task::block_in_place(|| audio::microphones(config.microphone.as_deref())) {
            Ok((current, others)) if others.len() > 1 => Check::ok(
                "microphone",
                format!(
                    "{current} (also: {})",
                    others
                        .iter()
                        .filter(|o| **o != current)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
            Ok((current, _)) => Check::ok("microphone", current),
            Err(e) => Check::failed(
                "microphone",
                format!("{e:#}"),
                match &config.microphone {
                    Some(_) => format!("{COMMAND} config set microphone none"),
                    None => "connect a microphone and allow apps to use it in the system settings"
                        .into(),
                },
            ),
        },
    );
    all.extend(tokio::task::block_in_place(|| platform::checks(config)));
    if config.cleanup.any_set() {
        all.push(cleanup_check(config).await);
    }
    all.push(match ipc::send(Request::Status).await {
        Ok(state) => Check::ok("running", state),
        Err(_) => Check::failed(
            "running",
            "not running",
            format!("{COMMAND} service install"),
        ),
    });
    all
}

async fn cleanup_check(config: &Config) -> Check {
    let missing = config.cleanup.missing();
    if !missing.is_empty() {
        let fixes: Vec<String> = missing
            .iter()
            .map(|field| format!("{COMMAND} config set {field} <value>"))
            .collect();
        return Check::failed(
            "cleanup",
            format!("partly configured; missing {}", missing.join(", ")),
            fixes.join("; "),
        );
    }
    if let Err(e) = config.validate_hotkeys() {
        return Check::failed(
            "cleanup",
            format!("{e:#}"),
            format!("{COMMAND} config set cleanup.hotkey <keys>"),
        );
    }
    if let Some(hotkey) = config.cleanup.hotkey
        && let Err(e) = hotkey.usable_here()
    {
        return Check::failed(
            "cleanup",
            format!("{e:#}"),
            format!("{COMMAND} config set cleanup.hotkey <keys>"),
        );
    }
    match cleanup::verify(config).await {
        Ok(detail) => Check::ok(
            "cleanup",
            format!(
                "{} -> {} ({detail})",
                config.cleanup.hotkey.unwrap(),
                config.cleanup.model().unwrap_or_default()
            ),
        ),
        Err(e) => {
            let msg = format!("{e:#}");
            let fix = if msg.contains("key set cleanup") {
                format!("{COMMAND} key set cleanup")
            } else {
                format!("{COMMAND} config set cleanup.url <url>")
            };
            Check::failed("cleanup", msg, fix)
        }
    }
}

fn report(checks: &[Check], json: bool) -> Result<ExitCode> {
    let ok = checks.iter().all(|c| c.ok);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "ok": ok, "checks": checks }))?
        );
    } else {
        for (i, c) in checks.iter().enumerate() {
            println!(
                "{} {:<12} {}",
                if c.ok { "ok  " } else { "FAIL" },
                c.name,
                c.detail
            );
            if let Some(fix) = &c.fix {
                // One command often fixes several checks, and it can be long.
                match checks[..i].iter().find(|b| b.fix.as_ref() == Some(fix)) {
                    Some(before) => println!("     fix:         same as {}", before.name),
                    None => println!("     fix:         {fix}"),
                }
            }
        }
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn find_model(name: &str) -> Result<&'static models::Model> {
    models::MODELS
        .iter()
        .find(|m| m.name == name)
        .with_context(|| format!("no model named '{name}'. See: {COMMAND} models list"))
}

async fn manage_models(action: ModelAction) -> Result<()> {
    match action {
        ModelAction::List { json: true } => {
            println!("{}", serde_json::to_string_pretty(models::MODELS)?);
        }
        ModelAction::List { json: false } => {
            for m in models::MODELS {
                let state = if models::is_installed(m) {
                    "installed"
                } else {
                    ""
                };
                println!(
                    "{:<24} {:>5} MB  {:<10} {}",
                    m.name,
                    m.download_mb,
                    state,
                    m.languages.join(" ")
                );
            }
        }
        ModelAction::Download { name } => {
            let model = match name {
                Some(name) => find_model(&name)?,
                None => models::choose(&Config::load()?)?,
            };
            fetch(model).await?;
        }
        ModelAction::Remove { name } => models::remove(find_model(&name)?)?,
    }
    Ok(())
}

async fn fetch(model: &models::Model) -> Result<()> {
    if models::is_installed(model) {
        println!("Model {} is ready.", model.name);
        return Ok(());
    }
    println!(
        "Downloading {} ({} MB, {})",
        model.name, model.download_mb, model.licence
    );
    let mut shown = 0;
    models::download(model, |done, total| {
        let percent = done * 100 / total.max(1);
        if percent >= shown + 10 {
            shown = percent - percent % 10;
            println!("{shown}%");
        }
    })
    .await?;
    println!("Model {} is ready.", model.name);
    Ok(())
}

fn demo() -> Result<()> {
    let config = Config::load()?;
    let overlay = Overlay::default();
    let remote = overlay.clone();
    std::thread::spawn(move || {
        for (status, seconds) in [
            (Status::Listening, 4.0),
            (Status::HandsFree, 4.0),
            (Status::Working, 2.0),
            (Status::Done, 1.2),
            (Status::Listening, 1.2),
            (Status::Failed, 2.2),
        ] {
            remote.set(status);
            for i in 0..(seconds * 50.0) as u32 {
                let t = i as f32 / 50.0;
                remote
                    .level
                    .set((t * 11.0).sin().max(0.0) * (0.6 + 0.4 * (t * 2.3).sin()));
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        remote.quit();
    });
    let reduced = config
        .overlay
        .reduced_motion
        .unwrap_or_else(platform::reduced_motion);
    overlay.run(true, config.overlay.scale, reduced);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_setup_takes_two_answers() {
        let run = |typed: &str| {
            let mut config = Config::default();
            ask(&mut config, &mut typed.as_bytes(), &mut Vec::new())
                .map(|()| (config.languages.join(","), config.engine))
        };
        assert_eq!(run("\n\n").unwrap(), ("en".into(), EngineKind::Local));
        assert_eq!(
            run("tr, EN\n2\n").unwrap(),
            ("tr,en".into(), EngineKind::ElevenLabs)
        );
        assert_eq!(run("de\n3\n").unwrap(), ("de".into(), EngineKind::Soniox));
        // A wrong answer is asked again; no answer at all changes nothing.
        assert_eq!(
            run("turkish please\nnone\ntr\n7\n1\n").unwrap(),
            ("tr".into(), EngineKind::Local)
        );
        assert!(run("tr\n").is_err());
    }

    #[test]
    fn setup_without_the_service_does_not_ask_for_it() {
        let mut all = ["engine", "typing", "start at login", "running"]
            .map(|name| Check::failed(name, "", ""))
            .to_vec();
        all.retain(is_not_about_service);
        let left: Vec<_> = all.iter().map(|c| c.name).collect();
        assert_eq!(left, ["engine", "typing"]);
    }

    #[test]
    fn every_suggestion_can_be_chosen() {
        for (keys, _) in SUGGESTIONS {
            // Shown under the same name afterwards.
            assert_eq!(parse_hotkey(keys).unwrap().to_string(), *keys);
        }
    }

    #[test]
    fn log_filter_blocks_wire_crate_trace_even_when_requested() {
        for spec in [
            "trace",
            "debug",
            "tungstenite=trace",
            "tungstenite::handshake::client=trace,dictate_anything=debug",
            "reqwest=trace,h2::codec=trace",
        ] {
            let rendered = log_filter(Some(spec)).to_string();
            assert!(
                !rendered.contains("tungstenite=trace")
                    && !rendered.contains("tungstenite::handshake::client=trace")
                    && !rendered.contains("reqwest=trace")
                    && !rendered.contains("h2::codec=trace"),
                "wire trace survived for {spec:?}: {rendered}"
            );
            for target in QUIET_WIRE {
                assert!(
                    rendered.contains(&format!("{target}=warn")),
                    "{target}=warn missing for {spec:?}: {rendered}"
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn disable_core_dumps_marks_process_undumpable() {
        const PR_GET_DUMPABLE: i32 = 3;
        unsafe extern "C" {
            fn prctl(
                option: i32,
                arg2: std::ffi::c_ulong,
                arg3: std::ffi::c_ulong,
                arg4: std::ffi::c_ulong,
                arg5: std::ffi::c_ulong,
            ) -> i32;
        }
        disable_core_dumps();
        // SAFETY: PR_GET_DUMPABLE only queries the current process dumpable flag.
        let dumpable = unsafe { prctl(PR_GET_DUMPABLE, 0, 0, 0, 0) };
        assert_eq!(dumpable, 0, "process must not be dumpable");
    }

    #[tokio::test]
    async fn cleanup_doctor_check_reports_missing_parts_and_verifies_loopback() {
        let mut cfg = Config::default();
        cfg.cleanup.hotkey = Some("f9".parse().unwrap());
        let check = cleanup_check(&cfg).await;
        assert!(!check.ok);
        assert!(check.detail.contains("cleanup.url"), "{}", check.detail);
        assert!(check.detail.contains("cleanup.model"), "{}", check.detail);

        // Start a mock loopback server answering /v1/models with 200 OK.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            if let Ok((mut s, _)) = listener.accept().await {
                let _ = s.read(&mut [0u8; 4096]).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                    )
                    .await;
            }
        });
        cfg.cleanup.url = Some(url);
        cfg.cleanup.model = Some("qwen3".into());
        let check = cleanup_check(&cfg).await;
        assert!(check.ok, "{check:?}");
    }
}

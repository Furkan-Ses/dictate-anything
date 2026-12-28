use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::NonNull;
use std::sync::Once;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, Bool};
use objc2::msg_send;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFMachPort, CFNumber, CFRetained, CFRunLoop, CFString,
    CFType, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType, CGPreflightListenEventAccess,
    CGRequestListenEventAccess, CGWindowListCopyWindowInfo, CGWindowListOption,
};
use objc2_foundation::{NSRange, NSString};
use tokio::sync::mpsc::UnboundedSender;

use super::{Check, KeyEdge};
use crate::config::{COMMAND, Config, Trigger, data_dir};

const BUNDLE_ID: &str = "io.github.dictate-anything";
const BUNDLE_NAME: &str = "Dictate Anything.app";
/// Stamped on every event we post, so the key watcher can skip them.
const OWN_EVENT: i64 = 0x0064_6963_7461_7465;
/// The most UTF-16 units one keyboard event carries reliably.
const CHUNK: usize = 20;
const ESCAPE: u16 = 53;
const STATE_FILE: &str = "permissions.json";
const LOG_FILE: &str = "service.log";

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: &CFDictionary) -> u8;
    fn AXUIElementCreateSystemWide() -> *mut CFType;
    fn AXUIElementCopyAttributeValue(
        element: &CFType,
        attribute: &CFString,
        value: *mut *mut CFType,
    ) -> i32;
    fn AXUIElementGetPid(element: &CFType, pid: *mut i32) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

unsafe extern "C" {
    fn getuid() -> u32;
}

// ---- keys ----

/// The virtual key code of the trigger.
fn key_of(trigger: Trigger) -> Result<u16> {
    const F_KEYS: [u16; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    Ok(match trigger {
        Trigger::LeftCtrl => 59,
        Trigger::RightCtrl => 62,
        Trigger::LeftAlt => 58,
        Trigger::RightAlt => 61,
        Trigger::LeftSuper => 55,
        Trigger::RightSuper => 54,
        Trigger::Menu => 110,
        Trigger::F(n @ 1..=20) => F_KEYS[usize::from(n) - 1],
        other => bail!(
            "macOS cannot use {other} as a key to hold. Choose another, for example: \
             {COMMAND} config set hotkey right_option"
        ),
    })
}

/// Device-dependent modifier bits from IOKit's IOLLEvent.h.
fn modifier_bit(code: u16) -> Option<u64> {
    Some(match code {
        59 => 0x0001,
        56 => 0x0002,
        60 => 0x0004,
        55 => 0x0008,
        54 => 0x0010,
        58 => 0x0020,
        61 => 0x0040,
        62 => 0x2000,
        63 => CGEventFlags::MaskSecondaryFn.0,
        _ => return None,
    })
}

struct Keys {
    code: u16,
    held: bool,
}

impl Keys {
    fn edge(&mut self, kind: CGEventType, code: u16, flags: u64, repeat: bool) -> Option<KeyEdge> {
        let down = match kind {
            CGEventType::FlagsChanged => flags & modifier_bit(code)? != 0,
            CGEventType::KeyDown if !repeat => true,
            CGEventType::KeyUp => false,
            _ => return None,
        };
        if code == self.code {
            if down == self.held {
                return None;
            }
            self.held = down;
            return Some(if down {
                KeyEdge::TriggerDown
            } else {
                KeyEdge::TriggerUp
            });
        }
        match (down, code) {
            (false, _) => None,
            (true, ESCAPE) => Some(KeyEdge::Escape),
            (true, _) => Some(KeyEdge::OtherDown),
        }
    }
}

struct Tap {
    keys: Keys,
    send: UnboundedSender<KeyEdge>,
    port: Option<CFRetained<CFMachPort>>,
}

unsafe extern "C-unwind" fn on_event(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the Tap that lives as long as the run loop of this thread.
    let tap = unsafe { &mut *info.cast::<Tap>() };
    // SAFETY: the system hands a valid event to the callback.
    let ev = unsafe { event.as_ref() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = &tap.port {
            CGEvent::tap_enable(port, true);
        }
        // A release may have been lost while the tap was off.
        if tap.keys.held
            && !CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, tap.keys.code)
        {
            tap.keys.held = false;
            let _ = tap.send.send(KeyEdge::TriggerUp);
        }
    } else {
        let field = |f| CGEvent::integer_value_field(Some(ev), f);
        if field(CGEventField::EventSourceUserData) != OWN_EVENT {
            let code = field(CGEventField::KeyboardEventKeycode) as u16;
            let repeat = field(CGEventField::KeyboardEventAutorepeat) != 0;
            if let Some(edge) = tap
                .keys
                .edge(kind, code, CGEvent::flags(Some(ev)).0, repeat)
            {
                let _ = tap.send.send(edge);
            }
        }
    }
    event.as_ptr()
}

/// Creates the tap on the current thread's run loop and blocks in it.
fn run_tap(tap: Tap, ready: &mpsc::Sender<Result<()>>) -> Result<()> {
    let tap = Box::into_raw(Box::new(tap));
    let mask = (1u64 << CGEventType::KeyDown.0)
        | (1 << CGEventType::KeyUp.0)
        | (1 << CGEventType::FlagsChanged.0);
    // SAFETY: the callback matches the expected signature and `tap` is never freed while in use.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            mask,
            Some(on_event),
            tap.cast(),
        )
    }
    .context("macOS refused to watch the keyboard")?;
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .context("cannot watch the keyboard")?;
    let run_loop = CFRunLoop::current().context("cannot watch the keyboard")?;
    // SAFETY: reading a constant exported by CoreFoundation; `tap` is only touched by this thread.
    unsafe {
        run_loop.add_source(Some(&source), kCFRunLoopCommonModes);
        (*tap).port = Some(port);
    }
    let _ = ready.send(Ok(()));
    CFRunLoop::run();
    Ok(())
}

fn keys_allowed() -> bool {
    accessibility() && CGPreflightListenEventAccess()
}

fn accessibility() -> bool {
    // SAFETY: takes no arguments and only reads the trust state.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Shows the system's own permission dialogs, at most once per run.
fn ask_for_permissions() {
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        if !accessibility() {
            let key = CFString::from_str("AXTrustedCheckOptionPrompt");
            let options = CFDictionary::from_slices(&[&*key], &[CFBoolean::new(true)]);
            // SAFETY: a dictionary of one string key and one boolean, as documented.
            unsafe { AXIsProcessTrustedWithOptions(options.as_opaque()) };
        }
        if !CGPreflightListenEventAccess() {
            CGRequestListenEventAccess();
        }
    });
}

/// Reports the push-to-talk key from a background thread, whichever app is focused.
/// Returns once the key is being watched, or the reason why it cannot be.
pub fn watch_keys(trigger: Trigger, keys: UnboundedSender<KeyEdge>) -> Result<()> {
    let code = key_of(trigger)?;
    if installed_executable().is_ok_and(|p| is_current_exe(&p)) {
        report_state();
    }
    let (ready, result) = mpsc::channel();
    std::thread::Builder::new()
        .name("keys".into())
        .spawn(move || {
            if !keys_allowed() {
                ask_for_permissions();
                let _ = ready.send(Err(anyhow!(
                    "macOS has not allowed Accessibility and Input Monitoring yet. \
                     Run: {COMMAND} doctor"
                )));
                // The key starts working as soon as the user allows it.
                while !keys_allowed() {
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
            let tap = Tap {
                keys: Keys {
                    code,
                    held: false,
                },
                send: keys,
                port: None,
            };
            if let Err(e) = run_tap(tap, &ready) {
                tracing::error!("{e:#}");
                let _ = ready.send(Err(e));
            }
        })?;
    result
        .recv_timeout(Duration::from_secs(60))
        .context("the keyboard watcher does not answer")?
}

// ---- typing ----

/// Cuts text into pieces of at most `CHUNK` UTF-16 units without splitting a character as the
/// user sees it. Only a single character longer than that is cut, and then between code points.
fn chunks(text: &str) -> Vec<Vec<u16>> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let string = NSString::from_str(text);
    let mut out: Vec<Vec<u16>> = Vec::new();
    let mut current = Vec::new();
    let mut at = 0;
    while at < units.len() {
        let range: NSRange = string.rangeOfComposedCharacterSequenceAtIndex(at);
        let end = (range.location + range.length).clamp(at + 1, units.len());
        let cluster = &units[at..end];
        if current.len() + cluster.len() > CHUNK && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        for &unit in cluster {
            let high_surrogate = (0xD800..0xDC00).contains(&unit);
            if current.len() + if high_surrogate { 2 } else { 1 } > CHUNK {
                out.push(std::mem::take(&mut current));
            }
            current.push(unit);
        }
        at = end;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Cleared event flags keep Option and Shift out of typed text. Command and Control are waited
/// out, because apps may still read the keyboard state and treat the text as shortcuts.
fn blocks_typing(flags: CGEventFlags) -> bool {
    flags.intersects(CGEventFlags::MaskCommand | CGEventFlags::MaskControl)
}

fn focused_pid() -> Option<i32> {
    // SAFETY: plain Accessibility calls; every returned object is owned and released here.
    unsafe {
        let system = CFRetained::from_raw(NonNull::new(AXUIElementCreateSystemWide())?);
        let mut app = std::ptr::null_mut();
        let attribute = CFString::from_str("AXFocusedApplication");
        if AXUIElementCopyAttributeValue(&system, &attribute, &mut app) != 0 {
            return None;
        }
        let app = CFRetained::from_raw(NonNull::new(app)?);
        let mut pid = 0;
        (AXUIElementGetPid(&app, &mut pid) == 0).then_some(pid)
    }
}

/// The owner of the frontmost normal window. Needs no permission.
fn front_window_pid() -> Option<i32> {
    let options = CGWindowListOption::OptionOnScreenOnly
        | CGWindowListOption::ExcludeDesktopElements;
    let list = CGWindowListCopyWindowInfo(options, 0)?;
    // SAFETY: the window list is an array of dictionaries with string keys.
    let list = unsafe { CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(list) };
    let number = |window: &CFDictionary<CFString, CFType>, key: &str| {
        window
            .get(&CFString::from_str(key))?
            .downcast_ref::<CFNumber>()?
            .as_i32()
    };
    list.iter()
        .find(|w| number(w, "kCGWindowLayer") == Some(0))
        .and_then(|w| number(&w, "kCGWindowOwnerPID"))
}

/// Types into whatever has the focus. Used from one thread.
pub struct Typist;

impl Typist {
    pub fn new(_config: &Config) -> Result<Self> {
        // Permissions are checked while typing: they can be granted while the program runs.
        Ok(Self)
    }

    /// Identifies the focused app, so typing can stop when the user moves to another one.
    pub fn focused_app(&self) -> Option<String> {
        autoreleasepool(|_| focused_pid().or_else(front_window_pid)).map(|pid| pid.to_string())
    }

    /// False while a key the user holds would turn the text into shortcuts.
    pub fn ready(&mut self) -> bool {
        !blocks_typing(CGEventSource::flags_state(
            CGEventSourceStateID::CombinedSessionState,
        ))
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        if !accessibility() {
            bail!("macOS has not allowed typing (Accessibility). Run: {COMMAND} doctor");
        }
        // SAFETY: takes no arguments and only reads a flag.
        if unsafe { IsSecureEventInputEnabled() } != 0 {
            bail!(
                "a password field or a terminal with secure keyboard entry blocks typing. \
                 Leave it and try again"
            );
        }
        autoreleasepool(|_| {
            let source = CGEventSource::new(CGEventSourceStateID::Private);
            for chunk in chunks(text) {
                for down in [true, false] {
                    let event = CGEvent::new_keyboard_event(source.as_deref(), 0, down)
                        .context("cannot create a keyboard event")?;
                    CGEvent::set_flags(Some(&event), CGEventFlags(0));
                    CGEvent::set_integer_value_field(
                        Some(&event),
                        CGEventField::EventSourceUserData,
                        OWN_EVENT,
                    );
                    // SAFETY: the pointer and length describe `chunk`.
                    unsafe {
                        CGEvent::keyboard_set_unicode_string(
                            Some(&event),
                            chunk.len() as _,
                            chunk.as_ptr(),
                        );
                    }
                    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
                }
                // Some apps drop text that arrives faster than they read it.
                std::thread::sleep(Duration::from_millis(4));
            }
            Ok(())
        })
    }

    /// Called once after the last text of a dictation: puts back anything that was borrowed.
    pub fn finish(&mut self) {}

    /// Leaves text on the clipboard when it could not be typed.
    pub fn copy(&mut self, text: &str) -> Result<()> {
        autoreleasepool(|_| {
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            // SAFETY: reading a constant exported by AppKit.
            let kind = unsafe { NSPasteboardTypeString };
            if !board.setString_forType(&NSString::from_str(text), kind) {
                bail!("the clipboard did not accept the text");
            }
            Ok(())
        })
    }
}

// ---- checks ----

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct Permissions {
    accessibility: bool,
    input_monitoring: bool,
    /// AVAuthorizationStatus: 0 not asked, 1 restricted, 2 denied, 3 allowed.
    microphone: isize,
}

fn capture_device() -> Option<&'static AnyClass> {
    AnyClass::get(c"AVCaptureDevice")
}

fn permissions() -> Permissions {
    let microphone = capture_device().map_or(0, |class| {
        // SAFETY: a class method taking a media type and returning an NSInteger.
        unsafe { msg_send![class, authorizationStatusForMediaType: AVMediaTypeAudio] }
    });
    Permissions {
        accessibility: accessibility(),
        input_monitoring: CGPreflightListenEventAccess(),
        microphone,
    }
}

fn ask_for_microphone() {
    let Some(class) = capture_device() else {
        return;
    };
    let done = RcBlock::new(|_allowed: Bool| {});
    // SAFETY: a class method taking a media type and a block with one boolean.
    let _: () = unsafe {
        msg_send![class, requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*done]
    };
}

/// Run by the installed app: only it can say what it is allowed to do.
fn report_state() {
    let spawned = std::thread::Builder::new()
        .name("permissions".into())
        .spawn(|| {
            if permissions().microphone == 0 {
                ask_for_microphone();
            }
            let path = data_dir().join(STATE_FILE);
            let _ = std::fs::create_dir_all(data_dir());
            loop {
                // Rewritten even when unchanged, so an old file shows the app is gone.
                if let Ok(json) = serde_json::to_string(&autoreleasepool(|_| permissions()))
                    && let Err(e) = std::fs::write(&path, json)
                {
                    tracing::warn!("cannot write {}: {e}", path.display());
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("cannot report permissions: {e}");
    }
}

/// The installed app's permissions, if it wrote them recently.
fn reported_state(newer_than: SystemTime) -> Option<Permissions> {
    let path = data_dir().join(STATE_FILE);
    if std::fs::metadata(&path).ok()?.modified().ok()? < newer_than {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn permission_check(name: &'static str, allowed: bool, who: &str, pane: &str, title: &str) -> Check {
    if allowed {
        return Check::ok(name, format!("allowed for {who}"));
    }
    Check::failed(
        name,
        format!("not allowed for {who}"),
        format!(
            "System Settings > Privacy & Security > {title}, switch on Dictate Anything (after an \
             update, remove it there and add it again): \
             open \"x-apple.systempreferences:com.apple.preference.security?{pane}\""
        ),
    )
}

/// What must be allowed or installed on this system.
pub fn checks(_config: &Config) -> Vec<Check> {
    let installed = installed_executable().ok().filter(|p| p.exists());
    let own = installed.as_deref().is_some_and(is_current_exe);
    let reported = (installed.is_some() && !own)
        .then(|| reported_state(SystemTime::now() - Duration::from_secs(10)))
        .flatten();
    let who = match (&installed, reported) {
        (_, Some(_)) => "the background app",
        _ if own => "the background app",
        (Some(_), None) => {
            "this terminal (the background app is not running, so its own state is unknown)"
        }
        (None, _) => "this terminal (the background app is not installed)",
    };
    let state = reported.unwrap_or_else(|| autoreleasepool(|_| permissions()));

    let mut all = vec![
        permission_check(
            "accessibility",
            state.accessibility,
            who,
            "Privacy_Accessibility",
            "Accessibility",
        ),
        permission_check(
            "input",
            state.input_monitoring,
            who,
            "Privacy_ListenEvent",
            "Input Monitoring",
        ),
        permission_check(
            "mic access",
            state.microphone == 3,
            who,
            "Privacy_Microphone",
            "Microphone",
        ),
    ];
    if state.microphone == 0 {
        all[2] = Check::failed(
            "mic access",
            format!("not asked yet for {who}"),
            format!("hold the key once and click Allow, or run: {COMMAND} service install"),
        );
    }
    all.push(match installed {
        Some(path) => Check::ok(
            "service",
            format!(
                "installed at {} (macOS may ask for permissions again after an update, because \
                 the local signature changes)",
                path.display()
            ),
        ),
        None => Check::failed(
            "service",
            "not installed",
            format!("{COMMAND} service install"),
        ),
    });
    all
}

/// True when the user asked the system for fewer animations.
pub fn reduced_motion() -> bool {
    autoreleasepool(|_| NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion())
}

/// Shows a desktop notification. Best effort.
pub fn notify(title: &str, body: &str) {
    // The texts travel as arguments, never as part of the script.
    let child = Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv"])
        .args([
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
        ])
        .args(["-e", "end run", "--", title, body])
        .spawn();
    match child {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => tracing::warn!("cannot show a notification: {e}"),
    }
}

// ---- service ----

fn home() -> Result<PathBuf> {
    dirs::home_dir().context("cannot find your home folder")
}

fn app_path() -> Result<PathBuf> {
    Ok(home()?.join("Applications").join(BUNDLE_NAME))
}

fn installed_executable() -> Result<PathBuf> {
    Ok(app_path()?.join("Contents/MacOS").join(COMMAND))
}

fn agent_path() -> Result<PathBuf> {
    Ok(home()?
        .join("Library/LaunchAgents")
        .join(format!("{BUNDLE_ID}.plist")))
}

fn is_current_exe(path: &Path) -> bool {
    match (
        std::env::current_exe().and_then(std::fs::canonicalize),
        std::fs::canonicalize(path),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn plist(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>\n{body}</dict></plist>\n"
    )
}

fn info_plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    plist(&format!(
        "<key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>\n\
         <key>CFBundleName</key><string>Dictate Anything</string>\n\
         <key>CFBundleExecutable</key><string>{COMMAND}</string>\n\
         <key>CFBundlePackageType</key><string>APPL</string>\n\
         <key>CFBundleShortVersionString</key><string>{version}</string>\n\
         <key>CFBundleVersion</key><string>{version}</string>\n\
         <key>LSMinimumSystemVersion</key><string>13.0</string>\n\
         <key>LSUIElement</key><true/>\n\
         <key>NSMicrophoneUsageDescription</key>\
         <string>Records your voice while you dictate, to turn it into text.</string>\n"
    ))
}

fn agent_plist(executable: &Path, log: &Path) -> String {
    let executable = xml(&executable.to_string_lossy());
    let log = xml(&log.to_string_lossy());
    plist(&format!(
        "<key>Label</key><string>{BUNDLE_ID}</string>\n\
         <key>ProgramArguments</key><array><string>{executable}</string><string>run</string></array>\n\
         <key>RunAtLoad</key><true/>\n\
         <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n\
         <key>LimitLoadToSessionType</key><string>Aqua</string>\n\
         <key>ProcessType</key><string>Interactive</string>\n\
         <key>StandardOutPath</key><string>{log}</string>\n\
         <key>StandardErrorPath</key><string>{log}</string>\n"
    ))
}

fn run_tool(program: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("cannot run {program}"))?;
    if !output.status.success() {
        bail!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn launchctl(args: &[&str]) -> Result<()> {
    let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
    run_tool("/bin/launchctl", &args)
}

fn domain() -> String {
    // SAFETY: getuid cannot fail.
    format!("gui/{}", unsafe { getuid() })
}

/// Stops the agent if it is loaded and waits until launchd has let go of it.
fn stop_agent() -> Result<()> {
    let target = format!("{}/{BUNDLE_ID}", domain());
    if launchctl(&["print", &target]).is_err() {
        return Ok(());
    }
    launchctl(&["bootout", &target])?;
    for _ in 0..50 {
        if launchctl(&["print", &target]).is_err() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("the old background app does not stop. Log out and in, then run this again")
}

/// Copies and signs the program, unless this very build is already in the bundle.
fn write_bundle(app: &Path) -> Result<()> {
    let source = std::env::current_exe().context("cannot find this program")?;
    let executable = installed_executable()?;
    if is_current_exe(&executable) {
        return Ok(());
    }
    let bytes = std::fs::read(&source)
        .with_context(|| format!("cannot read {}", source.display()))?;
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&(&bytes, info_plist()), &mut hasher);
    let stamp = format!("{:016x}", std::hash::Hasher::finish(&hasher));
    let stamp_path = app.join("Contents/Resources/source-stamp");
    let signed = run_tool(
        "/usr/bin/codesign",
        &["--verify".as_ref(), app.as_os_str()],
    );
    if signed.is_ok() && std::fs::read_to_string(&stamp_path).is_ok_and(|s| s == stamp) {
        return Ok(());
    }
    if app.exists() {
        std::fs::remove_dir_all(app).with_context(|| format!("cannot replace {}", app.display()))?;
    }
    std::fs::create_dir_all(app.join("Contents/MacOS"))?;
    std::fs::create_dir_all(app.join("Contents/Resources"))?;
    std::fs::write(app.join("Contents/Info.plist"), info_plist())?;
    std::fs::write(stamp_path, stamp)?;
    std::fs::copy(&source, &executable)
        .with_context(|| format!("cannot write {}", executable.display()))?;
    run_tool(
        "/usr/bin/codesign",
        &[
            "--force".as_ref(),
            "--sign".as_ref(),
            "-".as_ref(),
            "--identifier".as_ref(),
            BUNDLE_ID.as_ref(),
            app.as_os_str(),
        ],
    )
}

/// Starts the program at login and now. Running it again updates the installation.
pub fn install_service() -> Result<()> {
    let app = app_path()?;
    let agent = agent_path()?;
    stop_agent()?;
    write_bundle(&app)?;
    std::fs::create_dir_all(data_dir())?;
    if let Some(dir) = agent.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        &agent,
        agent_plist(&installed_executable()?, &data_dir().join(LOG_FILE)),
    )
    .with_context(|| format!("cannot write {}", agent.display()))?;

    let started = SystemTime::now();
    let domain = domain();
    // Undoes an earlier `launchctl disable`, which would make bootstrap fail.
    let _ = launchctl(&["enable", &format!("{domain}/{BUNDLE_ID}")]);
    launchctl(&["bootstrap", &domain, &agent.to_string_lossy()])
        .context("cannot start the background app. Are you logged in to the desktop?")?;
    launchctl(&["kickstart", &format!("{domain}/{BUNDLE_ID}")])?;
    // So a `doctor` run right after this already sees the app's own permissions.
    for _ in 0..50 {
        if reported_state(started).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Stops the program and removes what `install_service` created.
pub fn uninstall_service() -> Result<()> {
    stop_agent()?;
    let gone = |result: std::io::Result<()>, path: &Path| match result {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("cannot remove {}", path.display()))
        }
        _ => Ok(()),
    };
    for file in [
        agent_path()?,
        data_dir().join(STATE_FILE),
        data_dir().join(LOG_FILE),
    ] {
        gone(std::fs::remove_file(&file), &file)?;
    }
    let app = app_path()?;
    gone(std::fs::remove_dir_all(&app), &app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lengths(text: &str) -> Vec<usize> {
        let parts = chunks(text);
        assert_eq!(String::from_utf16(&parts.concat()).unwrap(), text);
        for part in &parts {
            assert!(String::from_utf16(part).is_ok(), "split surrogate pair");
        }
        parts.iter().map(Vec::len).collect()
    }

    #[test]
    fn chunks_keep_characters_whole() {
        assert_eq!(lengths(""), [] as [usize; 0]);
        assert_eq!(lengths(&"a".repeat(45)), [20, 20, 5]);
        // An emoji is two units and must not straddle the limit.
        assert_eq!(lengths(&format!("{}😀b", "a".repeat(19))), [19, 3]);
        // A letter with a combining accent stays together.
        assert_eq!(lengths(&format!("{}e\u{301}", "a".repeat(19))), [19, 2]);
        // A family emoji is eleven units.
        let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
        assert_eq!(lengths(&family.repeat(2)), [11, 11]);
        // One character longer than a chunk is cut between code points.
        assert_eq!(lengths(&format!("a{}", "\u{301}".repeat(30))), [20, 11]);
    }

    #[test]
    fn option_and_shift_do_not_block_typing() {
        assert!(!blocks_typing(CGEventFlags::MaskAlternate));
        assert!(!blocks_typing(CGEventFlags::MaskShift));
        assert!(blocks_typing(CGEventFlags::MaskCommand));
        assert!(blocks_typing(CGEventFlags::MaskControl));
    }

    #[test]
    fn right_option_is_told_from_left_and_never_repeats() {
        let mut keys = Keys {
            code: 61,
            held: false,
        };
        let flags = CGEventType::FlagsChanged;
        assert_eq!(keys.edge(flags, 61, 0x40, false), Some(KeyEdge::TriggerDown));
        assert_eq!(keys.edge(flags, 61, 0x40, false), None);
        assert_eq!(keys.edge(flags, 58, 0x60, false), Some(KeyEdge::OtherDown));
        assert_eq!(keys.edge(flags, 61, 0x20, false), Some(KeyEdge::TriggerUp));
        assert_eq!(keys.edge(flags, 58, 0, false), None);
        let down = CGEventType::KeyDown;
        assert_eq!(keys.edge(down, ESCAPE, 0, false), Some(KeyEdge::Escape));
        assert_eq!(keys.edge(down, 0, 0, true), None);
    }

    #[test]
    fn agent_plist_escapes_paths() {
        let text = agent_plist(Path::new("/a&b/<c>"), Path::new("/log"));
        assert!(text.contains("<string>/a&amp;b/&lt;c&gt;</string>"));
    }
}

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::*;
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Console::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::{Check, Chord, KeyEdge};
use crate::config::{APP, COMMAND, Config, Hotkey, Key};
use crate::ipc::{self, Request};

/// Marks the key events this program makes, so the hook does not react to them.
const OURS: usize = 0x6469_6374;
/// Scan code of the left Ctrl that AltGr layouts invent in front of the right Alt.
const ALTGR_CTRL: u32 = 0x21D;
/// An unassigned key code. Pressed before Win or Alt is released, it keeps Windows from opening
/// the Start menu or the window menu.
const MASK: u16 = 0xE8;
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const MICROPHONE_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

/// A key as Windows reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Raw {
    vk: u16,
    scan: u16,
    extended: bool,
}

impl Raw {
    fn input(self, up: bool) -> INPUT {
        let mut flags = KEYBD_EVENT_FLAGS(0);
        if self.extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if up {
            flags |= KEYEVENTF_KEYUP;
        }
        keyboard(VIRTUAL_KEY(self.vk), self.scan, flags)
    }

    /// Letters and digits are named by their place on the keyboard (the scan code), so the
    /// layout does not move them. Events without a scan code fall back to the key code.
    fn key(self) -> Key {
        const ROWS: [(u16, &[u8]); 3] = [
            (0x10, b"qwertyuiop"),
            (0x1E, b"asdfghjkl"),
            (0x2C, b"zxcvbnm"),
        ];
        if !self.extended && self.scan != 0 {
            if (0x02..=0x0B).contains(&self.scan) {
                return Key::Digit(((self.scan - 1) % 10) as u8);
            }
            for (first, letters) in ROWS {
                if let Some(&c) = self
                    .scan
                    .checked_sub(first)
                    .and_then(|i| letters.get(usize::from(i)))
                {
                    return Key::Letter(c);
                }
            }
        }
        let vk = VIRTUAL_KEY(self.vk);
        match vk {
            VK_LCONTROL => Key::LeftCtrl,
            VK_RCONTROL => Key::RightCtrl,
            VK_CONTROL if self.extended => Key::RightCtrl,
            VK_CONTROL => Key::LeftCtrl,
            VK_LMENU => Key::LeftAlt,
            VK_RMENU => Key::RightAlt,
            VK_MENU if self.extended => Key::RightAlt,
            VK_MENU => Key::LeftAlt,
            VK_LSHIFT => Key::LeftShift,
            VK_RSHIFT => Key::RightShift,
            // Right Shift has its own scan code and no extended flag.
            VK_SHIFT if self.scan == 0x36 => Key::RightShift,
            VK_SHIFT => Key::LeftShift,
            VK_LWIN => Key::LeftSuper,
            VK_RWIN => Key::RightSuper,
            VK_CAPITAL => Key::CapsLock,
            VK_SCROLL => Key::ScrollLock,
            // Ctrl turns Pause into Cancel.
            VK_PAUSE | VK_CANCEL => Key::Pause,
            VK_APPS => Key::Menu,
            VK_INSERT => Key::Insert,
            VK_SPACE => Key::Space,
            VK_TAB => Key::Tab,
            VK_RETURN => Key::Enter,
            VK_BACK => Key::Backspace,
            VK_DELETE => Key::Delete,
            VK_HOME => Key::Home,
            VK_END => Key::End,
            VK_PRIOR => Key::PageUp,
            VK_NEXT => Key::PageDown,
            VK_UP => Key::Up,
            VK_DOWN => Key::Down,
            VK_LEFT => Key::Left,
            VK_RIGHT => Key::Right,
            VK_ESCAPE => Key::Escape,
            _ if (VK_F1.0..=VK_F24.0).contains(&vk.0) => Key::F((vk.0 - VK_F1.0 + 1) as u8),
            _ if self.scan == 0 && (0x41..=0x5A).contains(&vk.0) => Key::Letter(vk.0 as u8 + 32),
            _ if self.scan == 0 && (0x30..=0x39).contains(&vk.0) => Key::Digit(vk.0 as u8 - 0x30),
            _ => Key::Other,
        }
    }
}

fn keyboard(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OURS,
            },
        },
    }
}

fn send_input(inputs: &[INPUT]) -> u32 {
    // SAFETY: the slice holds fully initialized keyboard inputs.
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) }
}

#[derive(Debug, PartialEq)]
enum Action {
    Pass,
    Swallow,
    /// A Win or Alt release: swallow it and send the mask key and then this release.
    Mask(Raw),
}

struct Watch {
    chord: Chord,
    /// What each key that is down was pressed as, by virtual key code.
    down: [Option<Key>; 256],
    /// The hotkey completed and a Win or Alt of that press may still be down.
    mask: bool,
    /// The key being kept from apps, which Windows therefore does not know is down.
    kept: Option<Key>,
}

impl Watch {
    fn new(hotkey: Hotkey) -> Self {
        Self {
            chord: Chord::new(hotkey),
            down: [None; 256],
            mask: false,
            kept: None,
        }
    }

    /// `is_down` says whether Windows still sees a key as held. A release can be lost on the
    /// lock screen or behind an administrator prompt.
    fn handle(
        &mut self,
        raw: Raw,
        up: bool,
        is_down: impl Fn(u16) -> bool,
        mut report: impl FnMut(KeyEdge),
    ) -> Action {
        // AltGr layouts invent a left Ctrl in front of the right Alt.
        if u32::from(raw.scan) == ALTGR_CTRL && raw.vk != VK_RMENU.0 {
            return Action::Pass;
        }
        for vk in 0..=255 {
            if let Some(key) = self.down[usize::from(vk)]
                && vk != raw.vk
                && self.kept != Some(key)
                && !is_down(vk)
            {
                self.down[usize::from(vk)] = None;
                self.chord
                    .event(key, false)
                    .into_iter()
                    .for_each(&mut report);
            }
        }
        let key = raw.key();
        let Some(slot) = self.down.get_mut(usize::from(raw.vk)) else {
            return Action::Pass;
        };
        let repeat = slot.is_some() && !up;
        *slot = (!up).then_some(key);

        let edge = self.chord.event(key, !up);
        let swallow = self.chord.swallows();
        if swallow {
            self.kept = (!up).then_some(key);
        }
        if let Some(edge) = edge.filter(|_| !repeat) {
            self.mask |= edge == KeyEdge::TriggerDown;
            report(edge);
        }
        let menu_key = |k: Key| {
            matches!(
                k,
                Key::LeftSuper | Key::RightSuper | Key::LeftAlt | Key::RightAlt
            )
        };
        let action = if swallow {
            Action::Swallow
        } else if up && self.mask && menu_key(key) {
            Action::Mask(raw)
        } else {
            Action::Pass
        };
        if !self.down.iter().flatten().any(|&k| menu_key(k)) && up {
            self.mask = false;
        }
        action
    }
}

thread_local! {
    static WATCH: RefCell<Option<(Watch, UnboundedSender<KeyEdge>)>> = const { RefCell::new(None) };
}

unsafe extern "system" fn hook(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for this hook type the system passes a pointer to KBDLLHOOKSTRUCT.
        let event = unsafe { *(data.0 as *const KBDLLHOOKSTRUCT) };
        if event.dwExtraInfo != OURS {
            let up = matches!(message.0 as u32, WM_KEYUP | WM_SYSKEYUP);
            let raw = Raw {
                vk: event.vkCode as u16,
                scan: event.scanCode as u16,
                extended: event.flags.contains(LLKHF_EXTENDED),
            };
            // The borrow ends before SendInput, which calls this function again.
            let action = WATCH.with_borrow_mut(|watch| {
                let (watch, keys) = watch.as_mut()?;
                // SAFETY: reads the key state only.
                let is_down = |vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                Some(watch.handle(raw, up, is_down, |edge| {
                    let _ = keys.send(edge);
                }))
            });
            match action {
                Some(Action::Swallow) => return LRESULT(1),
                Some(Action::Mask(release)) => {
                    let mask = Raw {
                        vk: MASK,
                        scan: 0,
                        extended: false,
                    };
                    send_input(&[mask.input(false), mask.input(true), release.input(true)]);
                    return LRESULT(1);
                }
                Some(Action::Pass) | None => {}
            }
        }
    }
    // SAFETY: forwards the arguments the system gave us.
    unsafe { CallNextHookEx(None, code, message, data) }
}

fn install_hook() -> Result<HHOOK> {
    // SAFETY: `hook` has the required signature and lives as long as the program.
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0) }
        .context("Windows refused the keyboard hook; allow dictate in your security software")
}

/// Reports the push-to-talk key from a background thread, whichever app is focused.
/// Returns once the key is being watched, or the reason why it cannot be.
pub fn watch_keys(hotkey: Hotkey, keys: UnboundedSender<KeyEdge>) -> Result<()> {
    let (installed_tx, installed) = std::sync::mpsc::channel();
    thread::Builder::new().name("keys".into()).spawn(move || {
        WATCH.set(Some((Watch::new(hotkey), keys)));
        let result = install_hook().map(drop);
        let failed = result.is_err();
        let _ = installed_tx.send(result);
        if failed {
            return;
        }
        let mut message = MSG::default();
        // SAFETY: a plain message loop; the hook is called while it waits.
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&message);
            }
        }
    })?;
    installed.recv().context("the keyboard thread stopped")??;
    close_own_console();
    Ok(())
}

/// At login Windows gives a console program its own window. Nobody reads it, so close it. A
/// console shared with a terminal stays.
fn close_own_console() {
    let mut processes = [0u32; 2];
    // SAFETY: the calls only concern this process's console and standard handles.
    unsafe {
        if GetConsoleProcessList(&mut processes) == 1 && FreeConsole().is_ok() {
            // Writing to a missing handle is silently ignored.
            for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let _ = SetStdHandle(handle, HANDLE::default());
            }
        }
    }
}

/// Identifies the focused app, so typing can stop when the user moves to another one.
pub fn focused_app() -> Option<String> {
    let (window, process) = foreground()?;
    // SAFETY: a stale window handle only makes the call return null.
    let owner = unsafe { GetAncestor(window, GA_ROOTOWNER) };
    Some(format!("{process}:{:x}", owner.0 as usize))
}

/// Types into whatever has the focus. Used from one thread.
pub struct Typist {
    /// Keys that must be up before text can be typed.
    modifiers: Vec<VIRTUAL_KEY>,
}

impl Typist {
    pub fn new(config: &Config) -> Result<Self> {
        let mut modifiers = vec![
            VK_LCONTROL,
            VK_RCONTROL,
            VK_LMENU,
            VK_RMENU,
            VK_LWIN,
            VK_RWIN,
        ];
        for key in config
            .hotkey
            .keys()
            .chain(config.cleanup.hotkey.into_iter().flat_map(Hotkey::keys))
        {
            match key {
                Key::LeftShift if !modifiers.contains(&VK_LSHIFT) => modifiers.push(VK_LSHIFT),
                Key::RightShift if !modifiers.contains(&VK_RSHIFT) => modifiers.push(VK_RSHIFT),
                _ => {}
            }
        }
        Ok(Self { modifiers })
    }

    /// False while a key the user holds would turn the text into shortcuts.
    pub fn ready(&mut self) -> bool {
        self.modifiers
            .iter()
            // SAFETY: reads the key state only.
            .all(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } >= 0)
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        let blocked = || {
            anyhow!(
                "Windows blocked the typing, most likely because the focused app runs as \
                 administrator. Use it without administrator rights, or run `{COMMAND} run` \
                 from an administrator terminal"
            )
        };
        // Windows drops input for elevated apps without always saying so.
        if foreground().is_some_and(|(_, process)| elevated(process) == Some(true))
            && elevated(std::process::id()) == Some(false)
        {
            return Err(blocked());
        }
        // Short batches, never splitting a character: some apps drop very long bursts.
        let characters: Vec<char> = text.chars().collect();
        for batch in characters.chunks(32) {
            let mut inputs = Vec::new();
            for &c in batch {
                // Never press Enter: it would send a message or run a command.
                let c = if c.is_control() { ' ' } else { c };
                let mut units = [0; 2];
                let units = c.encode_utf16(&mut units);
                for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
                    inputs.extend(units.iter().map(|&u| keyboard(VIRTUAL_KEY(0), u, flags)));
                }
            }
            if send_input(&inputs) as usize != inputs.len() {
                return Err(blocked());
            }
        }
        Ok(())
    }

    /// Called once after the last text of a dictation: puts back anything that was borrowed.
    pub fn finish(&mut self) {}

    /// Leaves text on the clipboard when it could not be typed.
    pub fn copy(&mut self, text: &str) -> Result<()> {
        let window = hidden_window()?;
        let result = put_on_clipboard(window, text);
        // SAFETY: the window was created above on this thread.
        let _ = unsafe { DestroyWindow(window) };
        result.context("cannot use the clipboard; close clipboard tools and try again")
    }
}

/// An invisible window, needed to own the clipboard or a notification.
fn hidden_window() -> Result<HWND> {
    // SAFETY: uses a window class that the system provides.
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    };
    Ok(window?)
}

fn put_on_clipboard(window: HWND, text: &str) -> Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut tries = 0;
    // Another program may hold the clipboard for a moment.
    // SAFETY: the window is valid.
    while let Err(e) = unsafe { OpenClipboard(Some(window)) } {
        tries += 1;
        if tries == 20 {
            return Err(e.into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    // SAFETY: the block is large enough for `wide`; the system owns it once it is set.
    let result = unsafe {
        (|| -> Result<()> {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
            let target = GlobalLock(memory).cast::<u16>();
            if target.is_null() {
                let _ = GlobalFree(Some(memory));
                bail!("out of memory");
            }
            target.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
            let _ = GlobalUnlock(memory);
            // 13 is CF_UNICODETEXT.
            if let Err(e) = SetClipboardData(13, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(e.into());
            }
            Ok(())
        })()
    };
    // SAFETY: opened above.
    let _ = unsafe { CloseClipboard() };
    result
}

/// The focused window and the process that owns it.
fn foreground() -> Option<(HWND, u32)> {
    // SAFETY: both calls accept any window handle.
    unsafe {
        let window = GetForegroundWindow();
        let mut process = 0;
        (!window.is_invalid() && GetWindowThreadProcessId(window, Some(&mut process)) != 0)
            .then_some((window, process))
    }
}

/// Whether a process runs as administrator. None if Windows does not tell.
fn elevated(process: u32) -> Option<bool> {
    // SAFETY: the handles are closed below and the buffer matches the requested class.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token);
        let _ = CloseHandle(process);
        opened.ok()?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut length = 0;
        let read = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut length,
        );
        let _ = CloseHandle(token);
        read.ok()?;
        Some(elevation.TokenIsElevated != 0)
    }
}

/// A text value below HKEY_CURRENT_USER.
fn registry_text(key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut bytes = size_of_val(&buffer) as u32;
    // SAFETY: `bytes` is the size of `buffer`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    status.is_ok().then(|| {
        let text = &buffer[..bytes as usize / 2];
        String::from_utf16_lossy(text)
            .trim_end_matches('\0')
            .to_string()
    })
}

/// What must be allowed or installed on this system.
pub fn checks(_config: &Config) -> Vec<Check> {
    let keys = match install_hook() {
        Ok(installed) => {
            // SAFETY: installed just above.
            let _ = unsafe { UnhookWindowsHookEx(installed) };
            Check::ok("keyboard", "the push-to-talk key can be watched")
        }
        Err(e) => Check::failed("keyboard", format!("{e:#}"), format!("{COMMAND} doctor")),
    };
    let denied = [
        MICROPHONE_KEY.to_string(),
        format!(r"{MICROPHONE_KEY}\NonPackaged"),
    ]
    .iter()
    .any(|key| {
        registry_text(PCWSTR(HSTRING::from(key).as_ptr()), w!("Value")).as_deref() == Some("Deny")
    });
    let privacy = if denied {
        Check::failed(
            "privacy",
            "Windows does not let desktop apps use the microphone",
            "start ms-settings:privacy-microphone",
        )
    } else {
        Check::ok("privacy", "desktop apps may use the microphone")
    };
    let autostart = match registry_text(RUN_KEY, PCWSTR(HSTRING::from(APP).as_ptr())) {
        Some(command) => Check::ok("autostart", command),
        None => Check::failed(
            "autostart",
            "does not start at login",
            format!("{COMMAND} service install"),
        ),
    };
    vec![keys, privacy, autostart]
}

/// True when the user asked the system for fewer animations.
pub fn reduced_motion() -> bool {
    let mut animations = windows::core::BOOL(1);
    // SAFETY: this query writes one BOOL.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animations).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !animations.as_bool()
}

/// Shows a desktop notification. Best effort.
pub fn notify(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    thread::spawn(move || {
        if let Err(e) = balloon(&title, &body) {
            tracing::warn!("no notification: {e:#}");
        }
    });
}

/// Windows only shows a balloon for a tray icon, so one exists while the message is up.
fn balloon(title: &str, body: &str) -> Result<()> {
    fn fill(target: &mut [u16], text: &str) {
        let end = target.len() - 1;
        for (slot, unit) in target[..end].iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
    }
    let window = hidden_window()?;
    let mut icon = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        // SAFETY: loads an icon that the system provides.
        hIcon: unsafe { LoadIconW(None, IDI_INFORMATION) }?,
        ..Default::default()
    };
    fill(&mut icon.szTip, APP);
    fill(&mut icon.szInfoTitle, title);
    fill(&mut icon.szInfo, body);
    // SAFETY: the structure is filled and the window lives until the icon is removed.
    unsafe {
        let added = Shell_NotifyIconW(NIM_ADD, &icon).as_bool();
        if added {
            let until = Instant::now() + Duration::from_secs(8);
            let mut message = MSG::default();
            while Instant::now() < until {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                thread::sleep(Duration::from_millis(100));
            }
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon);
        }
        let _ = DestroyWindow(window);
        if !added {
            bail!("the taskbar did not take the icon");
        }
    }
    Ok(())
}

/// Talks to the running program. It has its own thread because the caller is already inside an
/// asynchronous runtime.
fn ask(request: Request) -> Result<String> {
    thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(ipc::send(request))
    })
    .join()
    .map_err(|_| anyhow!("cannot reach {APP}"))?
}

fn wait_until(seconds: u64, done: impl Fn() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(seconds);
    while !done() {
        if Instant::now() > until {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
    true
}

fn stop_running() -> Result<()> {
    if ask(Request::Quit).is_ok() && !wait_until(10, || ask(Request::Status).is_err()) {
        bail!("the running {APP} does not stop; end it in Task Manager and try again");
    }
    Ok(())
}

/// Whether the program is set up to start at login and runs that way, so that `install_service`
/// only restarts it.
pub fn service_active() -> bool {
    registry_text(RUN_KEY, PCWSTR(HSTRING::from(APP).as_ptr())).is_some()
}

/// Starts the program at login and now. Running it again updates the installation.
pub fn install_service() -> Result<()> {
    let program = std::env::current_exe().context("cannot find this program")?;
    let command: Vec<u16> = format!("\"{}\" run", program.display())
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: `command` is a terminated string and its size is given in bytes.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            &HSTRING::from(APP),
            REG_SZ.0,
            Some(command.as_ptr().cast()),
            (command.len() * 2) as u32,
        )
    }
    .ok()
    .context("cannot write the autostart entry")?;
    stop_running()?;
    // The new process must not keep a caller's pipes open.
    for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: changes a flag on our own standard handles, if there are any.
        unsafe {
            if let Ok(handle) = GetStdHandle(handle) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
    std::process::Command::new(program)
        .arg("run")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS.0 | CREATE_NEW_PROCESS_GROUP.0)
        .spawn()
        .context("cannot start the program")?;
    if !wait_until(10, || ask(Request::Status).is_ok()) {
        bail!("the program did not stay running; see why with: {COMMAND} run");
    }
    Ok(())
}

/// Stops the program and removes what `install_service` created.
pub fn uninstall_service() -> Result<()> {
    // SAFETY: deletes one value of the current user.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, &HSTRING::from(APP)) };
    if status != ERROR_FILE_NOT_FOUND {
        status.ok().context("cannot remove the autostart entry")?;
    }
    stop_running()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(vk: VIRTUAL_KEY, scan: u16) -> Raw {
        Raw {
            vk: vk.0,
            scan,
            extended: false,
        }
    }

    /// Plays one event, with every other key still held as far as Windows knows.
    fn play(watch: &mut Watch, key: Raw, up: bool) -> (Vec<KeyEdge>, Action) {
        let mut edges = Vec::new();
        let action = watch.handle(key, up, |_| true, |e| edges.push(e));
        (edges, action)
    }

    #[test]
    fn letters_and_digits_are_named_by_their_place() {
        // The key left of W types "a" on a French keyboard.
        assert_eq!(
            raw(VIRTUAL_KEY(u16::from(b'A')), 0x10).key(),
            Key::Letter(b'q')
        );
        assert_eq!(
            raw(VIRTUAL_KEY(u16::from(b'M')), 0x32).key(),
            Key::Letter(b'm')
        );
        assert_eq!(raw(VIRTUAL_KEY(u16::from(b'0')), 0x0B).key(), Key::Digit(0));
        assert_eq!(
            raw(VIRTUAL_KEY(u16::from(b'C')), 0).key(),
            Key::Letter(b'c')
        );
        assert_eq!(raw(VK_F9, 0x43).key(), Key::F(9));
    }

    #[test]
    fn the_fake_ctrl_of_altgr_is_not_a_ctrl_key() {
        let mut watch = Watch::new("right_alt".parse().unwrap());
        let ctrl = raw(VK_LCONTROL, ALTGR_CTRL as u16);
        assert_eq!(play(&mut watch, ctrl, false), (vec![], Action::Pass));
        let alt = Raw {
            extended: true,
            ..raw(VK_RMENU, 0x38)
        };
        assert_eq!(
            play(&mut watch, alt, false),
            (vec![KeyEdge::TriggerDown], Action::Pass)
        );
        assert_eq!(play(&mut watch, alt, false), (vec![], Action::Pass));
        assert_eq!(
            play(&mut watch, alt, true),
            (vec![KeyEdge::TriggerUp], Action::Mask(alt))
        );
    }

    #[test]
    fn win_is_masked_even_when_ctrl_is_released_first() {
        let mut watch = Watch::new("ctrl+win".parse().unwrap());
        let ctrl = raw(VK_LCONTROL, 0x1D);
        let win = Raw {
            extended: true,
            ..raw(VK_LWIN, 0x5B)
        };
        play(&mut watch, ctrl, false);
        assert_eq!(play(&mut watch, win, false).0, [KeyEdge::TriggerDown]);
        assert_eq!(
            play(&mut watch, ctrl, true),
            (vec![KeyEdge::TriggerUp], Action::Pass)
        );
        assert_eq!(play(&mut watch, win, true), (vec![], Action::Mask(win)));
        // The next Win press on its own is the user's.
        play(&mut watch, win, false);
        assert_eq!(play(&mut watch, win, true), (vec![], Action::Pass));
    }

    #[test]
    fn a_lost_release_does_not_block_the_hotkey() {
        let mut watch = Watch::new("right_ctrl".parse().unwrap());
        play(&mut watch, raw(VK_LSHIFT, 0x2A), false);
        let mut edges = Vec::new();
        watch.handle(raw(VK_RCONTROL, 0x1D), false, |_| false, |e| edges.push(e));
        assert_eq!(edges, [KeyEdge::TriggerDown]);
    }

    /// An edit box in a window of its own, in the foreground.
    fn edit_box() -> HWND {
        // SAFETY: a system window class on the current thread.
        unsafe {
            let window = CreateWindowExW(
                WS_EX_TOPMOST,
                w!("EDIT"),
                None,
                // No system menu: the Alt tap below would open it and never return.
                WS_POPUP | WS_BORDER | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                100,
                100,
                600,
                200,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            // A tap of Alt lets a background process take the foreground.
            send_input(&[
                keyboard(VK_MENU, 0, KEYBD_EVENT_FLAGS(0)),
                keyboard(VK_MENU, 0, KEYEVENTF_KEYUP),
            ]);
            let _ = SetForegroundWindow(window);
            let _ = SetFocus(Some(window));
            pump(500);
            assert_eq!(GetForegroundWindow(), window, "no foreground");
            window
        }
    }

    fn pump(milliseconds: u64) {
        let until = Instant::now() + Duration::from_millis(milliseconds);
        let mut message = MSG::default();
        while Instant::now() < until {
            // SAFETY: a plain message loop.
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn clipboard() -> String {
        // SAFETY: the data is a terminated UTF-16 string while the clipboard is open.
        unsafe {
            OpenClipboard(None).unwrap();
            let data = GetClipboardData(13).unwrap();
            let text = GlobalLock(HGLOBAL(data.0)).cast::<u16>();
            let result = PCWSTR(text).to_string().unwrap();
            let _ = GlobalUnlock(HGLOBAL(data.0));
            CloseClipboard().unwrap();
            result
        }
    }

    /// Presses or releases a key the way another program would.
    fn foreign(vk: VIRTUAL_KEY, up: bool) {
        let extended = vk == VK_RCONTROL || vk == VK_LWIN;
        let mut input = Raw {
            vk: vk.0,
            scan: 0,
            extended,
        }
        .input(up);
        input.Anonymous.ki.dwExtraInfo = 0;
        assert_eq!(send_input(&[input]), 1);
        pump(100);
    }

    fn drain(edges: &mut tokio::sync::mpsc::UnboundedReceiver<KeyEdge>) -> Vec<KeyEdge> {
        std::iter::from_fn(|| edges.try_recv().ok()).collect()
    }

    fn watch(hotkey: &str) -> tokio::sync::mpsc::UnboundedReceiver<KeyEdge> {
        let (sender, edges) = tokio::sync::mpsc::unbounded_channel();
        watch_keys(hotkey.parse().unwrap(), sender).unwrap();
        edges
    }

    #[test]
    #[ignore = "needs a desktop session and takes over the keyboard"]
    fn types_and_watches_on_a_real_desktop() {
        let text = "Merhaba dünya, 你好 👋 test";
        // A stuck system call would otherwise hang the run without a word.
        thread::spawn(|| {
            thread::sleep(Duration::from_secs(90));
            eprintln!("watchdog: stuck after the last step above");
            std::process::exit(3);
        });
        eprintln!("step: window");
        let window = edit_box();
        eprintln!("step: typing");
        let mut typist = Typist::new(&Config::default()).unwrap();
        assert!(focused_app().is_some());
        assert!(typist.ready());
        typist.type_text(&format!("{text}\n")).unwrap();
        pump(1000);
        eprintln!("step: read back");
        let mut buffer = [0u16; 200];
        // SAFETY: the window is ours.
        let length = unsafe { GetWindowTextW(window, &mut buffer) };
        assert_eq!(
            String::from_utf16_lossy(&buffer[..length as usize]),
            format!("{text} ")
        );

        eprintln!("step: clipboard write");
        typist.copy("before").unwrap();
        eprintln!("step: clipboard read");
        assert_eq!(clipboard(), "before");

        eprintln!("step: hook");
        let mut edges = watch("right_ctrl");
        eprintln!("step: select");
        // SAFETY: selects all text of our edit box (EM_SETSEL).
        unsafe { SendMessageW(window, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1))) };

        eprintln!("step: tap");
        foreign(VK_RCONTROL, false);
        foreign(VK_RCONTROL, false);
        assert!(
            !typist.ready(),
            "a held Ctrl would turn text into shortcuts"
        );
        foreign(VK_RCONTROL, true);
        foreign(VK_RCONTROL, false);
        foreign(VIRTUAL_KEY(u16::from(b'C')), false);
        foreign(VIRTUAL_KEY(u16::from(b'C')), true);
        foreign(VK_RCONTROL, true);
        eprintln!("step: escape");
        foreign(VK_ESCAPE, false);
        foreign(VK_ESCAPE, true);
        use KeyEdge::{Escape, OtherDown, TriggerDown, TriggerUp};
        assert_eq!(
            drain(&mut edges),
            [
                TriggerDown,
                TriggerUp,
                TriggerDown,
                OtherDown,
                TriggerUp,
                Escape
            ]
        );
        assert_eq!(
            clipboard(),
            format!("{text} "),
            "Right Ctrl + C did not copy"
        );

        eprintln!("step: swallowed key");
        let mut edges = watch("f9");
        foreign(VK_F9, false);
        // SAFETY: reads the key state only.
        let f9_down = unsafe { GetAsyncKeyState(i32::from(VK_F9.0)) } < 0;
        assert!(!f9_down, "F9 reached the system");
        foreign(VK_F9, true);
        assert_eq!(drain(&mut edges), [TriggerDown, TriggerUp]);

        eprintln!("step: ctrl+win");
        let mut edges = watch("ctrl+win");
        // Control: a lone Win tap, to see that this desktop opens the Start menu at all.
        foreign(VK_LWIN, false);
        foreign(VK_LWIN, true);
        pump(2000);
        // SAFETY: only reads which window has the focus.
        let opened = unsafe { GetForegroundWindow() } != window;
        eprintln!("result: a lone Win tap opened the Start menu: {opened}");
        foreign(VK_ESCAPE, false);
        foreign(VK_ESCAPE, true);
        pump(1000);
        // SAFETY: our own window.
        let _ = unsafe { SetForegroundWindow(window) };
        pump(1000);
        drain(&mut edges);
        for win_first in [true, false] {
            // SAFETY: only reads which window has the focus.
            assert_eq!(unsafe { GetForegroundWindow() }, window, "no foreground");
            foreign(VK_LCONTROL, false);
            foreign(VK_LWIN, false);
            let order = if win_first {
                [VK_LWIN, VK_LCONTROL]
            } else {
                [VK_LCONTROL, VK_LWIN]
            };
            for key in order {
                foreign(key, true);
            }
            pump(2000);
            // SAFETY: only reads which window has the focus.
            let now = unsafe { GetForegroundWindow() };
            assert_eq!(
                now, window,
                "ctrl+win opened something (Win released first: {win_first})"
            );
            assert_eq!(drain(&mut edges), [TriggerDown, TriggerUp]);
            eprintln!("result: ctrl+win released, Win first: {win_first}, focus stayed");
        }
        assert!(typist.ready(), "a key stayed down");
        eprintln!("step: checks");
        assert!(
            checks(&Config::default())
                .iter()
                .any(|c| c.name == "keyboard" && c.ok)
        );
        eprintln!("step: notify");
        notify("dictate-anything", "test notification");
        pump(1000);
    }
}

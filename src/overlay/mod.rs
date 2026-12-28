//! The recording indicator: one animation, shown through whatever window each system offers.

pub mod render;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod window;
#[cfg(windows)]
#[path = "windows.rs"]
mod window;
#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod window;

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::audio::Level;
pub use render::Status;
use render::{Animator, Frame};

const FRAME: Duration = Duration::from_micros(16_667);
/// While hidden, macOS still wants its event queue emptied now and then.
const IDLE: Duration = Duration::from_millis(250);

/// A borderless window that is always on top, ignores the pointer and never takes the focus.
trait Window: Sized {
    fn open() -> Result<Self>;
    /// Pixels per logical pixel on the screen where the indicator will appear.
    fn scale(&self) -> f32;
    /// Shows the frame at the bottom center of the screen, opening the window if needed.
    fn present(&mut self, frame: &Frame) -> Result<()>;
    fn hide(&mut self);
    /// Handles pending window events. Called often, also while hidden.
    fn pump(&mut self) {}
}

#[derive(Default)]
struct State {
    status: Status,
    changed: bool,
    quit: bool,
}

/// Changes the indicator from any thread.
#[derive(Clone, Default)]
pub struct Overlay {
    state: Arc<(Mutex<State>, Condvar)>,
    pub level: Level,
}

impl Overlay {
    pub fn set(&self, status: Status) {
        self.update(|s| {
            s.status = status;
            s.changed = true;
        });
    }

    pub fn quit(&self) {
        self.update(|s| s.quit = true);
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.0.lock().unwrap_or_else(|e| e.into_inner()));
        self.state.1.notify_all();
    }

    /// Runs the indicator until `quit`. Must be called on the main thread, because macOS draws
    /// nowhere else. Without a usable screen it only waits.
    pub fn run(&self, enabled: bool, user_scale: f32, reduced_motion: bool) {
        let mut window = None;
        if enabled {
            match window::Surface::open() {
                Ok(w) => window = Some(w),
                Err(e) => tracing::warn!("no recording indicator: {e:#}"),
            }
        }
        let mut animator = Animator::new(reduced_motion);
        let mut visible = false;
        let mut last = Instant::now();
        loop {
            if let Some(w) = &mut window {
                w.pump();
            }
            let started = Instant::now();
            {
                let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
                if !visible && !state.changed && !state.quit {
                    state = self
                        .state
                        .1
                        .wait_timeout(state, IDLE)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                if state.quit {
                    break;
                }
                if state.changed {
                    state.changed = false;
                    if !visible {
                        last = Instant::now();
                    }
                    animator.set_status(state.status);
                }
            }
            let Some(w) = &mut window else { continue };
            animator.advance(last.elapsed().as_secs_f32(), self.level.get());
            last = Instant::now();
            if animator.is_idle() {
                if visible {
                    w.hide();
                    visible = false;
                }
                continue;
            }
            visible = true;
            let user_scale = if user_scale.is_finite() {
                user_scale.clamp(0.5, 4.0)
            } else {
                1.0
            };
            let frame = animator.render(w.scale() * user_scale);
            if let Err(e) = w.present(&frame) {
                tracing::warn!("the recording indicator stopped: {e:#}");
                window = None;
                visible = false;
                continue;
            }
            std::thread::sleep(FRAME.saturating_sub(started.elapsed()));
        }
        if let Some(mut w) = window {
            w.hide();
        }
    }
}

//! Linux: keys are read with evdev, text is pasted with a uinput keyboard.

mod keys;
mod system;
mod typist;

pub use keys::watch_keys;
pub use system::{
    checks, install_service, notify, reduced_motion, service_active, uninstall_service,
};
pub use typist::{Typist, focused_app};

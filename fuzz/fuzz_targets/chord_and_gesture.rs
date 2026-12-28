#![no_main]

use std::time::{Duration, Instant};

use arbitrary::Arbitrary;
use dictate_anything::config::{Hotkey, Key};
use dictate_anything::gesture::{Command, Gesture};
use dictate_anything::platform::{Chord, KeyEdge};
use libfuzzer_sys::fuzz_target;

const HOTKEYS: &[&str] = &[
    "right_ctrl",
    "right_alt",
    "right_super",
    "f9",
    "pause",
    "scroll_lock",
    "ctrl+super",
    "ctrl+space",
    "ctrl+alt+space",
    "left_ctrl+right_ctrl",
    "ctrl+shift+a",
    "alt+7",
    "left_shift+right_shift",
    "ctrl+alt+shift+super",
    "super+f12",
];

fn key_from_u8(v: u8) -> Key {
    match v % 36 {
        0 => Key::LeftCtrl,
        1 => Key::RightCtrl,
        2 => Key::LeftAlt,
        3 => Key::RightAlt,
        4 => Key::LeftShift,
        5 => Key::RightShift,
        6 => Key::LeftSuper,
        7 => Key::RightSuper,
        8 => Key::CapsLock,
        9 => Key::ScrollLock,
        10 => Key::Pause,
        11 => Key::Menu,
        12 => Key::Insert,
        13 => Key::Space,
        14 => Key::Tab,
        15 => Key::Enter,
        16 => Key::Backspace,
        17 => Key::Delete,
        18 => Key::Home,
        19 => Key::End,
        20 => Key::PageUp,
        21 => Key::PageDown,
        22 => Key::Up,
        23 => Key::Down,
        24 => Key::Left,
        25 => Key::Right,
        26 => Key::Letter(b'a'),
        27 => Key::Letter(b'c'),
        28 => Key::Letter(b'z'),
        29 => Key::Digit(0),
        30 => Key::Digit(7),
        31 => Key::F(1),
        32 => Key::F(9),
        33 => Key::F(12),
        34 => Key::Escape,
        _ => Key::Other,
    }
}

#[derive(Debug, Arbitrary)]
struct Step {
    key: u8,
    down: bool,
    dt_ms: u16,
}

#[derive(Debug, Arbitrary)]
struct Input {
    hotkey_idx: u8,
    steps: Vec<Step>,
}

fuzz_target!(|input: Input| {
    if input.steps.len() > 128 {
        return;
    }
    let hotkey: Hotkey = HOTKEYS[usize::from(input.hotkey_idx) % HOTKEYS.len()]
        .parse()
        .expect("static hotkey must parse");
    let mut chord = Chord::new(hotkey);
    let mut gesture = Gesture::default();
    let mut now = Instant::now();

    let mut chord_active = false;
    let mut gesture_has_active = false;

    for step in &input.steps {
        now += Duration::from_millis(u64::from(step.dt_ms % 1000));
        while let Some(cmd) = gesture.on_time(now) {
            match cmd {
                Command::Hold => assert!(gesture_has_active, "Hold without Prepare"),
                Command::Discard => {
                    assert!(gesture_has_active, "Discard on timer without Prepare");
                    gesture_has_active = false;
                }
                other => panic!("unexpected timer command: {other:?}"),
            }
        }

        let key = key_from_u8(step.key);
        if let Some(edge) = chord.event(key, step.down) {
            match edge {
                KeyEdge::TriggerDown => {
                    assert!(
                        !chord_active,
                        "Chord emitted second TriggerDown without TriggerUp (hotkey={hotkey})"
                    );
                    chord_active = true;
                }
                KeyEdge::TriggerUp => {
                    assert!(
                        chord_active,
                        "Chord emitted TriggerUp without active TriggerDown (hotkey={hotkey})"
                    );
                    chord_active = false;
                }
                KeyEdge::Escape | KeyEdge::OtherDown => {}
            }

            if let Some(cmd) = gesture.on_key(edge, now) {
                match cmd {
                    Command::Prepare => {
                        assert!(
                            !gesture_has_active,
                            "Prepare while dictation already active"
                        );
                        gesture_has_active = true;
                    }
                    Command::Hold | Command::Lock => {
                        assert!(gesture_has_active, "{cmd:?} without Prepare");
                    }
                    Command::Commit | Command::Discard => {
                        assert!(gesture_has_active, "{cmd:?} without Prepare");
                        gesture_has_active = false;
                    }
                }
            }
        }
    }

    // Release every held key: Chord must never remain stuck active or holding keys.
    let held: Vec<Key> = chord.held().collect();
    for key in held {
        if let Some(edge) = chord.event(key, false) {
            match edge {
                KeyEdge::TriggerUp => {
                    assert!(chord_active, "spurious TriggerUp during cleanup");
                    chord_active = false;
                }
                KeyEdge::TriggerDown => panic!("TriggerDown on key release"),
                _ => {}
            }
            if let Some(cmd) = gesture.on_key(edge, now) {
                match cmd {
                    Command::Commit | Command::Discard => gesture_has_active = false,
                    _ => {}
                }
            }
        }
    }
    assert!(
        !chord_active,
        "Chord stayed active after all held keys were released! hotkey={hotkey}"
    );
    assert_eq!(
        chord.held().count(),
        0,
        "Chord still holds keys after releasing all held keys! hotkey={hotkey}"
    );

    // An unrelated plain key press after release must not be swallowed.
    let _ = chord.event(Key::Letter(b'z'), true);
    if !hotkey.keys().any(|k| k == Key::Letter(b'z')) {
        assert!(
            !chord.swallows(),
            "Chord stayed stuck swallowing unrelated key after release"
        );
    }

    // Gesture recovery: Escape + advancing past any deadline must leave Gesture idle.
    if let Some(cmd) = gesture.on_key(KeyEdge::Escape, now) {
        if matches!(cmd, Command::Commit | Command::Discard) {
            gesture_has_active = false;
        }
    }
    while let Some(at) = gesture.deadline() {
        if let Some(cmd) = gesture.on_time(at) {
            if matches!(cmd, Command::Commit | Command::Discard) {
                gesture_has_active = false;
            }
        }
    }
    assert!(
        !gesture_has_active,
        "Gesture stayed stuck recording after releasing all keys + Escape!"
    );
});

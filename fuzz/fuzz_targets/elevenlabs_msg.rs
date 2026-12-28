#![no_main]

use arbitrary::Arbitrary;
use dictate_anything::engine::elevenlabs::fuzz_messages;
use libfuzzer_sys::fuzz_target;

#[derive(Debug, Arbitrary)]
struct Input {
    committed_phase: bool,
    frames: Vec<String>,
}

fuzz_target!(|input: Input| {
    if input.frames.len() > 64 {
        return;
    }
    let total: usize = input.frames.iter().map(String::len).sum();
    if total > 2 * 1024 * 1024 {
        return;
    }
    let refs: Vec<&str> = input.frames.iter().map(String::as_str).collect();
    if let Err(err) = fuzz_messages(&refs, input.committed_phase) {
        let msg = err.to_string();
        assert!(
            !msg.chars().any(char::is_control),
            "control character leaked into ElevenLabs error: {msg:?}"
        );
        assert!(
            msg.len() <= 600,
            "unbounded ElevenLabs error: {}",
            msg.len()
        );
    }
});

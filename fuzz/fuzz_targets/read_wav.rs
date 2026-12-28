#![no_main]

use dictate_anything::audio::{read_wav, write_wav};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Cap input to 1 MiB to keep individual executions fast.
    if data.len() > 1024 * 1024 {
        return;
    }
    if let Ok(samples) = read_wav(data) {
        // Rate is bounded to 8_000..=384_000 Hz, so 16 kHz resampling can expand at most 2x.
        let max_input_samples = data.len() / 2;
        assert!(
            samples.len() <= max_input_samples.saturating_mul(2).saturating_add(16),
            "unexpected WAV amplification: {} input bytes -> {} output samples",
            data.len(),
            samples.len()
        );
        // Round-trip small valid outputs through write_wav -> read_wav.
        if samples.len() <= 32_000 {
            let encoded = write_wav(&samples);
            let decoded = read_wav(&encoded).expect("write_wav output must always parse back");
            assert_eq!(decoded.len(), samples.len());
        }
    }
});

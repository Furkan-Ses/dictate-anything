#![no_main]

use std::time::{Duration, Instant};

use arbitrary::Arbitrary;
use dictate_anything::engine::Update;
use dictate_anything::session::{fuzz_type_text, printable};
use dictate_anything::words::Words;
use libfuzzer_sys::fuzz_target;

fn is_forbidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

#[derive(Debug, Arbitrary)]
struct FuzzUpdate {
    confirmed: String,
    tentative: String,
    utterance_done: bool,
    dt_ms: u16,
}

#[derive(Debug, Arbitrary)]
enum Input {
    Printable(String),
    MonotonicConfirmed(Vec<(String, bool)>),
    FullPipeline {
        updates: Vec<FuzzUpdate>,
        full: Option<String>,
        cancelled: bool,
        live: bool,
        apps: Vec<Option<u8>>,
    },
}

fuzz_target!(|input: Input| match input {
    Input::Printable(s) => {
        if s.len() > 64 * 1024 {
            return;
        }
        let clean = printable(&s);
        assert!(
            !clean.chars().any(is_forbidden),
            "forbidden char survived printable(): {clean:?}"
        );
        assert_eq!(printable(&clean), clean, "printable() is not idempotent");
    }
    Input::MonotonicConfirmed(chunks) => {
        if chunks.len() > 32 {
            return;
        }
        let total_len: usize = chunks.iter().map(|(s, _)| s.len()).sum();
        if total_len > 8192 {
            return;
        }
        let mut w = Words::default();
        let mut now = Instant::now();
        let mut emitted = String::new();
        let mut total = String::new();
        for (chunk, done) in chunks {
            total.push_str(&chunk);
            now += Duration::from_millis(100);
            let out = w.update(
                &Update {
                    confirmed: chunk,
                    tentative: String::new(),
                    utterance_done: done,
                },
                now,
            );
            emitted.push_str(&out);
        }
        emitted.push_str(&w.rest(&total));

        // Property: for a monotonic confirmed stream (e.g. ElevenLabs / Local / Soniox final),
        // nothing is typed twice and nothing is lost (modulo line breaks and leading/trailing whitespace).
        let expected = total.replace(['\r', '\n'], " ");
        let expected = expected.trim();
        assert_eq!(
            emitted, expected,
            "live typing lost or duplicated confirmed text! total={total:?}"
        );
    }
    Input::FullPipeline {
        updates,
        full,
        cancelled,
        live,
        apps,
    } => {
        if updates.len() > 32 || apps.len() > 16 {
            return;
        }
        let total_len: usize = updates
            .iter()
            .map(|u| u.confirmed.len() + u.tentative.len())
            .sum::<usize>()
            + full.as_ref().map_or(0, String::len);
        if total_len > 16 * 1024 {
            return;
        }

        // 1. Exercise Words directly with monotonic timestamps (testing settling & rewrites).
        let mut w = Words::default();
        let mut now = Instant::now();
        for u in &updates {
            now += Duration::from_millis(u64::from(u.dt_ms % 2000));
            let _ = w.update(
                &Update {
                    confirmed: u.confirmed.clone(),
                    tentative: u.tentative.clone(),
                    utterance_done: u.utterance_done,
                },
                now,
            );
        }
        if let Some(full_str) = &full {
            let _ = w.rest(full_str);
        }

        // 2. Exercise session::type_text end-to-end.
        let engine_updates: Vec<Update> = updates
            .into_iter()
            .map(|u| Update {
                confirmed: u.confirmed,
                tentative: u.tentative,
                utterance_done: u.utterance_done,
            })
            .collect();
        let app_names: Vec<Option<String>> = apps
            .into_iter()
            .map(|o| o.map(|b| format!("app{}", b % 4)))
            .collect();
        let (typed, clipboard, any, _problem) =
            fuzz_type_text(engine_updates, full, cancelled, live, app_names);

        // Property: no control/BiDi/tag char ever reaches keyboard or clipboard.
        for chunk in &typed {
            assert!(
                !chunk.chars().any(is_forbidden),
                "forbidden char reached keyboard: {chunk:?}"
            );
        }
        assert!(
            !clipboard.chars().any(is_forbidden),
            "forbidden char reached clipboard: {clipboard:?}"
        );

        // Property: cancelled dictation types nothing and copies nothing.
        if cancelled {
            assert!(
                typed.is_empty(),
                "cancelled dictation typed text: {typed:?}"
            );
            assert!(
                clipboard.is_empty(),
                "cancelled dictation wrote clipboard: {clipboard:?}"
            );
            assert!(!any, "cancelled dictation reported any=true");
        }
    }
});

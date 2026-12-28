#![no_main]

use arbitrary::Arbitrary;
use dictate_anything::engine::openai::{fuzz_endpoint, fuzz_refused, fuzz_response};
use libfuzzer_sys::fuzz_target;

#[derive(Debug, Arbitrary)]
enum Input {
    ResponseBody(String),
    EndpointUrl(String),
    Refused { status: u16, detail: String },
}

fuzz_target!(|input: Input| match input {
    Input::ResponseBody(body) => {
        if body.len() > 1024 * 1024 {
            return;
        }
        let _ = fuzz_response(&body);
    }
    Input::EndpointUrl(base) => {
        if base.len() > 4096 {
            return;
        }
        if let Ok(url) = fuzz_endpoint(&base, "audio/transcriptions") {
            let lower = url.to_ascii_lowercase();
            assert!(
                lower.starts_with("https://") || lower.starts_with("http://"),
                "non-http(s) URL accepted: {url}"
            );
            assert!(
                !url.contains('?') && !url.contains('#'),
                "query/fragment leaked into endpoint URL: {url}"
            );
        }
    }
    Input::Refused { status, detail } => {
        if detail.len() > 64 * 1024 {
            return;
        }
        let msg = fuzz_refused(status, &detail);
        assert!(
            !msg.chars().any(char::is_control),
            "control char leaked into refused error: {msg:?}"
        );
        assert!(msg.len() <= 600, "unbounded refused error: {}", msg.len());
    }
});

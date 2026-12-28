#![no_main]

use std::collections::BTreeMap;

use arbitrary::Arbitrary;
use dictate_anything::config::{Config, Hotkey, Key};
use libfuzzer_sys::fuzz_target;

#[derive(Debug, Arbitrary)]
enum Input {
    ConfigToml(String),
    CredentialsToml(String),
    HotkeyStr(String),
    ConfigSet { name: String, value: String },
}

fuzz_target!(|input: Input| match input {
    Input::ConfigToml(s) => {
        if s.len() > 64 * 1024 {
            return;
        }
        if let Ok(cfg) = toml::from_str::<Config>(&s) {
            // Canonical hotkey must survive serialization.
            let _ = cfg.hotkey.usable_here();
            if let Ok(serialized) = toml::to_string_pretty(&cfg) {
                let reparsed =
                    toml::from_str::<Config>(&serialized).expect("serialized Config must re-parse");
                assert_eq!(reparsed.hotkey, cfg.hotkey);
                assert_eq!(reparsed.engine, cfg.engine);
            }
        }
    }
    Input::CredentialsToml(s) => {
        if s.len() > 64 * 1024 {
            return;
        }
        let _ = toml::from_str::<BTreeMap<String, String>>(&s);
    }
    Input::HotkeyStr(s) => {
        if s.len() > 4096 {
            return;
        }
        if let Ok(h) = s.parse::<Hotkey>() {
            let count = h.parts().count();
            assert!(
                (1..=4).contains(&count),
                "hotkey part count out of range: {count}"
            );
            assert!(
                !h.keys().any(|k| k == Key::Escape),
                "Escape must never be accepted in a hotkey: {h}"
            );
            let canonical = h.to_string();
            let reparsed = canonical
                .parse::<Hotkey>()
                .expect("canonical Hotkey string must parse back");
            assert_eq!(reparsed, h, "Hotkey canonical round-trip mismatch");
            let _ = h.usable_here();
        }
    }
    Input::ConfigSet { name, value } => {
        if name.len() > 256 || value.len() > 4096 {
            return;
        }
        let mut cfg = Config::default();
        let before = cfg.clone();
        if cfg.set(&name, &value).is_err() {
            assert_eq!(cfg, before, "failed Config::set mutated state");
        }
    }
});

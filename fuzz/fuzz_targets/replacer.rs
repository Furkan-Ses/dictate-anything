#![no_main]

use std::collections::BTreeMap;

use arbitrary::Arbitrary;
use dictate_anything::replace::Replacer;
use libfuzzer_sys::fuzz_target;

const LANGS: &[&str] = &["en", "tr", "de", "fr", "pt"];

#[derive(Debug, Arbitrary)]
struct Input {
    rules: Vec<(String, String)>,
    remove_fillers: bool,
    lang_mask: u8,
    chunks: Vec<String>,
}

fuzz_target!(|input: Input| {
    if input.rules.len() > 12 || input.chunks.len() > 64 {
        return;
    }
    let mut map = BTreeMap::new();
    for (k, v) in input.rules {
        if k.len() <= 64 && v.len() <= 64 {
            map.insert(k, v);
        }
    }
    let total_len: usize = input.chunks.iter().map(String::len).sum();
    if total_len > 8192 {
        return;
    }
    let languages: Vec<String> = LANGS
        .iter()
        .enumerate()
        .filter(|(i, _)| (input.lang_mask & (1 << i)) != 0)
        .map(|(_, l)| (*l).to_string())
        .collect();

    let whole_input: String = input.chunks.concat();
    let mut streamed = Replacer::new(&map, input.remove_fillers, &languages);
    let expected = streamed.replace_all(&whole_input);

    let mut got = String::new();
    for chunk in &input.chunks {
        got.push_str(&streamed.push(chunk));
    }
    got.push_str(&streamed.finish());

    assert_eq!(
        got, expected,
        "split input differed from whole input: rules={map:?} remove_fillers={} langs={languages:?} chunks={:?}",
        input.remove_fillers, input.chunks
    );
});

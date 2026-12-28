//! Decides which words are safe to type while the engine is still changing its mind. A typed word
//! is never taken back, so a guess is typed only after it has settled.

use std::time::{Duration, Instant};

use crate::engine::Update;

/// A guess counts as settled when the next word has begun and it stayed the same this long.
/// Measured on 20 recordings (512 words): text appears 1.8 s earlier and one word came out wrong.
const SETTLED: Duration = Duration::from_millis(600);

#[derive(Debug, Default)]
pub struct Words {
    confirmed: String,
    /// Exact normalized text already returned to the typist.
    emitted: String,
    /// Fallback word count if a settled tentative word was later revised.
    emitted_words: usize,
    /// Each currently untyped word and when it last changed.
    seen: Vec<(String, Instant)>,
}

impl Words {
    /// Returns the text that became safe to type.
    pub fn update(&mut self, update: &Update, now: Instant) -> String {
        self.confirmed.push_str(&one_line(&update.confirmed));
        let all = format!("{}{}", self.confirmed, one_line(&update.tentative));
        let all_trimmed = all.trim_start();
        let confirmed_trimmed = self.confirmed.trim_start();

        let (words, confirmed_words, matched_prefix) =
            if let Some(rest_all) = all_trimmed.strip_prefix(&self.emitted) {
                let confirmed_words = confirmed_trimmed
                    .strip_prefix(&self.emitted)
                    .map(split_words)
                    .unwrap_or_default();
                (split_words(rest_all), confirmed_words, true)
            } else {
                let all_words = split_words(all_trimmed);
                let conf_words = split_words(confirmed_trimmed);
                let words = all_words
                    .get(self.emitted_words..)
                    .unwrap_or_default()
                    .to_vec();
                let confirmed_words = conf_words
                    .get(self.emitted_words..)
                    .unwrap_or_default()
                    .to_vec();
                (words, confirmed_words, false)
            };

        self.seen.truncate(words.len());
        for (i, word) in words.iter().enumerate() {
            match self.seen.get_mut(i) {
                Some((seen, _)) if seen == word => {}
                Some(slot) => *slot = (word.to_string(), now),
                None => self.seen.push((word.to_string(), now)),
            }
        }

        let first = self.emitted.is_empty() && self.emitted_words == 0;
        let mut ready = String::new();
        let mut count = 0;
        while let Some(word) = words.get(count) {
            let is_confirmed = confirmed_words.get(count) == Some(word);
            let is_complete = count + 1 < words.len() || (update.utterance_done && is_confirmed);
            let is_settled = now.saturating_duration_since(self.seen[count].1) >= SETTLED;
            if !is_complete || !(is_confirmed || is_settled) {
                break;
            }
            ready.push_str(word);
            count += 1;
        }
        if count > 0 {
            self.seen.drain(..count);
            if first {
                ready = ready.trim_start().to_string();
            }
            if matched_prefix {
                self.emitted.push_str(&ready);
            }
            self.emitted_words += count;
        }
        ready
    }

    /// Everything that was not typed yet, once the engine has returned the full text.
    pub fn rest(&mut self, full_text: &str) -> String {
        let text = one_line(full_text);
        let trimmed = text.trim_start();
        let first = self.emitted.is_empty() && self.emitted_words == 0;
        let (rest, added_words, matched_prefix) =
            if let Some(suffix) = trimmed.strip_prefix(&self.emitted) {
                let words = split_words(suffix);
                (words.concat(), words.len(), true)
            } else {
                let words = split_words(trimmed);
                let tail = words.get(self.emitted_words..).unwrap_or_default();
                (tail.concat(), tail.len(), false)
            };
        let rest = if first {
            rest.trim_start().to_string()
        } else {
            rest
        };
        if !rest.is_empty() {
            if matched_prefix {
                self.emitted.push_str(&rest);
            }
            self.emitted_words += added_words;
        }
        rest
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// Splits into words that keep the space in front of them.
fn split_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut in_word = false;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() && in_word {
            words.push(&text[start..i]);
            start = i;
        }
        in_word = !c.is_whitespace();
    }
    if in_word {
        words.push(&text[start..]);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(confirmed: &str, tentative: &str, utterance_done: bool) -> Update {
        Update {
            confirmed: confirmed.into(),
            tentative: tentative.into(),
            utterance_done,
        }
    }

    #[test]
    fn guesses_are_typed_once_they_settle() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut w = Words::default();
        assert_eq!(w.update(&update("", " Good", false), at(0)), "");
        assert_eq!(w.update(&update("", " Goodbye my", false), at(300)), "");
        assert_eq!(
            w.update(&update("", " Goodbye my fri", false), at(800)),
            "",
            "only 0.5 s old"
        );
        assert_eq!(
            w.update(&update("", " Goodbye my friend", false), at(950)),
            "Goodbye my"
        );
        assert_eq!(
            w.update(&update("", " Goodbye my friend", false), at(9000)),
            "",
            "may grow"
        );
        assert_eq!(
            w.update(&update(" Goodbye my friends.", "", true), at(9100)),
            " friends."
        );
        assert_eq!(w.rest("Goodbye my friends."), "");
    }

    #[test]
    fn the_rest_is_typed_at_the_end() {
        let mut w = Words::default();
        assert_eq!(w.rest(" All at\nonce."), "All at once.");
        assert_eq!(w.rest("All at once."), "");

        let mut w = Words::default();
        let now = Instant::now();
        assert_eq!(w.update(&update("One two", "", false), now), "One");
        assert_eq!(w.rest("One two three."), " two three.");
        assert_eq!(w.rest("One"), "", "a shorter final text takes nothing back");
    }

    #[test]
    fn unspaced_confirmed_chunks_and_cjk_are_not_lost() {
        let now = Instant::now();
        // Multi-utterance Chinese/Japanese joined without spaces.
        let mut w = Words::default();
        assert_eq!(w.update(&update("你好", "", true), now), "你好");
        assert_eq!(w.update(&update("世界", "", true), now), "世界");
        assert_eq!(w.rest("你好世界"), "");

        // Subword tokens (e.g. Soniox) and cargo-fuzz counterexample.
        let mut w = Words::default();
        assert_eq!(w.update(&update("hel", "", true), now), "hel");
        assert_eq!(w.update(&update("lo", "", false), now), "");
        assert_eq!(w.rest("hello"), "lo");

        let mut w = Words::default();
        assert_eq!(w.update(&update("\u{e}", "", true), now), "\u{e}");
        assert_eq!(w.update(&update("*", "", false), now), "");
        assert_eq!(w.rest("\u{e}*"), "*");
    }

    #[test]
    fn revised_settled_word_and_out_of_order_timestamps_stay_safe() {
        let start = Instant::now();
        let later = start + Duration::from_millis(800);
        let mut w = Words::default();
        assert_eq!(w.update(&update("", "there is", false), later), "");
        // Earlier timestamp must not panic.
        assert_eq!(w.update(&update("", "there is", false), start), "");
        // Once settled, typing "there" then revising to "their is" skips the revised word.
        let settled = later + Duration::from_millis(700);
        assert_eq!(w.update(&update("", "there is", false), settled), "there");
        assert_eq!(w.rest("their is"), " is");
    }
}

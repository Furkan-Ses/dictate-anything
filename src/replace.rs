//! Streaming text replacements and filler-word removal.
//!
//! Typed text is never taken back, so this type holds back only the shortest suffix that could
//! still complete a longer replacement key or a filler word. With no replacements and no active
//! fillers it passes every chunk straight through.

use std::collections::BTreeMap;

use crate::config::Config;
use crate::engine::is_unspaced;

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyUnit {
    Char(char),
    Space,
}

#[derive(Debug, Clone)]
struct Rule {
    units: Vec<KeyUnit>,
    replacement: String,
    unspaced_start: bool,
    unspaced_end: bool,
}

#[derive(Debug, Clone, Default)]
struct FillerRules {
    exact: Vec<&'static str>,
    tr_repeats: bool,
}

impl FillerRules {
    fn new(remove_fillers: bool, languages: &[String]) -> Self {
        if !remove_fillers || languages.is_empty() {
            return Self::default();
        }
        let langs: Vec<String> = languages
            .iter()
            .map(|l| {
                l.trim()
                    .to_ascii_lowercase()
                    .split(['-', '_'])
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
            .filter(|l| !l.is_empty())
            .collect();
        let has = |code: &str| langs.iter().any(|l| l == code);

        let mut exact = Vec::new();
        if has("en") {
            // `um` is a real word in German and Portuguese, so never remove it when those are active.
            if !has("de") && !has("pt") {
                exact.push("um");
            }
            exact.extend(["uh", "uhm", "umm", "erm", "hmm"]);
        }
        if has("de") {
            exact.extend(["äh", "ähm"]);
        }
        if has("fr") {
            exact.push("euh");
        }
        let tr_repeats = has("tr");
        Self { exact, tr_repeats }
    }

    fn is_active(&self) -> bool {
        !self.exact.is_empty() || self.tr_repeats
    }

    fn is_filler(&self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        if self.tr_repeats && is_tr_filler(word) {
            return true;
        }
        if self.exact.is_empty() {
            return false;
        }
        let lower = word.to_lowercase();
        self.exact.iter().any(|&w| w == lower)
    }

    fn could_be_prefix(&self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        if self.tr_repeats && is_tr_filler_prefix(word) {
            return true;
        }
        if self.exact.is_empty() {
            return false;
        }
        let lower = word.to_lowercase();
        self.exact.iter().any(|&w| w.starts_with(&lower))
    }
}

/// Turkish hesitation sounds: 2+ repeats of `ı` (with at least one `ı` so Roman numerals `II`/`III`
/// are never touched), 3+ repeats of `e`, and `hımm`.
fn is_tr_filler(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let len = word.chars().count();
    if len >= 2 && word.chars().all(|c| matches!(c, 'ı' | 'I')) && word.contains('ı') {
        return true;
    }
    if len >= 3 && word.chars().all(|c| matches!(c, 'e' | 'E')) {
        return true;
    }
    if len == 4 && matches!(first, 'h' | 'H') {
        let rest: [char; 3] = [
            chars.next().unwrap(),
            chars.next().unwrap(),
            chars.next().unwrap(),
        ];
        return matches!(rest[0], 'ı' | 'I')
            && matches!(rest[1], 'm' | 'M')
            && matches!(rest[2], 'm' | 'M');
    }
    false
}

fn is_tr_filler_prefix(word: &str) -> bool {
    if word.chars().all(|c| matches!(c, 'ı' | 'I')) {
        return true;
    }
    if word.chars().all(|c| matches!(c, 'e' | 'E')) {
        return true;
    }
    let chars: Vec<char> = word.chars().collect();
    chars.len() <= 4
        && matches!(chars[0], 'h' | 'H')
        && chars.get(1).is_none_or(|c| matches!(c, 'ı' | 'I'))
        && chars.get(2).is_none_or(|c| matches!(c, 'm' | 'M'))
        && chars.get(3).is_none_or(|c| matches!(c, 'm' | 'M'))
}

/// Folds a character for replacement matching, treating Turkish `i ı I İ` as the same letter.
fn fold_char(c: char, out: &mut Vec<char>) {
    if matches!(c, 'i' | 'I' | 'ı' | 'İ') {
        out.push('i');
    } else {
        out.extend(c.to_lowercase());
    }
}

/// Reads the next character from `s[pos..]`, folding it and skipping a combining dot above
/// (`\u{0307}`) after `i`/`I` so decomposed `İ` matches the same as composed `İ`.
fn next_folded(s: &str, pos: &mut usize, out: &mut Vec<char>) -> Option<char> {
    let c = s[*pos..].chars().next()?;
    *pos += c.len_utf8();
    out.clear();
    fold_char(c, out);
    if matches!(c, 'i' | 'I' | 'ı' | 'İ') && s[*pos..].starts_with('\u{0307}') {
        *pos += '\u{0307}'.len_utf8();
    }
    Some(c)
}

fn compile_rules(replacements: &BTreeMap<String, String>) -> Vec<Rule> {
    let mut rules = Vec::new();
    for (from, to) in replacements {
        let trimmed = from.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut units = Vec::new();
        let mut pos = 0;
        let mut folded = Vec::new();
        let mut first_char = None;
        let mut last_char = None;
        while pos < trimmed.len() {
            let c = trimmed[pos..].chars().next().unwrap();
            if c.is_whitespace() {
                while let Some(ws) = trimmed[pos..].chars().next() {
                    if !ws.is_whitespace() {
                        break;
                    }
                    pos += ws.len_utf8();
                }
                units.push(KeyUnit::Space);
            } else {
                let raw = next_folded(trimmed, &mut pos, &mut folded).unwrap();
                first_char.get_or_insert(raw);
                last_char = Some(raw);
                units.extend(folded.iter().copied().map(KeyUnit::Char));
            }
        }
        if units.is_empty() {
            continue;
        }
        rules.push(Rule {
            units,
            replacement: to.clone(),
            unspaced_start: first_char.is_some_and(is_unspaced),
            unspaced_end: last_char.is_some_and(is_unspaced),
        });
    }
    rules
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleMatch {
    NoMatch,
    NeedMore,
    Match(usize),
}

fn match_rule(rule: &Rule, buf: &str, prev_char: Option<char>, eof: bool) -> RuleMatch {
    if !rule.unspaced_start && prev_char.is_some_and(|c| c.is_alphanumeric() && !is_unspaced(c)) {
        return RuleMatch::NoMatch;
    }
    let mut pos = 0;
    let mut u_idx = 0;
    let mut folded = Vec::new();
    let mut last_was_i = false;
    while u_idx < rule.units.len() {
        match rule.units[u_idx] {
            KeyUnit::Space => {
                if pos == buf.len() {
                    return if eof {
                        RuleMatch::NoMatch
                    } else {
                        RuleMatch::NeedMore
                    };
                }
                let first_ws = buf[pos..].chars().next().unwrap();
                if !first_ws.is_whitespace() {
                    return RuleMatch::NoMatch;
                }
                while let Some(ws) = buf[pos..].chars().next() {
                    if !ws.is_whitespace() {
                        break;
                    }
                    pos += ws.len_utf8();
                }
                last_was_i = false;
                u_idx += 1;
            }
            KeyUnit::Char(_) => {
                if pos == buf.len() {
                    return if eof {
                        RuleMatch::NoMatch
                    } else {
                        RuleMatch::NeedMore
                    };
                }
                let c = buf[pos..].chars().next().unwrap();
                if c.is_whitespace() {
                    return RuleMatch::NoMatch;
                }
                let raw = next_folded(buf, &mut pos, &mut folded).unwrap();
                if u_idx + folded.len() > rule.units.len() {
                    return RuleMatch::NoMatch;
                }
                for (offset, &fc) in folded.iter().enumerate() {
                    if rule.units[u_idx + offset] != KeyUnit::Char(fc) {
                        return RuleMatch::NoMatch;
                    }
                }
                last_was_i = matches!(raw, 'i' | 'I' | 'ı' | 'İ');
                u_idx += folded.len();
            }
        }
    }
    if pos == buf.len() {
        if !eof && (!rule.unspaced_end || last_was_i) {
            return RuleMatch::NeedMore;
        }
        return RuleMatch::Match(pos);
    }
    let next_c = buf[pos..].chars().next().unwrap();
    if rule.unspaced_end || is_unspaced(next_c) || !next_c.is_alphanumeric() {
        RuleMatch::Match(pos)
    } else {
        RuleMatch::NoMatch
    }
}

fn word_end(s: &str, start: usize) -> usize {
    let mut pos = start;
    let mut prev_was_i = false;
    while let Some(c) = s[pos..].chars().next() {
        if c.is_alphanumeric() {
            prev_was_i = matches!(c, 'i' | 'I' | 'ı' | 'İ');
            pos += c.len_utf8();
        } else if prev_was_i && c == '\u{0307}' {
            prev_was_i = false;
            pos += c.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn is_closing_or_end_punct(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | ',' | ';' | ':' | ')' | ']' | '}')
}

/// Applies `[replacements]` and filler-word removal to a stream of text.
#[derive(Debug, Clone)]
pub struct Replacer {
    rules: Vec<Rule>,
    fillers: FillerRules,
    buf: String,
    prev_char: Option<char>,
    at_sentence_start: bool,
    capitalize_next: bool,
    /// Capital `i` is `İ`. Only if nothing but Turkish or Azerbaijani is spoken.
    dotted_i: bool,
}

impl Replacer {
    pub fn new(
        replacements: &BTreeMap<String, String>,
        remove_fillers: bool,
        languages: &[String],
    ) -> Self {
        Self {
            rules: compile_rules(replacements),
            fillers: FillerRules::new(remove_fillers, languages),
            buf: String::new(),
            prev_char: None,
            at_sentence_start: true,
            capitalize_next: false,
            dotted_i: !languages.is_empty()
                && languages.iter().all(|l| matches!(l.as_str(), "tr" | "az")),
        }
    }

    fn emit_capital(&mut self, out: &mut String, c: char) {
        let capital = match c {
            'i' if self.dotted_i => "İ".to_string(),
            _ => c.to_uppercase().collect(),
        };
        for up in capital.chars() {
            out.push(up);
            self.update_sentence_state(up);
        }
    }

    pub fn from_config(config: &Config) -> Self {
        Self::new(
            &config.replacements,
            config.remove_fillers,
            &config.languages,
        )
    }

    pub fn is_noop(&self) -> bool {
        self.rules.is_empty() && !self.fillers.is_active()
    }

    /// Feeds the next chunk and returns only text that is already decided and safe to type.
    pub fn push(&mut self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        if self.is_noop() {
            return text.to_string();
        }
        self.buf.push_str(text);
        let mut out = String::new();
        while self.step(&mut out, false) {}
        out
    }

    /// Flushes the remaining text once the dictation has ended.
    pub fn finish(&mut self) -> String {
        if self.is_noop() {
            return String::new();
        }
        let mut out = String::new();
        while self.step(&mut out, true) {}
        out
    }

    /// Replaces in a whole string at once. Always matches streaming `push` + `finish`.
    pub fn replace_all(&self, text: &str) -> String {
        if self.is_noop() {
            return text.to_string();
        }
        let mut copy = Self {
            rules: self.rules.clone(),
            fillers: self.fillers.clone(),
            buf: String::new(),
            prev_char: None,
            at_sentence_start: true,
            capitalize_next: false,
            dotted_i: self.dotted_i,
        };
        let mut out = copy.push(text);
        out.push_str(&copy.finish());
        out
    }

    /// Evaluates all replacement rules at `slice` with `prev_char`.
    /// Returns `None` when a rule still needs more input, or `Some(best_match)`.
    fn check_rules(
        &self,
        slice: &str,
        prev_char: Option<char>,
        eof: bool,
    ) -> Option<Option<(usize, usize)>> {
        let mut best: Option<(usize, usize)> = None;
        for (idx, rule) in self.rules.iter().enumerate() {
            match match_rule(rule, slice, prev_char, eof) {
                RuleMatch::NoMatch => {}
                RuleMatch::NeedMore => return None,
                RuleMatch::Match(end) => {
                    let better = match best {
                        None => true,
                        Some((best_idx, best_end)) => {
                            end > best_end
                                || (end == best_end
                                    && rule.units.len() > self.rules[best_idx].units.len())
                        }
                    };
                    if better {
                        best = Some((idx, end));
                    }
                }
            }
        }
        Some(best)
    }

    fn emit_text(&mut self, out: &mut String, text: &str, capitalize_first: bool) {
        let mut cap = capitalize_first;
        for c in text.chars() {
            if cap && c.is_lowercase() {
                self.emit_capital(out, c);
                cap = false;
            } else {
                out.push(c);
                self.update_sentence_state(c);
                if !c.is_whitespace() {
                    cap = false;
                }
            }
        }
    }

    fn update_sentence_state(&mut self, c: char) {
        if matches!(c, '.' | '!' | '?') {
            self.at_sentence_start = true;
        } else if c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '}') {
            // Sentence boundary persists across spaces and closing quotes/brackets.
        } else {
            self.at_sentence_start = false;
        }
    }

    fn step(&mut self, out: &mut String, eof: bool) -> bool {
        if self.buf.is_empty() {
            return false;
        }

        // 1. Replacement keys at the start of the buffer take precedence over fillers.
        if !self.rules.is_empty() {
            match self.check_rules(&self.buf, self.prev_char, eof) {
                None => return false,
                Some(Some((rule_idx, end))) => {
                    let heard_upper = self.buf[..end]
                        .chars()
                        .next()
                        .is_some_and(char::is_uppercase);
                    let cap = self.capitalize_next || (self.at_sentence_start && heard_upper);
                    let replacement = self.rules[rule_idx].replacement.clone();
                    let last_raw = self.buf[..end].chars().rev().find(|&c| c != '\u{0307}');
                    let want_cap =
                        cap && replacement.chars().next().is_some_and(char::is_lowercase);
                    self.emit_text(out, &replacement, want_cap);
                    if !replacement.is_empty() {
                        self.capitalize_next = false;
                    }
                    if let Some(c) = last_raw {
                        self.prev_char = Some(c);
                    }
                    self.buf.drain(..end);
                    return true;
                }
                Some(None) => {}
            }
        }

        // 2. Filler removal (with surrounding comma/space cleanup).
        if self.fillers.is_active() {
            let first = self.buf.chars().next().unwrap();
            if first == ',' {
                let mut ws_end = ','.len_utf8();
                while let Some(c) = self.buf[ws_end..].chars().next() {
                    if !c.is_whitespace() {
                        break;
                    }
                    ws_end += c.len_utf8();
                }
                if ws_end == self.buf.len() && !eof {
                    return false;
                }
                let prev_before_word = self.buf[..ws_end].chars().last();
                let w_end = word_end(&self.buf, ws_end);
                let word = &self.buf[ws_end..w_end];
                let maybe_filler = !word.is_empty()
                    && (self.fillers.is_filler(word)
                        || (w_end == self.buf.len() && !eof && self.fillers.could_be_prefix(word)));
                if maybe_filler {
                    if !self.rules.is_empty() {
                        match self.check_rules(&self.buf[ws_end..], prev_before_word, eof) {
                            None => return false,
                            Some(Some(_)) => {
                                // A replacement owns the word after the comma; emit the comma.
                                self.emit_one_char(out);
                                return true;
                            }
                            Some(None) => {}
                        }
                    }
                    if w_end == self.buf.len() && !eof {
                        return false;
                    }
                    if self.fillers.is_filler(word) {
                        let has_trailing_comma = self.buf[w_end..].starts_with(',');
                        let mut after = w_end + usize::from(has_trailing_comma);
                        while let Some(c) = self.buf[after..].chars().next() {
                            if !c.is_whitespace() {
                                break;
                            }
                            after += c.len_utf8();
                        }
                        if after == self.buf.len() && !eof {
                            return false;
                        }
                        let next_char = self.buf[after..].chars().next();
                        if next_char.is_none_or(is_closing_or_end_punct) {
                            self.buf.drain(..after);
                        } else if has_trailing_comma {
                            let had_space = ws_end > 1 || after > w_end + 1;
                            self.buf
                                .replace_range(..after, if had_space { ", " } else { "," });
                        } else {
                            self.buf.replace_range(..after, " ");
                        }
                        return true;
                    }
                }
            } else if first.is_whitespace() {
                let mut ws_end = 0;
                while let Some(c) = self.buf[ws_end..].chars().next() {
                    if !c.is_whitespace() {
                        break;
                    }
                    ws_end += c.len_utf8();
                }
                if ws_end == self.buf.len() && !eof {
                    return false;
                }
                let prev_before_word = self.buf[..ws_end].chars().last();
                let w_end = word_end(&self.buf, ws_end);
                let word = &self.buf[ws_end..w_end];
                let maybe_filler = !word.is_empty()
                    && (self.fillers.is_filler(word)
                        || (w_end == self.buf.len() && !eof && self.fillers.could_be_prefix(word)));
                if maybe_filler {
                    if !self.rules.is_empty() {
                        match self.check_rules(&self.buf[ws_end..], prev_before_word, eof) {
                            None => return false,
                            Some(Some(_)) => {
                                self.emit_one_char(out);
                                return true;
                            }
                            Some(None) => {}
                        }
                    }
                    if w_end == self.buf.len() && !eof {
                        return false;
                    }
                    if self.fillers.is_filler(word) {
                        let has_trailing_comma = self.buf[w_end..].starts_with(',');
                        let mut after = w_end + usize::from(has_trailing_comma);
                        while let Some(c) = self.buf[after..].chars().next() {
                            if !c.is_whitespace() {
                                break;
                            }
                            after += c.len_utf8();
                        }
                        if after == self.buf.len() && !eof {
                            return false;
                        }
                        if self.at_sentence_start
                            && word.chars().next().is_some_and(char::is_uppercase)
                        {
                            self.capitalize_next = true;
                        }
                        let next_char = self.buf[after..].chars().next();
                        if next_char.is_none_or(is_closing_or_end_punct) {
                            self.buf.drain(..after);
                        } else {
                            self.buf.replace_range(..after, " ");
                        }
                        return true;
                    }
                }
            } else if first.is_alphanumeric() && !self.prev_char.is_some_and(char::is_alphanumeric)
            {
                let w_end = word_end(&self.buf, 0);
                let word = &self.buf[..w_end];
                if w_end == self.buf.len() && !eof && self.fillers.could_be_prefix(word) {
                    return false;
                }
                if self.fillers.is_filler(word) {
                    let has_trailing_comma = self.buf[w_end..].starts_with(',');
                    let mut after = w_end + usize::from(has_trailing_comma);
                    while let Some(c) = self.buf[after..].chars().next() {
                        if !c.is_whitespace() {
                            break;
                        }
                        after += c.len_utf8();
                    }
                    if after == self.buf.len() && !eof {
                        return false;
                    }
                    if self.at_sentence_start && word.chars().next().is_some_and(char::is_uppercase)
                    {
                        self.capitalize_next = true;
                    }
                    self.buf.drain(..after);
                    return true;
                }
            }
        }

        // 3. Emit one character normally.
        self.emit_one_char(out);
        true
    }

    fn emit_one_char(&mut self, out: &mut String) {
        let c = self.buf.chars().next().unwrap();
        let len = c.len_utf8();
        if self.capitalize_next && c.is_lowercase() {
            self.emit_capital(out, c);
            self.capitalize_next = false;
        } else {
            out.push(c);
            self.update_sentence_state(c);
            if !c.is_whitespace() {
                self.capitalize_next = false;
            }
        }
        // Keep the preceding letter across a combining dot above so NFD `İ` stays one word.
        if c != '\u{0307}' {
            self.prev_char = Some(c);
        }
        self.buf.drain(..len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn langs(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn empty_table_and_no_fillers_hold_nothing_back() {
        let mut r = Replacer::new(&BTreeMap::new(), true, &[]);
        assert!(r.is_noop());
        assert_eq!(r.push("hel"), "hel");
        assert_eq!(r.push("lo "), "lo ");
        assert_eq!(r.push("um"), "um");
        assert_eq!(r.finish(), "");
    }

    #[test]
    fn whole_word_case_insensitive_multi_word_and_longest_match() {
        let map = table(&[
            ("cloud", "Claude"),
            ("cloud code", "Claude Code"),
            ("rust lang", "Rust"),
        ]);
        let r = Replacer::new(&map, false, &[]);
        assert_eq!(r.replace_all("cloud code"), "Claude Code");
        assert_eq!(r.replace_all("CLOUD   code"), "Claude Code");
        assert_eq!(r.replace_all("clouds and cloudy"), "clouds and cloudy");
        assert_eq!(r.replace_all("cloud, cloud'a!"), "Claude, Claude'a!");
        assert_eq!(r.replace_all("I love Rust  lang."), "I love Rust.");
    }

    #[test]
    fn replacement_result_is_not_replaced_again() {
        let map = table(&[("foo", "bar"), ("bar", "baz")]);
        let r = Replacer::new(&map, false, &[]);
        assert_eq!(r.replace_all("foo bar"), "bar baz");
    }

    #[test]
    fn turkish_i_variants_match_equally() {
        let map = table(&[("istanbul", "İstanbul"), ("işık", "Işık")]);
        let r = Replacer::new(&map, false, &[]);
        assert_eq!(
            r.replace_all("Istanbul ve ISTANBUL ve ıstanbul ve İSTANBUL"),
            "İstanbul ve İstanbul ve İstanbul ve İstanbul"
        );
        assert_eq!(
            r.replace_all("Işık ve ışık ve İŞIK ve işik"),
            "Işık ve Işık ve Işık ve Işık"
        );
        // NFD decomposed İ (I + U+0307).
        assert_eq!(r.replace_all("I\u{0307}stanbul"), "İstanbul");
    }

    #[test]
    fn unspaced_scripts_skip_whole_word_rule_at_that_edge() {
        let map = table(&[("東京", "Tokyo"), ("cloud", "Claude")]);
        let r = Replacer::new(&map, false, &[]);
        assert_eq!(r.replace_all("東京都に行く"), "Tokyo都に行く");
        assert_eq!(r.replace_all("我用cloud写代码"), "我用Claude写代码");
        assert_eq!(r.replace_all("clouds"), "clouds");
    }

    #[test]
    fn sentence_start_capitalizes_lowercase_replacement_only_when_heard_was_capitalized() {
        let map = table(&[("cloud code", "claude code"), ("ok", "okay")]);
        let r = Replacer::new(&map, false, &[]);
        assert_eq!(r.replace_all("Cloud code works."), "Claude code works.");
        assert_eq!(r.replace_all("cloud code works."), "claude code works.");
        assert_eq!(
            r.replace_all("Hi. Cloud code works."),
            "Hi. Claude code works."
        );
        assert_eq!(r.replace_all("Say Cloud code now."), "Say claude code now.");
        assert_eq!(r.replace_all("Done! Ok."), "Done! Okay.");
    }

    #[test]
    fn streaming_holds_back_only_potential_matches() {
        let map = table(&[("cloud", "Claude"), ("cloud code", "Claude Code")]);
        let mut r = Replacer::new(&map, false, &[]);
        assert_eq!(r.push("Hello"), "Hello");
        assert_eq!(r.push(" world"), " world");
        assert_eq!(r.push(" cloud"), " ");
        assert_eq!(r.push(" computing"), "Claude computing");
        assert_eq!(r.push(" cloud"), " ");
        assert_eq!(r.push(" code"), "");
        assert_eq!(r.push(" works"), "Claude Code works");
        assert_eq!(r.finish(), "");
    }

    #[test]
    fn fillers_by_language_and_cross_language_protection() {
        let en = Replacer::new(&BTreeMap::new(), true, &langs(&["en"]));
        assert_eq!(en.replace_all("Um, hello world."), "Hello world.");
        assert_eq!(
            en.replace_all("Hello. Um, how are you?"),
            "Hello. How are you?"
        );
        assert_eq!(
            en.replace_all("I think, um, we should go."),
            "I think, we should go."
        );
        assert_eq!(
            en.replace_all("I think um, we should go."),
            "I think we should go."
        );
        assert_eq!(
            en.replace_all("I think, um we should go."),
            "I think we should go."
        );
        assert_eq!(
            en.replace_all("I think um we should go."),
            "I think we should go."
        );
        assert_eq!(en.replace_all("I think, um."), "I think.");
        assert_eq!(en.replace_all("I think um."), "I think.");
        assert_eq!(en.replace_all("Um, uh, erm, hmm, okay."), "Okay.");
        assert_eq!(
            en.replace_all("umbrella and humming"),
            "umbrella and humming"
        );

        // German + English: `um` is a real German word so keep it; `uh` and `ähm` are removed.
        let en_de = Replacer::new(&BTreeMap::new(), true, &langs(&["en", "de"]));
        assert_eq!(
            en_de.replace_all("Wir treffen uns um fünf, ähm, uh, genau."),
            "Wir treffen uns um fünf, genau."
        );

        // Turkish fillers: 2+ `ı`, 3+ `e`, `hımm`; never single letters or Roman numerals.
        let tr = Replacer::new(&BTreeMap::new(), true, &langs(&["tr"]));
        assert_eq!(
            tr.replace_all("Iıı, bence, eee, hımm, gidelim."),
            "Bence, gidelim."
        );
        assert_eq!(tr.replace_all("ıı, evet"), "evet");
        assert_eq!(tr.replace_all("Iı, evet"), "Evet");
        assert_eq!(
            tr.replace_all("e ve ee ve II. Mehmet"),
            "e ve ee ve II. Mehmet"
        );

        // French fillers.
        assert_eq!(tr.replace_all("Eee, istanbul güzel."), "İstanbul güzel.");
        let both = Replacer::new(&BTreeMap::new(), true, &langs(&["en", "tr"]));
        assert_eq!(both.replace_all("Hmm, it works."), "It works.");
        let fr = Replacer::new(&BTreeMap::new(), true, &langs(&["fr"]));
        assert_eq!(
            fr.replace_all("Euh, je pense que oui."),
            "Je pense que oui."
        );

        // Empty languages: remove nothing.
        let none = Replacer::new(&BTreeMap::new(), true, &[]);
        assert_eq!(
            none.replace_all("Um, uh, ähm, euh, ııı"),
            "Um, uh, ähm, euh, ııı"
        );

        // Disabled remove_fillers: remove nothing.
        let off = Replacer::new(&BTreeMap::new(), false, &langs(&["en"]));
        assert_eq!(off.replace_all("Um, hello."), "Um, hello.");
    }

    #[test]
    fn filler_before_replacement_preserves_sentence_capitalization() {
        let map = table(&[("cloud code", "claude code")]);
        let r = Replacer::new(&map, true, &langs(&["en"]));
        assert_eq!(r.replace_all("Um, cloud code works."), "Claude code works.");
        assert_eq!(
            r.replace_all("Hi. Um, cloud code works."),
            "Hi. Claude code works."
        );
    }

    #[test]
    fn replacement_takes_precedence_over_filler() {
        let map = table(&[("um", "UM"), ("uh oh", "oh no")]);
        let r = Replacer::new(&map, true, &langs(&["en"]));
        assert_eq!(r.replace_all("Hello um world"), "Hello UM world");
        assert_eq!(r.replace_all("Hello, uh oh."), "Hello, oh no.");
    }

    #[test]
    fn fuzz_like_random_strings_and_splits_match_whole_text() {
        let alphabet: &[&str] = &[
            " ", "  ", ",", ".", "!", "?", "'", "a", "b", "u", "m", "h", "U", "M", "ı", "I", "İ",
            "i", "e", "E", "ä", "ö", "東", "京", "um", "uh", "cloud", "code", "\u{0307}",
        ];
        let map = table(&[
            ("u", "U"),
            ("um bridge", "Um Bridge"),
            ("cloud", "Claude"),
            ("cloud code", "Claude Code"),
            ("i", "İ"),
            ("東京", "Tokyo"),
            (", um", "X"),
        ]);
        let configs = [
            Replacer::new(&map, true, &langs(&["en", "tr", "de", "fr"])),
            Replacer::new(&BTreeMap::new(), true, &langs(&["en", "tr", "de", "fr"])),
        ];
        let mut rng = Rng(0xdead_beef_cafe_babe);
        for base in &configs {
            for case in 0..200 {
                let len = (rng.next() as usize % 24) + 1;
                let mut text = String::new();
                for _ in 0..len {
                    text.push_str(alphabet[rng.next() as usize % alphabet.len()]);
                }
                let expected = base.replace_all(&text);
                let boundaries: Vec<usize> = text
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain(std::iter::once(text.len()))
                    .collect();
                let mut r = base.clone();
                let mut got = String::new();
                let mut idx = 0;
                while idx + 1 < boundaries.len() {
                    let rem = boundaries.len() - 1 - idx;
                    let step = (rng.next() as usize % rem.min(4)) + 1;
                    let next = idx + step;
                    got.push_str(&r.push(&text[boundaries[idx]..boundaries[next]]));
                    idx = next;
                }
                got.push_str(&r.finish());
                assert_eq!(got, expected, "case {case} mismatch on {text:?}");
            }
        }
    }

    /// Plain xorshift64 PRNG with a fixed seed so randomized streaming tests need no extra crate.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    #[test]
    fn random_splits_always_match_whole_text_replacement() {
        let map = table(&[
            ("cloud", "Claude"),
            ("cloud code", "Claude Code"),
            ("cloud code cli", "Claude Code CLI"),
            ("istanbul", "İstanbul"),
            ("foo", "bar"),
            ("bar", "baz"),
            ("東京", "Tokyo"),
            ("um bridge", "Um Bridge"),
        ]);
        let configs = [
            Replacer::new(&map, false, &[]),
            Replacer::new(&map, true, &langs(&["en"])),
            Replacer::new(&map, true, &langs(&["en", "de"])),
            Replacer::new(&map, true, &langs(&["en", "tr", "fr"])),
            Replacer::new(&BTreeMap::new(), true, &langs(&["en", "tr"])),
        ];
        let samples = [
            "Um, cloud code works in Istanbul. Uh, cloud code cli too!",
            "Hello, um, uh, cloud, clouds, cloud'a, and cloud   code.",
            "Iıı, İSTANBUL ve I\u{0307}stanbul, eee, hımm, güzel.",
            "Foo bar, um, foo, um.",
            "東京都で我用cloud code写代码。",
            "Hello, um bridge and um, uh, world.",
            "Euh, wir treffen uns um fünf, um, uhm, genau.",
            "Um, uh.",
            "  Um,  cloud code  ",
            "",
        ];
        let mut rng = Rng(0x5eed_cafe_1234_5678);
        for base in &configs {
            for sample in samples {
                let expected = base.replace_all(sample);
                let boundaries: Vec<usize> = sample
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain(std::iter::once(sample.len()))
                    .collect();

                // 1. Single-char splits.
                let mut r = base.clone();
                let mut got = String::new();
                for w in boundaries.windows(2) {
                    got.push_str(&r.push(&sample[w[0]..w[1]]));
                }
                got.push_str(&r.finish());
                assert_eq!(got, expected, "1-char split mismatch on {sample:?}");

                // 2. 40 random splits per sample/config.
                for trial in 0..40 {
                    let mut r = base.clone();
                    let mut got = String::new();
                    let mut idx = 0;
                    while idx + 1 < boundaries.len() {
                        let remaining = boundaries.len() - 1 - idx;
                        let step = (rng.next() as usize % remaining.min(7)) + 1;
                        let next = idx + step;
                        got.push_str(&r.push(&sample[boundaries[idx]..boundaries[next]]));
                        idx = next;
                    }
                    got.push_str(&r.finish());
                    assert_eq!(got, expected, "random split {trial} mismatch on {sample:?}");
                }
            }
        }
    }
}

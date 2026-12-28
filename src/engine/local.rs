//! Offline recognition with sherpa-onnx. Speech is cut at pauses, so finished sentences show up
//! while the user is still talking.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector,
};
use tokio::sync::mpsc::UnboundedSender;

use super::{Audio, SAMPLE_RATE, Update, joined, models};
use crate::config::{COMMAND, Config};

const RATE: usize = SAMPLE_RATE as usize;
/// What the speech detector takes at a time.
const WINDOW: usize = 512;
/// Kept from before speech was noticed, so the first word is whole.
const LEAD: usize = RATE / 2;
/// Whisper reads at most 30 s at once.
const LONGEST: usize = 28 * RATE;

type Loaded = (String, Arc<OfflineRecognizer>);
/// Stays in memory between dictations.
static CACHE: Mutex<Option<Loaded>> = Mutex::new(None);

pub async fn transcribe(
    config: &Config,
    audio: Audio,
    updates: UnboundedSender<Update>,
) -> Result<String> {
    let config = config.clone();
    tokio::task::spawn_blocking(move || run(&config, audio, updates))
        .await
        .map_err(|e| anyhow!("the offline engine stopped: {e}"))?
}

/// Loads the model ahead of the first dictation.
pub fn warm_up(config: &Config) -> Result<()> {
    recognizer(config).map(drop)
}

fn threads(wanted: usize) -> i32 {
    match wanted {
        0 => num_cpus::get_physical().clamp(1, 8) as i32,
        n => n.min(256) as i32,
    }
}

fn recognizer(config: &Config) -> Result<Arc<OfflineRecognizer>> {
    let model = models::choose(config)?;
    let language = models::language(model, config)?;
    if !models::is_installed(model) {
        bail!(
            "model {0} is not installed. Run: {COMMAND} models download {0}",
            model.name
        );
    }
    let threads = threads(config.local.threads);
    let key = format!("{} {language} {threads}", model.name);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cached, recognizer)) = cache.as_ref()
        && *cached == key
    {
        return Ok(recognizer.clone());
    }
    // Frees the old model before the new one takes its memory.
    *cache = None;
    let settings = settings(
        model.name,
        &models::models_dir().join(model.name),
        language,
        threads,
    );
    let recognizer = Arc::new(OfflineRecognizer::create(&settings).with_context(|| {
        format!(
            "cannot load model {0}. Run: {COMMAND} models remove {0}, then: {COMMAND} models download {0}",
            model.name
        )
    })?);
    *cache = Some((key, recognizer.clone()));
    Ok(recognizer)
}

fn settings(name: &str, dir: &Path, language: String, threads: i32) -> OfflineRecognizerConfig {
    let file = |f: &str| Some(dir.join(f).to_string_lossy().into_owned());
    let mut c = OfflineRecognizerConfig::default();
    let m = &mut c.model_config;
    m.num_threads = threads;
    m.provider = Some("cpu".into());
    m.tokens = file("tokens.txt");
    if let Some(size) = name.strip_prefix("whisper-") {
        m.tokens = file(&format!("{size}-tokens.txt"));
        m.whisper.encoder = file(&format!("{size}-encoder.int8.onnx"));
        m.whisper.decoder = file(&format!("{size}-decoder.int8.onnx"));
        m.whisper.language = Some(language);
        m.whisper.task = Some("transcribe".into());
    } else if name == "sense-voice" {
        m.sense_voice.model = file("model.int8.onnx");
        m.sense_voice.language = Some(if language.is_empty() {
            "auto".into()
        } else {
            language
        });
        m.sense_voice.use_itn = true;
    } else {
        m.transducer.encoder = file("encoder.int8.onnx");
        m.transducer.decoder = file("decoder.int8.onnx");
        m.transducer.joiner = file("joiner.int8.onnx");
        m.model_type = Some("nemo_transducer".into());
    }
    c
}

/// Cuts the recording into stretches of speech; silence is never handed to the model.
#[derive(Default)]
struct Splitter {
    held: Vec<f32>,
    speaking: bool,
}

impl Splitter {
    /// Takes the next audio and whether the detector hears speech in it.
    fn push(&mut self, samples: &[f32], speech: bool) -> Option<Vec<f32>> {
        self.held.extend_from_slice(samples);
        if speech {
            self.speaking = true;
            return (self.held.len() >= LONGEST).then(|| {
                let rest = self.held.split_off(quietest(&self.held));
                std::mem::replace(&mut self.held, rest)
            });
        }
        if self.speaking {
            self.speaking = false;
            return Some(std::mem::take(&mut self.held));
        }
        let extra = self.held.len().saturating_sub(LEAD);
        self.held.drain(..extra);
        None
    }

    fn finish(&mut self) -> Option<Vec<f32>> {
        let held = std::mem::take(&mut self.held);
        std::mem::take(&mut self.speaking).then_some(held)
    }
}

/// The middle of the quietest tenth of a second in the second half.
fn quietest(samples: &[f32]) -> usize {
    let frame = RATE / 10;
    let energy = |at: &usize| samples[*at..*at + frame].iter().map(|s| s * s).sum::<f32>();
    (samples.len() / 2..samples.len() - frame)
        .step_by(frame / 2)
        .min_by(|a, b| energy(a).total_cmp(&energy(b)))
        .map_or(samples.len(), |at| at + frame / 2)
}

fn decode(recognizer: &OfflineRecognizer, samples: &[f32]) -> Result<String> {
    let stream = recognizer.create_stream();
    // Whisper only: the defaults (6 a second, half the context) drop the end of fast speech.
    stream.set_option("max_tokens_per_second", "20");
    stream.set_option("max_context_tokens", "-1");
    stream.accept_waveform(SAMPLE_RATE as i32, samples);
    recognizer.decode(&stream);
    let result = stream
        .get_result()
        .context("the offline model gave no result")?;
    Ok(result.text.trim().to_string())
}

fn run(config: &Config, mut audio: Audio, updates: UnboundedSender<Update>) -> Result<String> {
    let recognizer = recognizer(config)?;
    let vad_config = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(models::vad_path().to_string_lossy().into_owned()),
            threshold: 0.5,
            min_silence_duration: 0.5,
            min_speech_duration: 0.15,
            window_size: WINDOW as i32,
            max_speech_duration: 3600.0,
        },
        sample_rate: SAMPLE_RATE as i32,
        num_threads: 1,
        ..VadModelConfig::default()
    };
    let vad = VoiceActivityDetector::create(&vad_config, 60.0).with_context(|| {
        format!("cannot load the speech detector. Run: {COMMAND} models download")
    })?;
    let mut splitter = Splitter::default();
    let mut pending: Vec<f32> = Vec::new();
    let mut text = String::new();
    let mut say = |segment: Vec<f32>| -> Result<()> {
        let part = joined(&text, &decode(&recognizer, &segment)?);
        if !part.is_empty() {
            text.push_str(&part);
            let _ = updates.send(Update {
                confirmed: part,
                utterance_done: true,
                ..Update::default()
            });
        }
        Ok(())
    };
    while let Some(chunk) = audio.blocking_recv() {
        pending.extend(chunk.iter().map(|&s| f32::from(s) / 32768.0));
        let whole = pending.len() - pending.len() % WINDOW;
        for window in pending[..whole].chunks(WINDOW) {
            vad.accept_waveform(window);
            let speech = vad.detected();
            // Only the yes or no is used; the detector's own segments are dropped.
            while !vad.is_empty() {
                vad.pop();
            }
            if let Some(segment) = splitter.push(window, speech) {
                say(segment)?;
            }
        }
        pending.drain(..whole);
    }
    if let Some(mut segment) = splitter.finish() {
        segment.extend_from_slice(&pending);
        say(segment)?;
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_split_and_silence_is_dropped() {
        let mut s = Splitter::default();
        for _ in 0..100 {
            assert_eq!(s.push(&[0.0; WINDOW], false), None);
        }
        assert_eq!(s.finish(), None);
        s.push(&[0.0; 2 * RATE], false);
        s.push(&[0.3; RATE], true);
        let segment = s.push(&[0.0; 100], false).unwrap();
        assert_eq!(segment.len(), 8000 + 16000 + 100);
    }

    #[test]
    fn long_speech_is_cut_where_it_is_quietest() {
        let mut speech = vec![0.5; 28 * 16000];
        speech[20 * 16000..20 * 16000 + 1600].fill(0.0);
        let mut s = Splitter::default();
        let first = s.push(&speech, true).unwrap();
        assert_eq!(first.len(), 20 * 16000 + 800);
        assert_eq!(s.finish().unwrap().len(), 8 * 16000 - 800);
    }

    #[test]
    fn a_language_the_model_does_not_know_never_reaches_it() {
        let refused = |model: &str, language: &str| {
            let mut config = Config::default();
            config.local.model = model.into();
            config.languages = vec![language.into()];
            recognizer(&config)
                .err()
                .unwrap()
                .to_string()
                .contains("does not know the language")
        };
        assert!(refused("auto", "jp"));
        assert!(refused("whisper-small", "yue"));
        assert!(!refused("whisper-small-not-there", "ja"));
    }

    /// Set DICTATE_TEST_WAV to a 16 kHz WAV file; the model must already be downloaded.
    #[tokio::test]
    #[ignore = "needs a downloaded model and a recording"]
    async fn a_real_model_hears_the_recording() {
        let path = std::env::var("DICTATE_TEST_WAV").expect("set DICTATE_TEST_WAV");
        let samples = crate::audio::read_wav(&std::fs::read(path).unwrap()).unwrap();
        let (tx, audio) = tokio::sync::mpsc::unbounded_channel();
        let (updates, _keep) = tokio::sync::mpsc::unbounded_channel();
        tx.send(samples).unwrap();
        drop(tx);
        let text = transcribe(&Config::load().unwrap(), audio, updates)
            .await
            .unwrap();
        assert!(!text.is_empty());
        println!("{text}");
    }
}

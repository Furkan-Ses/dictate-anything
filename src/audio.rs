//! Records the microphone and hands on 16 kHz mono samples.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio::sync::mpsc::UnboundedSender;

use crate::config::COMMAND;
use crate::engine::SAMPLE_RATE;

/// Loudness from 0 to 1 for the indicator, written by the audio thread.
#[derive(Debug, Clone, Default)]
pub struct Level(Arc<AtomicU32>);

impl Level {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, level: f32) {
        self.0.store(level.to_bits(), Ordering::Relaxed);
    }
}

/// A running recording. Dropping it stops the microphone and closes the sample channel.
pub struct Recorder {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    pub fn start(
        microphone: Option<&str>,
        level: Level,
        samples: UnboundedSender<Vec<i16>>,
        lost: impl Fn(String) + Send + 'static,
    ) -> Result<Self> {
        let wanted = microphone.map(str::to_string);
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready_tx, ready) = mpsc::channel::<Result<()>>();
        // The audio stream may not move between threads on every system, so it lives in its own.
        let thread = std::thread::Builder::new()
            .name("microphone".into())
            .spawn(
                move || match open(wanted.as_deref(), level.clone(), samples, lost) {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = stopped.recv();
                        drop(stream);
                        level.set(0.0);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                },
            )?;
        ready
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("the microphone does not answer. Reconnect it and try again"))??;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn find_device(wanted: Option<&str>) -> Result<cpal::Device> {
    let host = cpal::default_host();
    let Some(wanted) = wanted else {
        return host.default_input_device().context(
            "no microphone found. Connect one, or choose it in the system's sound settings",
        );
    };
    host.input_devices()?
        .find(|d| device_name(d) == wanted)
        .with_context(|| {
            format!(
                "microphone '{wanted}' is not connected. Connect it, or use the system's default: \
                 {COMMAND} config set microphone none, then {COMMAND} service install"
            )
        })
}

/// Whether no more sound comes after this error.
fn ends_recording(error: cpal::ErrorKind) -> bool {
    use cpal::ErrorKind::{DeviceBusy, DeviceChanged, RealtimeDenied, StreamInvalidated, Xrun};
    match error {
        Xrun | DeviceBusy | DeviceChanged | RealtimeDenied => false,
        // On Windows it means another default microphone; the recording goes on with the old one.
        StreamInvalidated => !cfg!(windows),
        _ => true,
    }
}

fn device_name(device: &cpal::Device) -> String {
    device
        .description()
        .map_or_else(|_| "unknown".into(), |d| d.name().to_string())
}

/// ALSA also lists its converters and other sound servers as if they were devices.
fn is_plugin(name: &str) -> bool {
    let starts = ["Plugin ", "Rate Converter Plugin ", "Discard all samples "];
    let is = ["Open Sound System", "JACK Audio Connection Kit"];
    starts.iter().any(|s| name.starts_with(s)) || is.contains(&name)
}

/// Name of the microphone in use and all others.
pub fn microphones(wanted: Option<&str>) -> Result<(String, Vec<String>)> {
    let current = device_name(&find_device(wanted)?);
    let mut all: Vec<String> = cpal::default_host()
        .input_devices()?
        .map(|d| device_name(&d))
        .filter(|name| !is_plugin(name))
        .collect();
    all.sort();
    all.dedup();
    Ok((current, all))
}

fn open(
    wanted: Option<&str>,
    level: Level,
    samples: UnboundedSender<Vec<i16>>,
    lost: impl Fn(String) + Send + 'static,
) -> Result<cpal::Stream> {
    let device = find_device(wanted)?;
    let config = device
        .default_input_config()
        .context("the microphone cannot be opened. Is another app blocking it?")?;
    let channels = usize::from(config.channels());
    let mut convert = Converter::new(config.sample_rate(), channels);
    let mut meter = Meter::default();
    let mut on_samples = move |data: &[f32]| {
        let out = convert.push(data);
        if !out.is_empty() {
            level.set(meter.update(&out));
            let _ = samples.send(out);
        }
    };
    let on_error = move |e: cpal::Error| {
        tracing::warn!("microphone: {e}");
        if ends_recording(e.kind()) {
            lost(e.to_string());
        }
    };
    let stream_config = config.config();
    macro_rules! stream {
        ($sample:ty, $to_f32:expr) => {{
            let mut buffer = Vec::new();
            device.build_input_stream(
                stream_config,
                move |data: &[$sample], _: &_| {
                    buffer.clear();
                    buffer.extend(data.iter().map($to_f32));
                    on_samples(&buffer);
                },
                on_error,
                None,
            )?
        }};
    }
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => stream!(f32, |s| *s),
        cpal::SampleFormat::I16 => stream!(i16, |s| f32::from(*s) / 32768.0),
        cpal::SampleFormat::I32 => stream!(i32, |s| *s as f32 / 2_147_483_648.0),
        cpal::SampleFormat::U8 => stream!(u8, |s| (f32::from(*s) - 128.0) / 128.0),
        other => bail!("the microphone uses an unsupported sample format ({other})"),
    };
    stream.play()?;
    Ok(stream)
}

/// Mixes to mono and resamples to 16 kHz with a windowed-sinc low-pass, so that high notes do not
/// fold back into speech.
pub struct Converter {
    channels: usize,
    step: f64,
    cutoff: f64,
    /// Input samples on each side that contribute to one output sample.
    reach: usize,
    input: Vec<f32>,
    /// Position of the next output sample, counted in input samples from the start of `input`.
    next: f64,
}

impl Converter {
    pub fn new(rate: u32, channels: usize) -> Self {
        let step = f64::from(rate.max(1)) / f64::from(SAMPLE_RATE);
        let cutoff = (1.0 / step).min(1.0) * 0.95;
        let reach = (12.0 / cutoff).ceil() as usize;
        Self {
            channels: channels.max(1),
            step,
            cutoff,
            reach,
            input: vec![0.0; reach],
            next: reach as f64,
        }
    }

    pub fn push(&mut self, data: &[f32]) -> Vec<i16> {
        let mono = |f: &[f32]| f.iter().sum::<f32>() / f.len() as f32;
        self.input
            .extend(data.chunks_exact(self.channels).map(mono));
        let to_i16 = |v: f32| (v * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        let mut out = Vec::new();
        while (self.next as usize) + self.reach + 1 < self.input.len() {
            let center = self.next as usize;
            let mut sum = 0.0;
            let mut weight = 0.0;
            for i in center.saturating_sub(self.reach)..=center + self.reach {
                let w = self.kernel(i as f64 - self.next);
                sum += f64::from(self.input[i]) * w;
                weight += w;
            }
            out.push(to_i16((sum / weight) as f32));
            self.next += self.step;
        }
        let used = (self.next as usize).saturating_sub(self.reach);
        self.input.drain(..used);
        self.next -= used as f64;
        out
    }

    fn kernel(&self, distance: f64) -> f64 {
        use std::f64::consts::PI;
        let x = distance * self.cutoff;
        let window =
            0.5 + 0.5 * (PI * (distance / (self.reach as f64 + 1.0)).clamp(-1.0, 1.0)).cos();
        if x.abs() < 1e-9 {
            window
        } else {
            (PI * x).sin() / (PI * x) * window
        }
    }
}

/// Follows the room's noise and the voice's peak, so the indicator reacts the same to a quiet
/// headset and a loud desk microphone.
struct Meter {
    floor: Option<f32>,
    peak: f32,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            floor: None,
            peak: -30.0,
        }
    }
}

impl Meter {
    fn update(&mut self, samples: &[i16]) -> f32 {
        let sum: f32 = samples
            .iter()
            .map(|s| (f32::from(*s) / 32768.0).powi(2))
            .sum();
        let db = 10.0 * (sum / samples.len() as f32 + 1e-9).log10();
        let floor = self.floor.get_or_insert(db.clamp(-70.0, -45.0));
        *floor += (db.clamp(-75.0, -30.0) - *floor) * if db < *floor { 0.2 } else { 0.002 };
        self.peak = (self.peak - 0.02).max(db).max(*floor + 24.0);
        ((db - *floor - 6.0) / (self.peak - *floor - 6.0)).clamp(0.0, 1.0)
    }
}

/// Reads a 16-bit PCM WAV file of any rate and channel count.
pub fn read_wav(bytes: &[u8]) -> Result<Vec<i16>> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(bytes.get(i..i + 2)?.try_into().ok()?));
    let u32_at = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        bail!("not a WAV file");
    }
    let mut at = 12;
    let mut format = None;
    while let (Some(id), Some(size)) = (bytes.get(at..at + 4), u32_at(at + 4)) {
        let body = at + 8;
        match id {
            b"fmt " if size >= 16 => {
                format = Some((
                    u16_at(body),
                    u16_at(body + 2),
                    u32_at(body + 4),
                    u16_at(body + 14),
                ));
            }
            b"data" => {
                let Some((Some(1), Some(channels), Some(rate), Some(16))) = format else {
                    bail!("only 16-bit PCM WAV files are supported");
                };
                if !(1..=16).contains(&channels) || !(8_000..=384_000).contains(&rate) {
                    bail!("the WAV header is broken");
                }
                let end = body.saturating_add(size as usize).min(bytes.len());
                let samples: Vec<f32> = bytes[body..end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
                    .collect();
                let mut convert = Converter::new(rate, usize::from(channels));
                let mut out = convert.push(&samples);
                out.extend(convert.push(&vec![0.0; (convert.reach + 2) * usize::from(channels)]));
                let frames = samples.len() / usize::from(channels);
                out.truncate((frames as f64 / convert.step).ceil() as usize);
                return Ok(out);
            }
            _ => {}
        }
        at = body
            .saturating_add(size as usize)
            .saturating_add(size as usize & 1);
    }
    bail!("the WAV file has no audio")
}

/// Wraps 16 kHz mono samples in a WAV header.
pub fn write_wav(samples: &[i16]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend(b"RIFF");
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(SAMPLE_RATE.to_le_bytes());
    out.extend((SAMPLE_RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f32, channels: usize) -> Vec<f32> {
        (0..rate as usize)
            .flat_map(|i| {
                let v = 0.5 * (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin();
                std::iter::repeat_n(v, channels)
            })
            .collect()
    }

    fn rms(s: &[i16]) -> f32 {
        (s.iter()
            .map(|v| (f32::from(*v) / 32768.0).powi(2))
            .sum::<f32>()
            / s.len() as f32)
            .sqrt()
    }

    #[test]
    fn only_a_lost_microphone_ends_the_recording() {
        assert!(ends_recording(cpal::ErrorKind::DeviceNotAvailable));
        assert!(!ends_recording(cpal::ErrorKind::Xrun));
        assert!(!ends_recording(cpal::ErrorKind::DeviceChanged));
    }

    #[test]
    fn resampling_keeps_speech_and_removes_what_would_fold_back() {
        for rate in [16_000, 44_100, 48_000, 8_000] {
            let mut c = Converter::new(rate, 2);
            let out: Vec<i16> = tone(rate, 1000.0, 2)
                .chunks(882)
                .flat_map(|b| c.push(b))
                .collect();
            assert!(
                (15_900..=16_000).contains(&out.len()),
                "{rate}: {}",
                out.len()
            );
            assert!(
                (rms(&out[400..]) - 0.354).abs() < 0.01,
                "{rate}: {}",
                rms(&out[400..])
            );
        }
        let high = Converter::new(48_000, 1).push(&tone(48_000, 11_000.0, 1));
        assert!(
            rms(&high[400..15_000]) < 0.003,
            "{}",
            rms(&high[400..15_000])
        );
    }

    #[test]
    fn wav_round_trip_and_broken_files() {
        let samples: Vec<i16> = (0..1600)
            .map(|i| ((i as f32 * 0.2).sin() * 9000.0) as i16)
            .collect();
        let back = read_wav(&write_wav(&samples)).unwrap();
        assert_eq!(back.len(), samples.len());
        assert!(
            back[100..1500]
                .iter()
                .zip(&samples[100..])
                .all(|(a, b)| (a - b).abs() < 90)
        );
        assert!(read_wav(b"RIFF").is_err());
        assert!(read_wav(b"RIFF\0\0\0\0WAVEfmt \xff\xff\xff\xff").is_err());
    }

    #[test]
    fn the_meter_separates_voice_from_noise() {
        let mut m = Meter::default();
        let quiet = vec![30i16; 160];
        let loud: Vec<i16> = (0..160)
            .map(|i| if i % 2 == 0 { 6000 } else { -6000 })
            .collect();
        for _ in 0..50 {
            m.update(&quiet);
        }
        assert!(m.update(&quiet) < 0.05);
        assert!(m.update(&loud) > 0.8);
    }

    #[test]
    fn crafted_wav_headers_are_rejected() {
        // 56 bytes of samples claiming 1 Hz would amplify 16,000x without rate bounds.
        let mut wav = write_wav(&[1000; 28]);
        wav[24..28].copy_from_slice(&1u32.to_le_bytes());
        assert!(read_wav(&wav).is_err(), "1 Hz WAV must be rejected");

        // Non-PCM format tag (3 = IEEE float).
        let mut float_wav = write_wav(&[0; 16]);
        float_wav[20..22].copy_from_slice(&3u16.to_le_bytes());
        assert!(
            read_wav(&float_wav).is_err(),
            "non-PCM WAV must be rejected"
        );

        // Truncated fmt chunk (< 16 bytes) must not read into the following chunk.
        let mut short_fmt = Vec::new();
        short_fmt.extend(b"RIFF");
        short_fmt.extend(60u32.to_le_bytes());
        short_fmt.extend(b"WAVEfmt ");
        short_fmt.extend(8u32.to_le_bytes());
        short_fmt.extend([1, 0, 1, 0]);
        short_fmt.extend(16_000u32.to_le_bytes());
        short_fmt.extend(b"data");
        short_fmt.extend(16u32.to_le_bytes());
        short_fmt.extend([0u8; 16]);
        assert!(read_wav(&short_fmt).is_err());

        // Zero sample rate passed directly to Converter::new must not loop infinitely.
        let mut zero = Converter::new(0, 1);
        let _ = zero.push(&[0.0; 64]);
    }
}

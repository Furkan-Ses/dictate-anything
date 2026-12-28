//! The offline models that can be downloaded, and which one fits which language.

use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

use crate::config::{COMMAND, Config, EngineKind, data_dir};

#[derive(Debug, Clone, serde::Serialize)]
pub struct Model {
    pub name: &'static str,
    /// Two-letter codes.
    pub languages: &'static [&'static str],
    pub download_mb: u32,
    pub licence: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

const PARAKEET: &[&str] = &[
    "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "lt", "lv", "mt",
    "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk",
];
const SENSE_VOICE: &[&str] = &["zh", "en", "ja", "ko", "yue"];
const WHISPER: &[&str] = &[
    "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "bo", "br", "bs", "ca", "cs", "cy", "da",
    "de", "el", "en", "es", "et", "eu", "fa", "fi", "fo", "fr", "gl", "gu", "ha", "haw", "he",
    "hi", "hr", "ht", "hu", "hy", "id", "is", "it", "ja", "jw", "ka", "kk", "km", "kn", "ko", "la",
    "lb", "ln", "lo", "lt", "lv", "mg", "mi", "mk", "ml", "mn", "mr", "ms", "mt", "my", "ne", "nl",
    "nn", "no", "oc", "pa", "pl", "ps", "pt", "ro", "ru", "sa", "sd", "si", "sk", "sl", "sn", "so",
    "sq", "sr", "su", "sv", "sw", "ta", "te", "tg", "th", "tk", "tl", "tr", "tt", "uk", "ur", "uz",
    "vi", "yi", "yo", "zh", "yue",
];
/// Only turbo knows Cantonese, the last one.
const WHISPER_OLDER: &[&str] = WHISPER.split_at(WHISPER.len() - 1).0;

macro_rules! release {
    ($file:literal) => {
        concat!(
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/",
            $file
        )
    };
}

/// Needed by every model to find speech; fetched along with the first one.
const VAD_URL: &str = release!("silero_vad.onnx");
const VAD_SHA256: &str = "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6";
const VAD_MAX_BYTES: u64 = 16 * 1024 * 1024;
const MODEL_SIZE_MARGIN_MB: u64 = 64;

pub const MODELS: &[Model] = &[
    Model {
        name: "parakeet-v3",
        languages: PARAKEET,
        download_mb: 488,
        licence: "CC-BY-4.0 (NVIDIA Parakeet TDT 0.6b v3)",
        url: release!("sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2"),
        sha256: "45894326b0394a80b928be7f80dad937e94275acd0ebbd8de356c95f4d539f9d",
    },
    Model {
        name: "whisper-turbo",
        languages: WHISPER,
        download_mb: 564,
        licence: "MIT (OpenAI Whisper)",
        url: release!("sherpa-onnx-whisper-turbo.tar.bz2"),
        sha256: "b11acbbcd660b44a8e0df33724feb5aaa709cf65668f2823d59f656312544f22",
    },
    Model {
        name: "whisper-small",
        languages: WHISPER_OLDER,
        download_mb: 639,
        licence: "MIT (OpenAI Whisper)",
        url: release!("sherpa-onnx-whisper-small.tar.bz2"),
        sha256: "486a46afbb7ba798507190ffe02fea2dd726049af212e774537efac6afb210a6",
    },
    Model {
        name: "whisper-base",
        languages: WHISPER_OLDER,
        download_mb: 208,
        licence: "MIT (OpenAI Whisper)",
        url: release!("sherpa-onnx-whisper-base.tar.bz2"),
        sha256: "911b2083efd7c0dca2ac3b358b75222660dc09fb716d64fbfc417ba6c99ff3de",
    },
    // The 2025-09-09 archive returned garbled English in our benchmark, so stay on this one.
    Model {
        name: "sense-voice",
        languages: SENSE_VOICE,
        download_mb: 163,
        licence: "FunASR Model License 1.1 (SenseVoiceSmall, FunAudioLLM)",
        url: release!("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2"),
        sha256: "7d1efa2138a65b0b488df37f8b89e3d91a60676e416f515b952358d83dfd347e",
    },
];

fn named(name: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.name == name)
}

/// The model the settings ask for; `auto` picks by language.
pub fn choose(config: &Config) -> Result<&'static Model> {
    let wanted = config.local.model.as_str();
    if wanted != "auto" {
        return named(wanted)
            .with_context(|| format!("no model named '{wanted}'. See: {COMMAND} models list"));
    }
    // The whole rule for `auto`, in order of preference.
    let speaks_only = |set: &[&str]| {
        !config.languages.is_empty() && config.languages.iter().all(|l| set.contains(&l.as_str()))
    };
    let name = if speaks_only(PARAKEET) {
        "parakeet-v3"
    } else if speaks_only(&["zh", "yue", "en"]) {
        // It also knows Japanese and Korean, but Whisper turbo made clearly fewer mistakes there.
        "sense-voice"
    } else {
        "whisper-turbo"
    };
    named(name).context("model table is incomplete")
}

/// The language to tell the model, empty if it has to detect it. Whisper ends the whole program
/// when it is given one it does not know.
pub fn language(model: &Model, config: &Config) -> Result<String> {
    match config.languages.as_slice() {
        [one] if !model.languages.contains(&one.as_str()) => bail!(
            "the offline model {} does not know the language '{one}'. See: {COMMAND} models list. \
             Then run: {COMMAND} config set languages <code>, or choose a cloud engine: \
             {COMMAND} settings",
            model.name
        ),
        [one] => Ok(one.clone()),
        _ => Ok(String::new()),
    }
}

/// Refuses a language the offline engine cannot take, if that is the engine in use.
pub fn check_language(config: &Config) -> Result<()> {
    if config.engine == EngineKind::Local {
        language(choose(config)?, config)?;
    }
    Ok(())
}

pub(crate) fn models_dir() -> PathBuf {
    data_dir().join("models")
}

pub(crate) fn vad_path() -> PathBuf {
    models_dir().join("silero_vad.onnx")
}

pub fn is_installed(model: &Model) -> bool {
    models_dir().join(model.name).is_dir() && vad_path().is_file()
}

/// Downloads, checks and unpacks a model. `progress` receives bytes done and bytes in total.
pub async fn download(model: &Model, mut progress: impl FnMut(u64, u64)) -> Result<()> {
    crate::config::create_private_dir(&data_dir())?;
    let dir = models_dir();
    crate::config::create_private_dir(&dir)?;
    let client = client(true)?;
    if !vad_path().is_file() {
        let part = dir.join("silero_vad.part");
        fetch(
            &client,
            VAD_URL,
            VAD_SHA256,
            VAD_MAX_BYTES,
            &part,
            |_, _| {},
        )
        .await?;
        std::fs::rename(&part, vad_path()).context("cannot store the speech detector")?;
    }
    let max_bytes = (u64::from(model.download_mb) + MODEL_SIZE_MARGIN_MB) * 1024 * 1024;
    install(
        &client,
        model.url,
        model.sha256,
        max_bytes,
        &dir,
        model.name,
        &mut progress,
    )
    .await
}

pub fn remove(model: &Model) -> Result<()> {
    let dir = models_dir().join(model.name);
    match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("cannot remove {}", dir.display()))
        }
        _ => Ok(()),
    }
}

fn client(https_only: bool) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .https_only(https_only)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .context("cannot set up the download")
}

async fn install(
    client: &reqwest::Client,
    url: &str,
    sha256: &str,
    max_bytes: u64,
    dir: &Path,
    name: &str,
    progress: &mut impl FnMut(u64, u64),
) -> Result<()> {
    let part = dir.join(format!("{name}.part"));
    fetch(client, url, sha256, max_bytes, &part, progress).await?;
    let (archive, temp, target) = (
        part.clone(),
        dir.join(format!("{name}.tmp")),
        dir.join(name),
    );
    let max_unpacked = max_bytes.saturating_mul(8);
    let unpacked = tokio::task::spawn_blocking(move || {
        // Left over from a run that was killed.
        let _ = std::fs::remove_dir_all(&temp);
        let done = unpack(&archive, &temp, &target, max_unpacked);
        let _ = std::fs::remove_dir_all(&temp);
        done
    })
    .await?;
    let _ = std::fs::remove_file(&part);
    unpacked
}

fn full_disk(e: std::io::Error, path: &Path) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::StorageFull {
        anyhow!("the disk is full. Free some space and run: {COMMAND} models download")
    } else {
        anyhow!("cannot write {}: {e}", path.display())
    }
}

/// Streams to `part`, starting over each time, and keeps it only if the checksum matches.
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    sha256: &str,
    max_bytes: u64,
    part: &Path,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    let retry = format!("Check the network and run: {COMMAND} models download");
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .with_context(|| format!("cannot download. {retry}"))?;
    let total = response.content_length().unwrap_or(0);
    if total > max_bytes {
        bail!("the download is larger than expected ({total} bytes). {retry}");
    }
    let _ = std::fs::remove_file(part);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(part).map_err(|e| full_disk(e, part))?;
    let mut hash = Sha256::new();
    let mut done = 0u64;
    let stream_result: Result<()> = async {
        loop {
            let chunk = response
                .chunk()
                .await
                .with_context(|| format!("the download broke off. {retry}"))?;
            let Some(chunk) = chunk else { break };
            done = done
                .checked_add(chunk.len() as u64)
                .filter(|&n| n <= max_bytes)
                .ok_or_else(|| anyhow!("the download is larger than expected. {retry}"))?;
            file.write_all(&chunk).map_err(|e| full_disk(e, part))?;
            hash.update(&chunk);
            progress(done, total);
        }
        file.sync_all().map_err(|e| full_disk(e, part))?;
        Ok(())
    }
    .await;
    if let Err(e) = stream_result {
        let _ = std::fs::remove_file(part);
        return Err(e);
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != sha256 {
        let _ = std::fs::remove_file(part);
        bail!("the downloaded file is damaged or was changed (wrong checksum). {retry}");
    }
    Ok(())
}

/// Sample recordings and full-precision weights are never loaded, so they are not kept.
fn wanted(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let unused_weights =
        (name.ends_with(".onnx") || name.ends_with(".weights")) && !name.contains(".int8.");
    !unused_weights && !path.components().any(|c| c.as_os_str() == "test_wavs")
}

#[cfg(fuzzing)]
pub fn fuzz_unpack(archive: &Path, temp: &Path, target: &Path, max_unpacked: u64) -> Result<()> {
    unpack(archive, temp, target, max_unpacked)
}

/// Unpacks into `temp`, then moves the archive's one folder to `target` in a single step.
fn unpack(archive: &Path, temp: &Path, target: &Path, max_unpacked: u64) -> Result<()> {
    use std::io::Read;

    let file = std::fs::File::open(archive).context("cannot open the downloaded file")?;
    let decoder = bzip2::read::BzDecoder::new(file).take(max_unpacked.saturating_add(1));
    let mut tar = tar::Archive::new(decoder);
    std::fs::create_dir_all(temp).map_err(|e| full_disk(e, temp))?;
    for entry in tar.entries().context("the archive cannot be read")? {
        let mut entry = entry.context("the archive cannot be read")?;
        let path = entry
            .path()
            .context("the archive cannot be read")?
            .into_owned();
        let kind = entry.header().entry_type();
        let inside = path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !inside || !(kind.is_file() || kind.is_dir()) {
            bail!(
                "the archive has an unsafe entry ({}), not installed",
                path.display()
            );
        }
        if wanted(&path) && !entry.unpack_in(temp).map_err(|e| full_disk(e, temp))? {
            bail!(
                "the archive has an unsafe entry ({}), not installed",
                path.display()
            );
        }
    }
    if tar.into_inner().limit() == 0 {
        bail!("the archive is larger than expected, not installed");
    }
    let top = std::fs::read_dir(temp)?
        .filter_map(|e| e.ok())
        .find(|e| e.path().is_dir())
        .context("the archive has no model folder")?;
    let _ = std::fs::remove_dir_all(target);
    std::fs::rename(top.path(), target).map_err(|e| full_disk(e, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One entry, with the path written raw so that unsafe ones can be made.
    fn archive(path: &str) -> Vec<u8> {
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_size(2);
        header.set_mode(0o644);
        header.set_cksum();
        let mut tar = tar::Builder::new(bzip2::write::BzEncoder::new(
            Vec::new(),
            bzip2::Compression::fast(),
        ));
        tar.append(&header, &b"ok"[..]).unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn hex(data: &[u8]) -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Serves `body` once, announcing `length` bytes.
    async fn serve(body: Vec<u8>, length: usize) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/m", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 1024]).await;
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n");
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
        });
        url
    }

    async fn run(body: Vec<u8>, length: usize, sha: &str, dir: &Path) -> Result<()> {
        let url = serve(body, length).await;
        install(
            &client(false)?,
            &url,
            sha,
            1024 * 1024,
            dir,
            "m",
            &mut |_, _| {},
        )
        .await
    }

    #[tokio::test]
    async fn only_a_complete_correct_and_safe_archive_installs() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        std::fs::create_dir(&models).unwrap();
        let good = archive("top/tokens.txt");
        let (len, sha) = (good.len(), hex(&good));

        let wrong = run(good.clone(), len, &hex(b"other"), &models).await;
        assert!(wrong.unwrap_err().to_string().contains("checksum"));
        let cut = run(good[..len / 2].to_vec(), len, &sha, &models).await;
        assert!(cut.unwrap_err().to_string().contains("broke off"));
        let evil = archive("../escaped");
        let unsafe_entry = run(evil.clone(), evil.len(), &hex(&evil), &models).await;
        assert!(unsafe_entry.unwrap_err().to_string().contains("unsafe"));
        assert!(!models.join("m").exists() && !dir.path().join("escaped").exists());

        run(good, len, &sha, &models).await.unwrap();
        assert_eq!(std::fs::read(models.join("m/tokens.txt")).unwrap(), b"ok");
    }

    #[test]
    fn only_unused_files_are_left_out() {
        assert!(wanted(Path::new("m/encoder.int8.weights")));
        assert!(wanted(Path::new("m/turbo-encoder.int8.onnx")));
        assert!(!wanted(Path::new("m/turbo-encoder.weights")));
        assert!(!wanted(Path::new("m/turbo-encoder.onnx")));
        assert!(!wanted(Path::new("m/test_wavs/en.wav")));
    }

    #[test]
    fn auto_picks_by_language() {
        let pick = |languages: &[&str]| {
            let config = Config {
                languages: languages.iter().map(|l| l.to_string()).collect(),
                ..Config::default()
            };
            choose(&config).unwrap().name
        };
        assert_eq!(pick(&["en", "de"]), "parakeet-v3");
        assert_eq!(pick(&["zh", "en"]), "sense-voice");
        assert_eq!(pick(&["ja", "en"]), "whisper-turbo");
        assert_eq!(pick(&["tr", "en"]), "whisper-turbo");
        assert_eq!(pick(&[]), "whisper-turbo");
    }

    #[tokio::test]
    async fn oversized_download_is_rejected_and_part_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let body = vec![b'x'; 2048];
        let url = serve(body.clone(), body.len()).await;
        let part = dir.path().join("m.part");
        let err = fetch(
            &client(false).unwrap(),
            &url,
            &hex(&body),
            1024,
            &part,
            |_, _| {},
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("larger than expected"), "{err}");
        assert!(!part.exists(), "partial file must not remain on disk");
    }

    #[tokio::test]
    async fn symlinks_hardlinks_and_absolute_paths_are_rejected() {
        let build_link = |kind: tar::EntryType, name: &str, target: &str| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_size(0);
            header.set_mode(0o644);
            let mut tar = tar::Builder::new(bzip2::write::BzEncoder::new(
                Vec::new(),
                bzip2::Compression::fast(),
            ));
            tar.append_link(&mut header, name, target).unwrap();
            tar.into_inner().unwrap().finish().unwrap()
        };

        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        std::fs::create_dir(&models).unwrap();

        let symlink = build_link(tar::EntryType::Symlink, "top/link", "/etc/passwd");
        let hardlink = build_link(tar::EntryType::Link, "top/hard", "top/other");
        let absolute = archive("/tmp/dictate-escaped");

        for bad in [symlink, hardlink, absolute] {
            let err = run(bad.clone(), bad.len(), &hex(&bad), &models)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("unsafe"), "{err}");
            assert!(!models.join("m").exists());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fetch_writes_private_file_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let body = b"model-bytes".to_vec();
        let url = serve(body.clone(), body.len()).await;
        let part = dir.path().join("m.part");
        fetch(
            &client(false).unwrap(),
            &url,
            &hex(&body),
            1024,
            &part,
            |_, _| {},
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::metadata(&part).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn unpack_rejects_archive_truncated_at_max_unpacked_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("big.tar.bz2");
        let temp = dir.path().join("m.tmp");
        let target = dir.path().join("m");

        // Build a valid two-entry archive whose uncompressed tar stream is > 1024 bytes:
        // cutting at 1024 bytes lands cleanly after entry 1's 512-byte header + 512-byte body.
        let mut tar = tar::Builder::new(bzip2::write::BzEncoder::new(
            Vec::new(),
            bzip2::Compression::fast(),
        ));
        for name in ["top/first.txt", "top/second.txt"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(2);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, &b"ok"[..]).unwrap();
        }
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        std::fs::write(&archive_path, bytes).unwrap();

        // Before the limit check, max_unpacked=1024 silently succeeded at the 1024-byte
        // entry boundary and installed a truncated archive. Both 1024 and 1023 must fail.
        assert!(unpack(&archive_path, &temp, &target, 1024).is_err());
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&temp);

        let err = unpack(&archive_path, &temp, &target, 1023)
            .unwrap_err()
            .to_string();
        assert!(err.contains("larger than expected"), "{err}");
        assert!(!target.exists());
    }
}

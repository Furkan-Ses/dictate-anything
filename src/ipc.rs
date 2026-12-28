//! Lets a second start of the program talk to the running one, so any desktop shortcut can run
//! `toggle`. One line in, one line out, over a private socket (a named pipe on Windows).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::config::{APP, COMMAND};

const MAX_REQUEST: u64 = 64;
const MAX_REPLY: u64 = 256;
const MAX_CONCURRENT: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Start,
    Stop,
    Toggle,
    Cancel,
    Status,
    Quit,
}

const REQUESTS: [(&str, Request); 6] = [
    ("start", Request::Start),
    ("stop", Request::Stop),
    ("toggle", Request::Toggle),
    ("cancel", Request::Cancel),
    ("status", Request::Status),
    ("quit", Request::Quit),
];

pub type Call = (Request, oneshot::Sender<String>);

#[cfg(unix)]
fn socket_path() -> std::path::PathBuf {
    let dir = dirs::runtime_dir().unwrap_or_else(crate::config::data_dir);
    dir.join(format!("{APP}.sock"))
}

#[cfg(unix)]
fn current_uid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { geteuid() }
}

#[cfg(windows)]
fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    format!(r"\\.\pipe\{APP}-{user}")
}

/// Sends a request to the running program. Fails if there is none.
pub async fn send(request: Request) -> Result<String> {
    #[cfg(unix)]
    {
        send_at(&socket_path(), request).await
    }
    #[cfg(windows)]
    {
        let stream = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(pipe_name())
            .with_context(|| {
                format!("{APP} is not running. Start it with: {COMMAND} service install")
            })?;
        exchange(stream, request).await
    }
}

#[cfg(unix)]
async fn send_at(path: &std::path::Path, request: Request) -> Result<String> {
    let exchange = async {
        let stream = tokio::net::UnixStream::connect(path)
            .await
            .with_context(|| {
                format!("{APP} is not running. Start it with: {COMMAND} service install")
            })?;
        exchange_io(stream, request).await
    };
    tokio::time::timeout(Duration::from_secs(5), exchange)
        .await
        .context("the running program does not answer")?
}

#[cfg(windows)]
async fn exchange(stream: impl AsyncRead + AsyncWrite + Unpin, request: Request) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(5), exchange_io(stream, request))
        .await
        .context("the running program does not answer")?
}

async fn exchange_io(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    request: Request,
) -> Result<String> {
    let name = REQUESTS
        .iter()
        .find(|(_, r)| *r == request)
        .map_or("", |(n, _)| n);
    let mut stream = BufReader::new(stream);
    stream
        .get_mut()
        .write_all(format!("{name}\n").as_bytes())
        .await?;
    let mut answer = String::new();
    (&mut stream).take(MAX_REPLY).read_line(&mut answer).await?;
    Ok(answer.trim().to_string())
}

/// Starts answering requests. Fails if the program already runs for this user.
pub async fn serve(calls: mpsc::UnboundedSender<Call>) -> Result<()> {
    #[cfg(unix)]
    {
        serve_at(&socket_path(), calls).await
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;

        if send(Request::Status).await.is_ok() {
            bail!("{APP} is already running");
        }
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(pipe_name())?;
        let permits = Arc::new(Semaphore::new(MAX_CONCURRENT));
        tokio::spawn(async move {
            while server.connect().await.is_ok() {
                let Ok(next) = ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(pipe_name())
                else {
                    break;
                };
                let client = std::mem::replace(&mut server, next);
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    continue;
                };
                let calls = calls.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    answer(client, calls).await;
                });
            }
        });
        Ok(())
    }
}

#[cfg(unix)]
fn bind_private(path: &std::path::Path) -> Result<tokio::net::UnixListener> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    let dir = path.parent().context("socket path without a folder")?;
    crate::config::create_private_dir(dir)?;
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && !meta.file_type().is_socket()
    {
        bail!("cannot open {}: path is not a socket", path.display());
    }
    // Protected before it gets the name others look for. Short, because macOS allows a socket
    // path only 104 bytes.
    let tmp = dir.join(format!(".{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let listener = tokio::net::UnixListener::bind(&tmp)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let publish = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = publish {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("cannot open {}", path.display()));
    }
    Ok(listener)
}

#[cfg(unix)]
async fn serve_at(path: &std::path::Path, calls: mpsc::UnboundedSender<Call>) -> Result<()> {
    if send_at(path, Request::Status).await.is_ok() {
        bail!("{APP} is already running");
    }
    let listener = bind_private(path)?;
    let my_uid = current_uid();
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                // Such as too many open files; it passes.
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            if !stream.peer_cred().ok().is_some_and(|c| c.uid() == my_uid) {
                continue;
            }
            let Ok(permit) = permits.clone().try_acquire_owned() else {
                continue;
            };
            let calls = calls.clone();
            tokio::spawn(async move {
                let _permit = permit;
                answer(stream, calls).await;
            });
        }
    });
    Ok(())
}

#[cfg(fuzzing)]
pub async fn fuzz_answer<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    calls: mpsc::UnboundedSender<Call>,
) {
    answer(stream, calls).await;
}

#[cfg(fuzzing)]
pub async fn fuzz_exchange_io<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    request: Request,
) -> Result<String> {
    exchange_io(stream, request).await
}

async fn answer(stream: impl AsyncRead + AsyncWrite + Unpin, calls: mpsc::UnboundedSender<Call>) {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    let mut start = (&mut stream).take(MAX_REQUEST);
    let read = tokio::time::timeout(Duration::from_secs(2), start.read_line(&mut line));
    if !matches!(read.await, Ok(Ok(1..))) {
        return;
    }
    let request = REQUESTS.iter().find(|(name, _)| *name == line.trim());
    let reply = match request {
        Some((_, request)) => {
            let (tx, rx) = oneshot::channel();
            let _ = calls.send((*request, tx));
            rx.await.unwrap_or_else(|_| "stopping".into())
        }
        None => "unknown request".into(),
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = stream
            .get_mut()
            .write_all(format!("{reply}\n").as_bytes())
            .await;
        let _ = stream.get_mut().shutdown().await;
    })
    .await;
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[tokio::test]
    async fn unix_socket_is_private_and_bounds_requests() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("run");
        let path = dir.join("dictate.sock");
        let (tx, mut rx) = mpsc::unbounded_channel::<Call>();
        tokio::spawn(async move {
            while let Some((req, reply)) = rx.recv().await {
                let _ = reply.send(format!("{req:?}"));
            }
        });

        serve_at(&path, tx).await.unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(send_at(&path, Request::Status).await.unwrap(), "Status");

        // Oversized request is truncated to MAX_REQUEST and rejected as unknown.
        let mut raw = tokio::net::UnixStream::connect(&path).await.unwrap();
        raw.write_all(&vec![b'a'; 1024]).await.unwrap();
        let mut resp = String::new();
        BufReader::new(raw).read_line(&mut resp).await.unwrap();
        assert_eq!(resp.trim(), "unknown request");
    }

    #[tokio::test]
    async fn serve_refuses_to_overwrite_non_socket_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("not-a-socket");
        std::fs::write(&path, "keep me").unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        assert!(serve_at(&path, tx).await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
    }

    #[tokio::test]
    async fn send_bounds_oversized_server_reply() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("rogue.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 64];
            let _ = s.read(&mut req).await;
            let _ = s.write_all(&vec![b'x'; 128 * 1024]).await;
        });
        let reply = send_at(&path, Request::Status).await.unwrap();
        assert_eq!(reply.len(), MAX_REPLY as usize);
    }
}

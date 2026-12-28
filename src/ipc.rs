//! Lets a second start of the program talk to the running one, so any desktop shortcut can run
//! `toggle`. One line in, one line out, over a private socket (a named pipe on Windows).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::config::{APP, COMMAND};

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

#[cfg(windows)]
fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    format!(r"\\.\pipe\{APP}-{user}")
}

/// Sends a request to the running program. Fails if there is none.
pub async fn send(request: Request) -> Result<String> {
    let name = REQUESTS
        .iter()
        .find(|(_, r)| *r == request)
        .map_or("", |(n, _)| n);
    let exchange = async {
        #[cfg(unix)]
        let stream = tokio::net::UnixStream::connect(socket_path()).await;
        #[cfg(windows)]
        let stream = tokio::net::windows::named_pipe::ClientOptions::new().open(pipe_name());
        let mut stream = BufReader::new(stream.with_context(|| {
            format!("{APP} is not running. Start it with: {COMMAND} service install")
        })?);
        stream
            .get_mut()
            .write_all(format!("{name}\n").as_bytes())
            .await?;
        let mut answer = String::new();
        stream.read_line(&mut answer).await?;
        Ok(answer.trim().to_string())
    };
    tokio::time::timeout(Duration::from_secs(5), exchange)
        .await
        .context("the running program does not answer")?
}

/// Starts answering requests. Fails if the program already runs for this user.
pub async fn serve(calls: mpsc::UnboundedSender<Call>) -> Result<()> {
    if send(Request::Status).await.is_ok() {
        bail!("{APP} is already running");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let path = socket_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(answer(stream, calls.clone()));
            }
        });
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;

        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(pipe_name())?;
        tokio::spawn(async move {
            while server.connect().await.is_ok() {
                let Ok(next) = ServerOptions::new().create(pipe_name()) else {
                    break;
                };
                tokio::spawn(answer(std::mem::replace(&mut server, next), calls.clone()));
            }
        });
    }
    Ok(())
}

async fn answer(stream: impl AsyncRead + AsyncWrite + Unpin, calls: mpsc::UnboundedSender<Call>) {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    let mut start = (&mut stream).take(64);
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
    let _ = stream
        .get_mut()
        .write_all(format!("{reply}\n").as_bytes())
        .await;
    let _ = stream.get_mut().shutdown().await;
}

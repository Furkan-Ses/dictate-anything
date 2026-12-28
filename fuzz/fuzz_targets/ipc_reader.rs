#![no_main]

use std::io;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use arbitrary::Arbitrary;
use dictate_anything::ipc::{Call, Request, fuzz_answer, fuzz_exchange_io};
use libfuzzer_sys::fuzz_target;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

/// In-memory non-blocking AsyncRead + AsyncWrite stream for fast IPC fuzzing.
struct MemStream<'a> {
    input: &'a [u8],
    pos: usize,
    output: Vec<u8>,
}

impl<'a> MemStream<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pos: 0,
            output: Vec::new(),
        }
    }
}

impl AsyncRead for MemStream<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let remaining = &self.input[self.pos..];
        let n = remaining.len().min(buf.remaining());
        buf.put_slice(&remaining[..n]);
        self.pos += n;
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for MemStream<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.output.extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
    })
}

#[derive(Debug, Arbitrary)]
enum Mode {
    ServerAnswer(Vec<u8>),
    ClientReply { req: u8, reply_bytes: Vec<u8> },
}

fuzz_target!(|mode: Mode| {
    runtime().block_on(async {
        match mode {
            Mode::ServerAnswer(bytes) => {
                if bytes.len() > 16 * 1024 {
                    return;
                }
                let (tx, mut rx) = mpsc::unbounded_channel::<Call>();
                let responder = tokio::spawn(async move {
                    if let Some((req, reply)) = rx.recv().await {
                        let _ = reply.send(format!("{req:?}"));
                    }
                });
                let mut stream = MemStream::new(&bytes);
                fuzz_answer(&mut stream, tx).await;
                let _ = responder.await;
                if !stream.output.is_empty() {
                    let s = std::str::from_utf8(&stream.output)
                        .expect("IPC server must write valid UTF-8");
                    assert!(s.ends_with('\n'), "IPC reply must end with newline: {s:?}");
                    assert!(s.len() <= 64, "unexpected long IPC reply: {s:?}");
                }
            }
            Mode::ClientReply { req, reply_bytes } => {
                if reply_bytes.len() > 16 * 1024 {
                    return;
                }
                let request = match req % 7 {
                    0 => Request::Start,
                    1 => Request::Stop,
                    2 => Request::Toggle,
                    3 => Request::Cancel,
                    4 => Request::Status,
                    5 => Request::Quit,
                    _ => Request::Last(usize::from(req % 10) + 1),
                };
                let mut stream = MemStream::new(&reply_bytes);
                if let Ok(reply) = fuzz_exchange_io(&mut stream, request).await {
                    assert!(
                        reply.len() <= 256,
                        "client reply exceeded MAX_REPLY: {}",
                        reply.len()
                    );
                }
            }
        }
    });
});

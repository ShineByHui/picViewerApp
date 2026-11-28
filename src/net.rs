//! HTTP client: ureq behind GPUI's `HttpClient` trait.
//!
//! GPUI hands the application a `NullHttpClient` unless one is injected, so
//! every `cx.http_client()` request fails by default. Open URL and the update
//! check both go through that trait; this module is the actual network layer.
//!
//! ureq is blocking, so a worker thread performs the transfer and hands the
//! response body to the async side through a channel. Cancelling a download
//! drops the body reader, which closes the channel and stops the worker.

use std::{
    io::{self, Read},
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use anyhow::{Result, anyhow};
use futures::{
    AsyncRead, AsyncReadExt, SinkExt, StreamExt,
    channel::{mpsc, oneshot},
    future::BoxFuture,
};
use gpui_kit::http_client::{AsyncBody, HttpClient, RedirectPolicy, RequestTimeout, Url, http};

/// Largest read the worker does at once, and roughly how much can sit between
/// the worker and the GUI before the worker blocks on backpressure.
const CHUNK: usize = 64 * 1024;
const CHANNEL_SLOTS: usize = 8;

/// Redirect budget used for `FollowAll`, matching ureq's own default.
const MAX_REDIRECTS: u32 = 10;

pub struct UreqHttpClient {
    agent: ureq::Agent,
    user_agent: http::HeaderValue,
}

impl UreqHttpClient {
    pub fn new() -> Self {
        let user_agent = format!("picViewerApp/{}", crate::theme::APP_VERSION);
        let config = ureq::Agent::config_builder()
            .user_agent(user_agent.clone())
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            // Without these a server that accepts the connection and then goes
            // silent leaves the download task (and the progress window) hanging
            // forever. They bound the wait between bytes, not the whole transfer.
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(30)))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            user_agent: http::HeaderValue::try_from(user_agent.as_str())
                .unwrap_or_else(|_| http::HeaderValue::from_static("picViewerApp")),
        }
    }
}

impl Default for UreqHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpClient for UreqHttpClient {
    fn user_agent(&self) -> Option<&http::HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        request: http::Request<AsyncBody>,
    ) -> BoxFuture<'static, Result<http::Response<AsyncBody>>> {
        let agent = self.agent.clone();
        Box::pin(async move {
            let (parts, mut request_body) = request.into_parts();
            let mut body = Vec::new();
            request_body.read_to_end(&mut body).await?;

            let (headers_tx, headers_rx) = oneshot::channel();
            let (body_tx, body_rx) = mpsc::channel(CHANNEL_SLOTS);
            std::thread::Builder::new()
                .name("picviewer-http".to_string())
                .spawn(move || run_request(agent, parts, body, headers_tx, body_tx))
                .map_err(|error| anyhow!("could not start the HTTP worker: {error}"))?;

            let (status, headers) = match headers_rx.await {
                Ok(Ok(response)) => response,
                Ok(Err(message)) => return Err(anyhow!(message)),
                Err(_) => {
                    return Err(anyhow!("the HTTP worker stopped before responding"));
                }
            };
            let mut response =
                http::Response::new(AsyncBody::from_reader(ChannelReader::new(body_rx)));
            *response.status_mut() = status;
            *response.headers_mut() = headers;
            Ok(response)
        })
    }
}

type ResponseHead = (http::StatusCode, http::HeaderMap);

/// Worker thread: perform the blocking request, then stream the body.
fn run_request(
    agent: ureq::Agent,
    parts: http::request::Parts,
    body: Vec<u8>,
    headers_tx: oneshot::Sender<std::result::Result<ResponseHead, String>>,
    mut body_tx: mpsc::Sender<io::Result<Vec<u8>>>,
) {
    let mut response = match perform_request(&agent, &parts, body) {
        Ok(response) => response,
        Err(error) => {
            let _ = headers_tx.send(Err(error.to_string()));
            return;
        }
    };
    if headers_tx
        .send(Ok((response.status(), response.headers().clone())))
        .is_err()
    {
        return;
    }

    let mut reader = response.body_mut().as_reader();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if futures::executor::block_on(body_tx.send(Ok(buffer[..read].to_vec()))).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = futures::executor::block_on(body_tx.send(Err(error)));
                break;
            }
        }
    }
}

fn perform_request(
    agent: &ureq::Agent,
    parts: &http::request::Parts,
    body: Vec<u8>,
) -> Result<http::Response<ureq::Body>> {
    use ureq::RequestExt as _;

    let mut request = http::Request::builder()
        .method(parts.method.clone())
        .uri(parts.uri.clone())
        .body(body)?;
    *request.headers_mut() = parts.headers.clone();

    let mut config = request
        .with_agent(agent)
        .configure()
        .max_redirects(redirect_limit(parts.extensions.get::<RedirectPolicy>()));
    if let Some(RequestTimeout(timeout)) = parts.extensions.get::<RequestTimeout>() {
        config = config.timeout_global(Some(*timeout));
    }
    Ok(config.run()?)
}

fn redirect_limit(policy: Option<&RedirectPolicy>) -> u32 {
    match policy {
        Some(RedirectPolicy::NoFollow) => 0,
        Some(RedirectPolicy::FollowLimit(limit)) => *limit,
        Some(RedirectPolicy::FollowAll) | None => MAX_REDIRECTS,
    }
}

/// Adapts the worker's channel to `futures::AsyncRead`.
struct ChannelReader {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    offset: usize,
    finished: bool,
}

impl ChannelReader {
    fn new(rx: mpsc::Receiver<io::Result<Vec<u8>>>) -> Self {
        Self {
            rx,
            chunk: Vec::new(),
            offset: 0,
            finished: false,
        }
    }
}

impl AsyncRead for ChannelReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        loop {
            if this.offset < this.chunk.len() {
                let count = (this.chunk.len() - this.offset).min(buf.len());
                buf[..count].copy_from_slice(&this.chunk[this.offset..this.offset + count]);
                this.offset += count;
                return Poll::Ready(Ok(count));
            }
            if this.finished {
                return Poll::Ready(Ok(0));
            }
            match this.rx.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    this.chunk = chunk;
                    this.offset = 0;
                }
                Poll::Ready(Some(Err(error))) => {
                    this.finished = true;
                    return Poll::Ready(Err(error));
                }
                Poll::Ready(None) => {
                    this.finished = true;
                    return Poll::Ready(Ok(0));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ChannelReader, RedirectPolicy, redirect_limit};
    use futures::AsyncReadExt;

    #[test]
    fn redirects_map_to_ureq_limits() {
        assert_eq!(redirect_limit(None), 10);
        assert_eq!(redirect_limit(Some(&RedirectPolicy::NoFollow)), 0);
        assert_eq!(redirect_limit(Some(&RedirectPolicy::FollowAll)), 10);
        assert_eq!(redirect_limit(Some(&RedirectPolicy::FollowLimit(3))), 3);
    }

    #[test]
    fn channel_reader_concatenates_chunks_and_ends_on_close() {
        let (mut tx, rx) = futures::channel::mpsc::channel(4);
        tx.try_send(Ok(b"abc".to_vec())).unwrap();
        tx.try_send(Ok(b"de".to_vec())).unwrap();
        drop(tx);

        let mut reader = ChannelReader::new(rx);
        let mut output = Vec::new();
        futures::executor::block_on(reader.read_to_end(&mut output)).unwrap();
        assert_eq!(output, b"abcde");
    }

    #[test]
    fn channel_reader_surfaces_worker_errors() {
        let (mut tx, rx) = futures::channel::mpsc::channel(4);
        tx.try_send(Ok(b"abc".to_vec())).unwrap();
        tx.try_send(Err(std::io::Error::other("connection reset")))
            .unwrap();
        drop(tx);

        let mut reader = ChannelReader::new(rx);
        let mut output = Vec::new();
        let error = futures::executor::block_on(reader.read_to_end(&mut output)).unwrap_err();
        assert_eq!(output, b"abc");
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
    }
}

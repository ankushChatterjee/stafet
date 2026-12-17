//! The board, on loopback. A sandbox cannot allow one remote host and not
//! another, so an isolated agent reaches the board through this: plain
//! HTTP in on 127.0.0.1, the runner's strict TLS out. It adds nothing: the
//! agent's own `Authorization` is all the board sees.

use std::{convert::Infallible, net::SocketAddr};

use bytes::Bytes;
use futures::StreamExt;
use http_body_util::{BodyExt, StreamBody, combinators::BoxBody};
use hyper::{Request, Response, StatusCode, body::Frame, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use stafet_client::Client;
use tokio::net::TcpListener;

/// A running relay. Dropping it stops it.
#[derive(Debug)]
pub struct Relay {
    pub addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

const DROPPED: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "transfer-encoding",
    "upgrade",
    "host",
];

type Body = BoxBody<Bytes, std::io::Error>;

impl Relay {
    pub async fn start(board: Client) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    continue;
                };
                let b = board.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req| forward(b.clone(), req));
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(sock), svc)
                        .await;
                });
            }
        });
        Ok(Self { addr, task })
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

async fn forward(board: Client, req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let pq = req
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_owned();
    if !pq.starts_with('/') {
        return Ok(answer(StatusCode::BAD_REQUEST, "send a path"));
    }
    let url = format!("{}{pq}", board.url().as_str().trim_end_matches('/'));
    let method = req.method().clone();
    let mut headers = req.headers().clone();
    for h in DROPPED {
        headers.remove(h);
    }
    let body = reqwest::Body::wrap_stream(
        http_body_util::BodyStream::new(req.into_body())
            .filter_map(|f| async move { f.map(|f| f.into_data().ok()).transpose() }),
    );
    let sent = board
        .http()
        .request(method, &url)
        .headers(headers)
        .body(body)
        .send()
        .await;
    let up = match sent {
        Ok(up) => up,
        Err(_) => return Ok(answer(StatusCode::BAD_GATEWAY, "the board did not answer")),
    };
    let status = up.status();
    let mut h = up.headers().clone();
    for n in DROPPED.iter().chain(&["content-length"]) {
        h.remove(*n);
    }
    let stream = up.bytes_stream().map(|c| {
        c.map(Frame::data)
            .map_err(|_| std::io::Error::other("the board's answer broke off"))
    });
    let mut r = Response::new(BodyExt::boxed(StreamBody::new(stream)));
    *r.status_mut() = status;
    *r.headers_mut() = h;
    Ok(r)
}

fn answer(status: StatusCode, why: &str) -> Response<Body> {
    let body = http_body_util::Full::new(Bytes::from(format!("stafet relay: {why}\n")))
        .map_err(|e: Infallible| match e {})
        .boxed();
    let mut r = Response::new(body);
    *r.status_mut() = status;
    r
}

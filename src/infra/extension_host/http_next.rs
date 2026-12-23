//! HTTP/2 and HTTP/3 for `http::send-over`: one exchange, its whole answer.
//! Redirects, the network grant, the body and HTTP/1.1 are `http_send`'s.

use std::sync::Arc;
use std::time::Duration;

use bytes::{Buf, Bytes};
use tokio::io::{AsyncRead, AsyncWrite};

use super::grpc_call::{client_config, tls};
use super::http::{Header, Version};

/// An answer as it came: status, headers, and at most `limit` bytes of body.
pub struct Got {
    /// What it came over: `Http1`, `Http2` or `Http3`.
    pub version: Version,
    pub status: u16,
    pub headers: Vec<Header>,
    pub body: Vec<u8>,
}

/// What a request sends, besides its method and address.
pub struct Exchange<'a> {
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
    pub verify: bool,
    /// The most of the answer's body read.
    pub limit: usize,
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Headers HTTP/2 and HTTP/3 carry another way, or forbid.
const HOP: [&str; 7] = ["connection", "keep-alive", "proxy-connection", "transfer-encoding", "upgrade", "host", "te"];

/// Sends `method url` as `version` asks, waiting at most `left`; `late` is what
/// is said when that runs out. None: send it over HTTP/1.1 instead.
pub fn once(version: Version, method: &str, url: &url::Url, x: &Exchange, left: Option<Duration>, late: &str) -> Result<Option<Got>, String> {
    let https = url.scheme() == "https";
    crate::infra::runtime::runtime().block_on(async {
        let work = async {
            match version {
                Version::Http1 => Ok(None),
                Version::Http2 => h2(url, request(method, url, x)?, x, true).await,
                // A server that takes only HTTP/1.1 costs a TLS handshake more: HTTP/1.1 dials again.
                // ponytail: nothing kept per origin; remember its answer if that shows in timings.
                Version::Auto if https => h2(url, request(method, url, x)?, x, false).await,
                Version::Http3 => h3(url, request(method, url, x)?, x, false).await,
                Version::Http3Fallback if https => match h3(url, request(method, url, x)?, x, true).await? {
                    Some(got) => Ok(Some(got)),
                    None => h2(url, request(method, url, x)?, x, false).await,
                },
                Version::Auto | Version::Http3Fallback => Ok(None),
            }
        };
        match left {
            Some(left) => tokio::time::timeout(left, work).await.unwrap_or_else(|_| Err(late.to_owned())),
            None => work.await,
        }
    })
}

fn request(method: &str, url: &url::Url, x: &Exchange) -> Result<http::Request<()>, String> {
    let mut builder = http::Request::builder().method(method).uri(url.as_str());
    let has = |name: &str| x.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
    for (n, v) in x.headers.iter().filter(|(n, _)| !HOP.contains(&n.to_ascii_lowercase().as_str())) {
        builder = builder.header(n.to_ascii_lowercase(), v);
    }
    // As ureq sends them over HTTP/1.1.
    if !has("user-agent") {
        builder = builder.header("user-agent", concat!("portix/", env!("CARGO_PKG_VERSION")));
    }
    if !has("accept") {
        builder = builder.header("accept", "*/*");
    }
    if !x.body.is_empty() && !has("content-length") {
        builder = builder.header("content-length", x.body.len());
    }
    builder.body(()).map_err(|_| "A header name or value has characters a header cannot hold.".to_owned())
}

fn host_port(url: &url::Url) -> Result<(String, u16), String> {
    let host = url.host_str().ok_or("The address has no host.")?.trim_start_matches('[').trim_end_matches(']').to_owned();
    Ok((host, url.port_or_known_default().unwrap_or(443)))
}

fn listed(headers: &http::HeaderMap) -> Vec<Header> {
    headers.iter().map(|(n, v)| Header { name: n.to_string(), value: String::from_utf8_lossy(v.as_bytes()).into_owned() }).collect()
}

fn too_large(limit: usize) -> String {
    format!("The answer is larger than {} MB.", limit >> 20)
}

/// Over HTTP/2; with `strict` false, None when the server picks HTTP/1.1 in TLS.
async fn h2(url: &url::Url, request: http::Request<()>, x: &Exchange<'_>, strict: bool) -> Result<Option<Got>, String> {
    let (host, port) = host_port(url)?;
    let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(|e| super::http_send::io_said(&e))?;
    let _ = tcp.set_nodelay(true);
    // http:// speaks HTTP/2 from the start (h2c); https:// agrees on it in TLS.
    let io: Box<dyn Io> = if url.scheme() == "https" {
        let offer: &[&[u8]] = if strict { &[b"h2"] } else { &[b"h2", b"http/1.1"] };
        let stream = tls(tcp, &host, client_config(x.verify, offer, false)?).await?;
        if stream.get_ref().1.alpn_protocol() != Some(b"h2") {
            return if strict { Err("The server does not offer HTTP/2 here. Send it over HTTP/1.1.".into()) } else { Ok(None) };
        }
        Box::new(stream)
    } else {
        Box::new(tcp)
    };
    let (client, connection) = h2::client::handshake(io).await.map_err(|e| h2_said(&e))?;
    tokio::spawn(async move { drop(connection.await) });
    let mut client = client.ready().await.map_err(|e| h2_said(&e))?;
    let (answer, mut send) = client.send_request(request, x.body.is_empty()).map_err(|e| h2_said(&e))?;
    if !x.body.is_empty() {
        send.send_data(Bytes::copy_from_slice(x.body), true).map_err(|e| h2_said(&e))?;
    }
    let (parts, mut body) = answer.await.map_err(|e| h2_said(&e))?.into_parts();
    let mut read = Vec::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(|e| h2_said(&e))?;
        let _ = body.flow_control().release_capacity(chunk.len());
        read.extend_from_slice(&chunk);
        if read.len() > x.limit {
            return Err(too_large(x.limit));
        }
    }
    Ok(Some(Got { version: Version::Http2, status: parts.status.as_u16(), headers: listed(&parts.headers), body: read }))
}

fn h2_said(e: &h2::Error) -> String {
    if e.is_io() {
        e.get_io().map_or_else(|| "The connection broke.".into(), super::http_send::io_said)
    } else if e.is_go_away() || e.is_reset() {
        format!("The server broke off the request: {e}.")
    } else {
        format!("The server does not speak HTTP/2 here: {e}.")
    }
}

/// Over HTTP/3; with `fallback`, None when QUIC does not connect, given up on sooner.
/// Nothing is sent before it connects, so falling back never sends twice.
async fn h3(url: &url::Url, request: http::Request<()>, x: &Exchange<'_>, fallback: bool) -> Result<Option<Got>, String> {
    if url.scheme() != "https" {
        return Err("HTTP/3 needs an https:// address.".into());
    }
    let (host, port) = host_port(url)?;
    let (endpoint, connection) = match connect(&host, port, x.verify, Duration::from_secs(if fallback { 3 } else { 10 })).await {
        Ok(c) => c,
        Err(_) if fallback => return Ok(None),
        Err(e) => return Err(e),
    };
    let (mut driver, mut sender) = h3::client::new(h3_quinn::Connection::new(connection)).await.map_err(|e| format!("The server does not speak HTTP/3 here: {e}."))?;
    tokio::spawn(async move { drop(driver.wait_idle().await) });
    let said = |e: h3::error::StreamError| format!("The server broke off the request: {e}.");
    let mut stream = sender.send_request(request).await.map_err(said)?;
    if !x.body.is_empty() {
        stream.send_data(Bytes::copy_from_slice(x.body)).await.map_err(said)?;
    }
    stream.finish().await.map_err(said)?;
    let answer = stream.recv_response().await.map_err(said)?;
    let mut read = Vec::new();
    while let Some(mut chunk) = stream.recv_data().await.map_err(said)? {
        while chunk.has_remaining() {
            let part = chunk.chunk();
            read.extend_from_slice(part);
            let n = part.len();
            chunk.advance(n);
        }
        if read.len() > x.limit {
            return Err(too_large(x.limit));
        }
    }
    endpoint.close(0u32.into(), b"");
    Ok(Some(Got { version: Version::Http3, status: answer.status().as_u16(), headers: listed(answer.headers()), body: read }))
}

/// A QUIC connection to `host:port` offering h3, given up on after `idle` without an answer.
async fn connect(host: &str, port: u16, verify: bool, idle: Duration) -> Result<(quinn::Endpoint, quinn::Connection), String> {
    let addr = tokio::net::lookup_host((host, port)).await.ok().and_then(|mut a| a.next()).ok_or("That host was not found.")?;
    let quic = quinn::crypto::rustls::QuicClientConfig::try_from(client_config(verify, &[b"h3"], true)?).map_err(|e| e.to_string())?;
    let mut config = quinn::ClientConfig::new(Arc::new(quic));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(idle.try_into().ok());
    config.transport_config(Arc::new(transport));
    let bind = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let mut endpoint = quinn::Endpoint::client(bind.parse().map_err(|_| "No local address.")?).map_err(|e| super::http_send::io_said(&e))?;
    endpoint.set_default_client_config(config);
    let connection = endpoint.connect(addr, host).map_err(|e| format!("Could not connect over QUIC: {e}."))?.await.map_err(|e| quic_said(&e))?;
    Ok((endpoint, connection))
}

fn quic_said(e: &quinn::ConnectionError) -> String {
    match e {
        quinn::ConnectionError::TimedOut => "No HTTP/3 answer: the server may not offer it (QUIC over UDP) at that port.".into(),
        quinn::ConnectionError::ConnectionClosed(c) if c.error_code == quinn::TransportErrorCode::crypto(120) => "The server does not offer HTTP/3 here.".into(),
        e => format!("The QUIC connection failed: {e}."),
    }
}

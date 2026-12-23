//! `grpc::call` for extensions: one gRPC call over HTTP/2, read to its end.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::{BufMut, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::rustls::{self, pki_types::ServerName};

use super::grpc::{Answer, Request};
use super::http::Header;

/// The most of an answer read.
const BODY_MAX: usize = 10 << 20;

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Makes the call; `stop` set while it waits gives up on it.
pub fn call(request: Request, stop: &AtomicBool) -> Result<Answer, String> {
    // The server is told the deadline and ends the call there, with what it sent;
    // this one is for a server that does not keep to it.
    let limit = (request.timeout_ms > 0).then(|| Duration::from_millis(u64::from(request.timeout_ms) + 2000));
    let started = Instant::now();
    crate::infra::runtime::runtime().block_on(async {
        let work = run(request);
        tokio::pin!(work);
        loop {
            match tokio::time::timeout(Duration::from_millis(50), &mut work).await {
                Ok(answer) => return answer,
                Err(_) if stop.load(Ordering::SeqCst) => return Err("Cancelled.".into()),
                Err(_) if limit.is_some_and(|l| started.elapsed() >= l) => {
                    // As an HTTP request says it: whole seconds in s.
                    let l = limit.unwrap_or_default();
                    return Err(if l.as_millis().is_multiple_of(1000) { format!("No answer within {} s.", l.as_secs()) } else { format!("No answer within {} ms.", l.as_millis()) });
                }
                Err(_) => {}
            }
        }
    })
}

async fn run(r: Request) -> Result<Answer, String> {
    let started = Instant::now();
    let uri: http::Uri = r.url.trim().parse().map_err(|_| format!("{} is not an address.", r.url.trim()))?;
    let tls = match uri.scheme_str() {
        Some("https") => true,
        Some("http") => false,
        _ => return Err("A gRPC address starts with http:// or https://.".into()),
    };
    let authority = uri.authority().ok_or("The address has no host.")?.clone();
    let host = authority.host().trim_start_matches('[').trim_end_matches(']').to_owned();
    let port = authority.port_u16().unwrap_or(if tls { 443 } else { 80 });
    let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(|e| super::http_send::io_said(&e))?;
    let _ = tcp.set_nodelay(true);
    let io: Box<dyn Io> = if tls { Box::new(secure(tcp, &host, r.verify_tls).await?) } else { Box::new(tcp) };
    let (client, connection) = h2::client::handshake(io).await.map_err(|e| said(&e))?;
    tokio::spawn(async move { drop(connection.await) });
    let mut client = client.ready().await.map_err(|e| said(&e))?;

    let mut builder = http::Request::post(format!("{}://{authority}{}", if tls { "https" } else { "http" }, r.method.trim()))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .header("user-agent", "portix-grpc");
    if r.timeout_ms > 0 {
        builder = builder.header("grpc-timeout", format!("{}m", r.timeout_ms));
    }
    for h in &r.metadata {
        builder = builder.header(h.name.trim().to_ascii_lowercase(), h.value.trim());
    }
    let request = builder.body(()).map_err(|_| "A metadata name or value has characters a header cannot hold.".to_owned())?;
    let (answer, mut send) = client.send_request(request, false).map_err(|e| said(&e))?;
    send.send_data(frames(&r.messages), true).map_err(|e| said(&e))?;

    let answer = answer.await.map_err(|e| said(&e))?;
    let (parts, mut body) = answer.into_parts();
    if parts.status != http::StatusCode::OK {
        return Err(format!("The server answered {} rather than a gRPC call.", parts.status.as_u16()));
    }
    let mut read = BytesMut::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(|e| said(&e))?;
        let _ = body.flow_control().release_capacity(chunk.len());
        read.extend_from_slice(&chunk);
        if read.len() > BODY_MAX {
            return Err("The answer is larger than 10 MB.".into());
        }
    }
    let trailers = body.trailers().await.map_err(|e| said(&e))?.unwrap_or_default();
    let messages = unframe(&read)?;
    // A call that fails at once answers with headers only: its status is there.
    let field = |name: &str| trailers.get(name).or_else(|| parts.headers.get(name)).and_then(|v| v.to_str().ok());
    let status = field("grpc-status").and_then(|s| s.trim().parse().ok()).unwrap_or(2);
    let message = field("grpc-message").map(unpercent).unwrap_or_default();
    Ok(Answer { status, message, headers: listed(&parts.headers), trailers: listed(&trailers), messages, millis: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX) })
}

/// Each message with gRPC's 5-byte prefix: not compressed, then its length.
fn frames(messages: &[Vec<u8>]) -> Bytes {
    let mut out = BytesMut::new();
    for m in messages {
        out.put_u8(0);
        out.put_u32(u32::try_from(m.len()).unwrap_or(u32::MAX));
        out.extend_from_slice(m);
    }
    out.freeze()
}

fn unframe(mut b: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    while b.len() >= 5 {
        let len = u32::from_be_bytes([b[1], b[2], b[3], b[4]]) as usize;
        if b.len() < 5 + len {
            return Err("The server's answer ended inside a message.".into());
        }
        if b[0] != 0 {
            return Err("The server compressed its answer, which Portix does not read.".into());
        }
        out.push(b[5..5 + len].to_vec());
        b = &b[5 + len..];
    }
    Ok(out)
}

fn listed(headers: &http::HeaderMap) -> Vec<Header> {
    headers.iter().map(|(n, v)| Header { name: n.to_string(), value: String::from_utf8_lossy(v.as_bytes()).into_owned() }).collect()
}

/// grpc-message is percent-encoded.
fn unpercent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn said(e: &h2::Error) -> String {
    if e.is_io() {
        "The connection broke.".into()
    } else if e.is_go_away() || e.is_reset() {
        format!("The server ended the call: {e}.")
    } else {
        format!("The server does not speak HTTP/2 here, or broke it off: {e}.")
    }
}

async fn secure(tcp: tokio::net::TcpStream, host: &str, verify: bool) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, String> {
    tls(tcp, host, client_config(verify, &[b"h2"], false)?).await
}

/// TLS over `tcp` to `host` with `config`.
pub(super) async fn tls(tcp: tokio::net::TcpStream, host: &str, config: rustls::ClientConfig) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, String> {
    let name = ServerName::try_from(host.to_owned()).map_err(|_| format!("{host} is not a host name."))?;
    tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, tcp).await.map_err(|e| format!("Could not make a secure connection: {e}."))
}

/// A client's TLS settings offering `alpn`, liked best first; TLS 1.3 only for QUIC, which needs it.
pub(super) fn client_config(verify: bool, alpn: &[&[u8]], tls13_only: bool) -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone());
    let builder = if tls13_only { builder.with_protocol_versions(&[&rustls::version::TLS13]) } else { builder.with_safe_default_protocol_versions() }.map_err(|e| e.to_string())?;
    let mut config = if verify {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        builder.with_root_certificates(roots).with_no_client_auth()
    } else {
        builder.dangerous().with_custom_certificate_verifier(Arc::new(AnyCertificate(provider))).with_no_client_auth()
    };
    config.alpn_protocols = alpn.iter().map(|a| a.to_vec()).collect();
    Ok(config)
}

/// Takes any certificate, for a server with its own, when the user turned checking off.
#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(&self, _: &rustls::pki_types::CertificateDer<'_>, _: &[rustls::pki_types::CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grpc_message_is_percent_decoded() {
        assert_eq!(unpercent("not%20found%3A%20x"), "not found: x");
        assert_eq!(unpercent("100%"), "100%");
    }

    /// A unary echo over h2c: the message comes back, with the status in the trailers.
    #[test]
    fn a_unary_call_comes_back_with_its_status() {
        let rt = crate::infra::runtime::runtime();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut conn = h2::server::handshake(tcp).await.unwrap();
            // Each request on its own task: the connection must keep being polled while the body is read.
            while let Some(Ok((request, mut reply))) = conn.accept().await {
                tokio::spawn(async move {
                    assert_eq!(request.uri().path(), "/echo.Echo/Say");
                    assert_eq!(request.headers()["authorization"], "Bearer t");
                    let mut body = request.into_body();
                    let mut got = Vec::new();
                    while let Some(Ok(c)) = body.data().await {
                        got.extend_from_slice(&c);
                    }
                    let mut send = reply.send_response(http::Response::builder().header("content-type", "application/grpc").body(()).unwrap(), false).unwrap();
                    send.send_data(Bytes::from(got), false).unwrap();
                    let mut trailers = http::HeaderMap::new();
                    trailers.insert("grpc-status", "0".parse().unwrap());
                    send.send_trailers(trailers).unwrap();
                });
            }
        });
        let request = Request {
            url: format!("http://127.0.0.1:{port}"),
            method: "/echo.Echo/Say".into(),
            metadata: vec![Header { name: "Authorization".into(), value: "Bearer t".into() }],
            messages: vec![vec![10, 2, b'h', b'i']],
            timeout_ms: 5000,
            verify_tls: true,
        };
        let answer = call(request, &AtomicBool::new(false)).unwrap();
        assert_eq!((answer.status, answer.messages), (0, vec![vec![10, 2, b'h', b'i']]));
    }
}

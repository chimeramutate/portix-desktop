//! `stream` for extensions: a WebSocket, server-sent events or a TCP
//! connection, each read on its own thread into a channel that `take` empties.

use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::http::Header;
use super::streams::Message;

/// The most streams one extension has open.
pub const MAX: usize = 8;
/// The longest `take` waits.
const WAIT_MAX: u32 = 1000;
/// The largest message kept whole.
const TEXT_MAX: usize = 1 << 20;

pub struct Stream {
    /// Each message, with the nanoseconds since opening when it came.
    rx: Receiver<(Message, u64)>,
    /// Text to send, for a WebSocket.
    tx: Option<Sender<String>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Stream {
    pub fn open(url: &str, headers: Vec<Header>) -> Result<Stream, String> {
        let url = url.trim().to_owned();
        let lower = url.to_ascii_lowercase();
        let ws = lower.starts_with("ws://") || lower.starts_with("wss://");
        let tcp = lower.starts_with("tcp://") || lower.starts_with("tls://");
        if !ws && !tcp && !lower.starts_with("http://") && !lower.starts_with("https://") {
            return Err(format!("{url} is not a ws://, wss://, http://, https://, tcp:// or tls:// address."));
        }
        let place = if tcp { Some(host_port(&url)?) } else { None };
        let (out, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let started = Instant::now();
        let say = move |kind: &str, text: String| {
            let took = started.elapsed();
            let at = u32::try_from(took.as_millis()).unwrap_or(u32::MAX);
            let nanos = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
            out.send((Message { kind: kind.into(), text: clip(text), at }, nanos)).is_ok()
        };
        let tx = if let Some((host, port)) = place {
            let (tx, texts) = mpsc::channel();
            let tls = lower.starts_with("tls://");
            std::thread::spawn(move || {
                if let Err(why) = socket(&host, port, tls, &texts, &quit, &say) {
                    say("error", why);
                }
            });
            Some(tx)
        } else if ws {
            let (tx, texts) = mpsc::channel();
            std::thread::spawn(move || {
                if let Err(why) = websocket(&url, &headers, &texts, &quit, &say) {
                    say("error", why);
                }
            });
            Some(tx)
        } else {
            std::thread::spawn(move || {
                if let Err(why) = events(&url, &headers, &quit, &say) {
                    say("error", why);
                }
            });
            None
        };
        Ok(Stream { rx, tx, stop })
    }

    pub fn send(&self, text: String) -> Result<(), String> {
        let tx = self.tx.as_ref().ok_or("Only a WebSocket or a TCP connection takes messages.")?;
        tx.send(text).map_err(|_| "The connection is closed.".into())
    }

    /// What came since the last call, each with its nanoseconds since opening.
    pub fn take_timed(&self, wait_ms: u32) -> Vec<(Message, u64)> {
        let mut got: Vec<(Message, u64)> = self.rx.try_iter().collect();
        if got.is_empty()
            && let Ok(m) = self.rx.recv_timeout(Duration::from_millis(wait_ms.min(WAIT_MAX).into()))
        {
            got.push(m);
            got.extend(self.rx.try_iter());
        }
        got
    }

    #[cfg(test)]
    pub fn take(&self, wait_ms: u32) -> Vec<Message> {
        self.take_timed(wait_ms).into_iter().map(|(m, _)| m).collect()
    }
}

fn clip(mut text: String) -> String {
    if text.len() > TEXT_MAX {
        let mut end = TEXT_MAX;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str(" …");
    }
    text
}

fn websocket(url: &str, headers: &[Header], texts: &Receiver<String>, stop: &AtomicBool, say: &impl Fn(&str, String) -> bool) -> Result<(), String> {
    use tungstenite::client::IntoClientRequest;
    use tungstenite::stream::MaybeTlsStream;
    use tungstenite::Message as Ws;

    let mut request = url.into_client_request().map_err(|e| format!("{url} is not a WebSocket address: {e}"))?;
    for h in headers {
        let name = tungstenite::http::HeaderName::try_from(h.name.trim()).map_err(|_| format!("{} is not a header name.", h.name.trim()))?;
        let value = tungstenite::http::HeaderValue::try_from(h.value.trim()).map_err(|_| format!("The value of {} is not a header value.", h.name.trim()))?;
        request.headers_mut().insert(name, value);
    }
    let (mut socket, answer) = tungstenite::connect(request).map_err(|e| match e {
        tungstenite::Error::Url(tungstenite::error::UrlError::UnableToConnect(_)) => "Could not connect to that address.".into(),
        tungstenite::Error::Http(r) => format!("The server answered {} and did not open a WebSocket.", r.status()),
        e => e.to_string(),
    })?;
    // Reads give up after a moment, so sends and Stop are seen.
    let tick = Some(Duration::from_millis(100));
    match socket.get_ref() {
        MaybeTlsStream::Plain(s) => s.set_read_timeout(tick),
        MaybeTlsStream::Rustls(s) => s.sock.set_read_timeout(tick),
        _ => Ok(()),
    }
    .map_err(|e| e.to_string())?;
    say("open", answer.status().to_string());
    loop {
        if stop.load(Ordering::SeqCst) {
            drop(socket.close(None));
            drop(socket.flush());
            return Ok(());
        }
        for text in texts.try_iter() {
            socket.send(Ws::text(text)).map_err(|e| e.to_string())?;
        }
        match socket.read() {
            Ok(Ws::Text(t)) => drop(say("text", t.to_string())),
            Ok(Ws::Binary(b)) => drop(say("binary", format!("{} bytes", b.len()))),
            Ok(Ws::Close(frame)) => {
                say("close", frame.map_or(String::new(), |f| format!("{} {}", f.code, f.reason)).trim().to_owned());
                return Ok(());
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                say("close", String::new());
                return Ok(());
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// The host and port of tcp://host:port or tls://host:port.
fn host_port(url: &str) -> Result<(String, u16), String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r).trim_end_matches('/');
    let bad = || format!("{url} is not an address like tcp://host:port.");
    if rest.contains(['/', '?', '#', '@']) {
        return Err(bad());
    }
    let (host, port) = rest.rsplit_once(':').ok_or_else(bad)?;
    let port = port.parse::<u16>().map_err(|_| bad())?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return Err(bad());
    }
    Ok((host.to_owned(), port))
}

/// A TCP connection, TLS on it for `tls`: what is sent comes as base64, what is read goes as base64.
// ponytail: the server's certificate is always checked; a broker with its own CA would want a setting.
fn socket(host: &str, port: u16, tls: bool, texts: &Receiver<String>, stop: &AtomicBool, say: &impl Fn(&str, String) -> bool) -> Result<(), String> {
    use base64::Engine;
    use std::io::{Read, Write};
    use std::net::ToSocketAddrs;
    use tokio_rustls::rustls;

    let addrs: Vec<_> = (host, port).to_socket_addrs().map_err(|_| "That host was not found.".to_owned())?.collect();
    let tcp = addrs.iter().find_map(|a| std::net::TcpStream::connect_timeout(a, Duration::from_secs(10)).ok()).ok_or("Could not connect to that address.")?;
    // Reads give up after a moment, so sends and Stop are seen.
    tcp.set_read_timeout(Some(Duration::from_millis(100))).map_err(|e| e.to_string())?;
    drop(tcp.set_nodelay(true));
    let mut conn: Box<dyn ReadWrite> = if tls {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let config = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(|e| e.to_string())?.with_root_certificates(roots).with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| format!("{host} is not a host name."))?;
        let client = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
        Box::new(rustls::StreamOwned::new(client, tcp))
    } else {
        Box::new(tcp)
    };
    say("open", String::new());
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        // Stop is read before what was sent goes out: whatever was sent before closing, a goodbye
        // such as MQTT's DISCONNECT, still reaches the server.
        let stopping = stop.load(Ordering::SeqCst);
        for text in texts.try_iter() {
            let bytes = b64.decode(text.trim()).map_err(|_| "What was sent is not base64.".to_owned())?;
            conn.write_all(&bytes).and_then(|()| conn.flush()).map_err(|e| super::http_send::io_said(&e))?;
        }
        if stopping {
            return Ok(());
        }
        match conn.read(&mut buf) {
            Ok(0) => {
                say("close", String::new());
                return Ok(());
            }
            Ok(n) => drop(say("bytes", b64.encode(&buf[..n]))),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(super::http_send::io_said(&e)),
        }
    }
}

trait ReadWrite: std::io::Read + std::io::Write + Send {}
impl<T: std::io::Read + std::io::Write + Send> ReadWrite for T {}

fn events(url: &str, headers: &[Header], stop: &AtomicBool, say: &impl Fn(&str, String) -> bool) -> Result<(), String> {
    let mut builder = ureq::http::Request::builder().method("GET").uri(url).header("Accept", "text/event-stream");
    for h in headers {
        builder = builder.header(h.name.trim(), h.value.trim());
    }
    // Redirects are not followed: the target would skip the extension's network check.
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).max_redirects_will_error(false).build().into();
    let answer = agent.run(builder.body(()).map_err(|e| e.to_string())?).map_err(|e| match e {
        ureq::Error::HostNotFound => "That host was not found.".into(),
        ureq::Error::ConnectionFailed => "Could not connect to that address.".into(),
        ureq::Error::Io(e) => super::http_send::io_said(&e),
        e => e.to_string(),
    })?;
    let status = answer.status();
    if !status.is_success() {
        return Err(format!("The server answered {status}."));
    }
    say("open", status.to_string());
    let reader = std::io::BufReader::new(answer.into_body().into_reader());
    let (mut name, mut data) = (String::new(), Vec::<String>::new());
    // ponytail: a quiet server holds this read; Stop is seen at the next line,
    // the thread ends with the connection.
    for line in reader.lines() {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let line = line.map_err(|e| e.to_string())?;
        if line.is_empty() {
            if !data.is_empty() {
                let text = data.join("\n");
                let text = if name.is_empty() || name == "message" { text } else { format!("{name}: {text}") };
                if !say("event", text) {
                    return Ok(());
                }
            }
            (name, data) = (String::new(), Vec::new());
        } else if let Some(v) = line.strip_prefix("data:") {
            data.push(v.strip_prefix(' ').unwrap_or(v).to_owned());
        } else if let Some(v) = line.strip_prefix("event:") {
            name = v.trim().to_owned();
        }
    }
    say("close", String::new());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_server_sent_events() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            drop(std::io::Read::read(&mut s, &mut buf));
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: one\n\nevent: tick\ndata: a\ndata: b\n\n").unwrap();
        });
        let s = Stream::open(&format!("http://127.0.0.1:{port}/"), vec![]).unwrap();
        let mut got = Vec::new();
        while !got.iter().any(|(m, _): &(Message, u64)| m.kind == "close" || m.kind == "error") {
            got.extend(s.take_timed(1000));
        }
        let seen: Vec<_> = got.iter().map(|(m, _)| (m.kind.as_str(), m.text.as_str())).collect();
        assert_eq!(seen, [("open", "200 OK"), ("event", "one"), ("event", "tick: a\nb"), ("close", "")]);
        // The nanoseconds go on from each other and agree with the milliseconds.
        assert!(got.windows(2).all(|w| w[0].1 <= w[1].1));
        assert!(got.iter().all(|(m, nanos)| nanos / 1_000_000 == u64::from(m.at)));
    }

    #[test]
    fn events_do_not_follow_a_redirect() {
        // Another port stands for a host the extension was not granted.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut s, _)) = listener.accept() else { return };
                let mut buf = [0u8; 2048];
                let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
                let answer = if String::from_utf8_lossy(&buf[..n]).starts_with("GET /inside") {
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: secret\n\n".to_owned()
                } else {
                    format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/inside\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                };
                drop(s.write_all(answer.as_bytes()));
            }
        });
        let s = Stream::open(&format!("http://127.0.0.1:{port}/"), vec![]).unwrap();
        let mut got = Vec::new();
        while !got.iter().any(|m: &Message| m.kind == "close" || m.kind == "error") {
            got.extend(s.take(1000));
        }
        assert!(got.iter().all(|m| !m.text.contains("secret")), "{:?}", got.iter().map(|m| (&m.kind, &m.text)).collect::<Vec<_>>());
        assert!(got.iter().any(|m| m.kind == "error" && m.text.contains("302")));
    }

    #[test]
    fn echoes_on_a_websocket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            while let Ok(m) = ws.read() {
                if m.is_text() {
                    ws.send(m).unwrap();
                }
            }
        });
        let s = Stream::open(&format!("ws://127.0.0.1:{port}/"), vec![]).unwrap();
        s.send("hi".into()).unwrap();
        let mut got = Vec::new();
        while got.len() < 2 {
            got.extend(s.take(1000));
        }
        assert_eq!((got[0].kind.as_str(), got[1].kind.as_str(), got[1].text.as_str()), ("open", "text", "hi"));
        assert!(Stream::open("ftp://x", vec![]).is_err());
    }

    #[test]
    fn echoes_bytes_on_a_tcp_connection() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 64];
            let n = std::io::Read::read(&mut s, &mut buf).unwrap();
            s.write_all(&buf[..n]).unwrap();
        });
        let s = Stream::open(&format!("tcp://127.0.0.1:{port}"), vec![]).unwrap();
        // 0x10 0x00 0xff: bytes that are not text.
        s.send("EAD/".into()).unwrap();
        let mut got = Vec::new();
        while !got.iter().any(|m: &Message| m.kind == "close" || m.kind == "error") {
            got.extend(s.take(1000));
        }
        let seen: Vec<_> = got.iter().map(|m| (m.kind.as_str(), m.text.as_str())).collect();
        assert_eq!(seen, [("open", ""), ("bytes", "EAD/"), ("close", "")]);
        assert!(Stream::open("tcp://127.0.0.1", vec![]).is_err());
        assert!(Stream::open("tcp://host:1/path", vec![]).is_err());
    }

    #[test]
    fn what_is_sent_before_closing_still_goes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            drop(std::io::Read::read_to_end(&mut s, &mut got));
            got
        });
        let s = Stream::open(&format!("tcp://127.0.0.1:{port}"), vec![]).unwrap();
        while !s.take(1000).iter().any(|m| m.kind == "open") {}
        // MQTT's DISCONNECT, then closed at once.
        s.send("4AA=".into()).unwrap();
        drop(s);
        assert_eq!(server.join().unwrap(), [0xE0, 0]);
    }
}

//! `http::send` for extensions: one request, its whole answer.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::http::{Header, Part, Payload, Request, Response, ResponseBytes, Settings, Version};
use super::http_next;

const TIMEOUT: Duration = Duration::from_secs(30);
/// The longest `send-with` waits.
const TIMEOUT_MAX: u32 = 600_000;
/// The largest file sent.
const FILE_MAX: u64 = 100 << 20;
/// The most of an answer's body read.
const BODY_MAX: u64 = 10 << 20;
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// `send`'s settings: 30 s, redirects followed, certificates checked, no proxy.
pub fn plain() -> Settings {
    Settings { timeout_ms: 0, follow_redirects: true, verify_tls: true, proxy: String::new() }
}

/// `stop` set while it waits gives up on the answer; the request itself runs
/// out on its own. `allowed` says whether a file may be read for the body.
/// An answer, how long it took from sending to its whole body, and the version it came over.
pub type Timed = (ResponseBytes, Duration, Version);

pub fn send(request: Request, settings: Settings, version: Version, payload: Option<Payload>, allowed: impl Fn(&std::path::Path) -> bool, may_connect: impl Fn(&str) -> bool + Send + 'static, stop: &AtomicBool) -> Result<Timed, String> {
    let body = body(&request, payload, allowed)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || drop(tx.send(send_now_checked(request, settings, version, body, may_connect))));
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(answer) => return answer,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("The request stopped.".into()),
            Err(_) if stop.load(Ordering::SeqCst) => return Err("Cancelled.".into()),
            Err(_) => {}
        }
    }
}

/// Sends in the background: the answer comes on the receiver. Dropping it
/// gives up on the answer; the request itself runs out on its own.
/// `running` counts the sends not finished yet, given up on or not.
pub fn start(request: Request, settings: Settings, version: Version, payload: Option<Payload>, allowed: impl Fn(&std::path::Path) -> bool, may_connect: impl Fn(&str) -> bool + Send + 'static, running: &Arc<AtomicUsize>) -> Result<mpsc::Receiver<Result<Timed, String>>, String> {
    let body = body(&request, payload, allowed)?;
    let (tx, rx) = mpsc::channel();
    running.fetch_add(1, Ordering::SeqCst);
    let running = running.clone();
    std::thread::spawn(move || {
        let answer = send_now_checked(request, settings, version, body, may_connect);
        running.fetch_sub(1, Ordering::SeqCst);
        drop(tx.send(answer));
    });
    Ok(rx)
}

/// The bytes sent, and the Content-Type they need when the request names none.
type Body = (Vec<u8>, Option<String>);

fn body(request: &Request, payload: Option<Payload>, allowed: impl Fn(&std::path::Path) -> bool) -> Result<Body, String> {
    let read = |path: &str| -> Result<(Vec<u8>, String), String> {
        let path = std::path::Path::new(path);
        let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        if !allowed(path) {
            return Err(format!("Choose {name} again: Portix sends only files you chose for this extension."));
        }
        let size = std::fs::metadata(path).map_err(|_| format!("{name} is not there any more."))?.len();
        if size > FILE_MAX {
            return Err(format!("{name} is larger than {} MB.", FILE_MAX >> 20));
        }
        Ok((std::fs::read(path).map_err(|e| format!("Could not read {name}: {e}"))?, name))
    };
    match payload {
        None => Ok((request.body.clone().into_bytes(), None)),
        Some(Payload::File(path)) => Ok((read(&path)?.0, Some("application/octet-stream".into()))),
        Some(Payload::Parts(parts)) => {
            let boundary = format!("----PortixBoundary{:016x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64));
            let mut out = Vec::new();
            for Part { name, value, file } in parts {
                let name = name.replace(['"', '\r', '\n'], "");
                out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                if file {
                    let (bytes, file_name) = read(&value)?;
                    let file_name = file_name.replace(['"', '\r', '\n'], "");
                    out.extend_from_slice(format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
                    out.extend_from_slice(&bytes);
                } else {
                    out.extend_from_slice(format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}").as_bytes());
                }
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            Ok((out, Some(format!("multipart/form-data; boundary={boundary}"))))
        }
    }
}

#[cfg(test)]
fn send_now(request: Request, settings: Settings, (body, kind): Body) -> Result<ResponseBytes, String> {
    send_now_checked(request, settings, Version::Http1, (body, kind), |_| true).map(|(r, ..)| r)
}

fn send_now_checked(request: Request, settings: Settings, version: Version, (mut body, mut kind): Body, may_connect: impl Fn(&str) -> bool) -> Result<Timed, String> {
    let mut method = request.method.trim().to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("{method} is not a method Portix sends."));
    }
    let timeout = match settings.timeout_ms {
        0 => Some(TIMEOUT),
        // The largest asks for no limit: it waits until answered or cancelled.
        u32::MAX => None,
        ms => Some(Duration::from_millis(ms.min(TIMEOUT_MAX).into())),
    };
    // A proxy takes HTTP/1.1 only: asked for another, it is refused; left to choose, HTTP/1.1 it is.
    let version = match version {
        Version::Http2 | Version::Http3 if !settings.proxy.trim().is_empty() => return Err("A proxy takes HTTP/1.1 only: send it over HTTP/1.1, or with no proxy.".into()),
        Version::Auto | Version::Http3Fallback if !settings.proxy.trim().is_empty() => Version::Http1,
        v => v,
    };
    // Redirects are handled below so each target passes the extension's network grant.
    let mut config = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(timeout).max_redirects(0).max_redirects_will_error(false);
    if !settings.verify_tls {
        config = config.tls_config(ureq::tls::TlsConfig::builder().disable_verification(true).build());
    }
    if !settings.proxy.trim().is_empty() {
        config = config.proxy(Some(ureq::Proxy::new(settings.proxy.trim()).map_err(|_| format!("{} is not a proxy address.", settings.proxy.trim()))?));
    }
    let agent: ureq::Agent = config.build().into();
    // A multipart body's boundary is ours: its Content-Type goes over the request's.
    let multipart = kind.as_deref().is_some_and(|k| k.starts_with("multipart/"));
    let mut named = request.headers.iter().any(|h| h.name.trim().eq_ignore_ascii_case("content-type"));
    let mut headers = request.headers;
    let mut url = url::Url::parse(request.url.trim()).map_err(|_| "That is not a valid request URL.".to_string())?;
    let started = Instant::now();
    let said = |e: &ureq::Error| said(e, timeout.unwrap_or_default());
    let mut redirects = 0;
    let answer = loop {
        if !may_connect(url.as_str()) {
            return Err(format!("This extension may not connect to {}.", url));
        }
        let mut sent: Vec<(String, String)> = headers.iter().filter(|h| !(multipart && h.name.trim().eq_ignore_ascii_case("content-type"))).map(|h| (h.name.trim().to_owned(), h.value.trim().to_owned())).collect();
        if let Some(kind) = kind.as_deref().filter(|_| multipart || !named) {
            sent.push(("Content-Type".into(), kind.to_owned()));
        }
        let x = http_next::Exchange { headers: &sent, body: &body, verify: settings.verify_tls, limit: BODY_MAX as usize };
        let next = http_next::once(version, &method, &url, &x, timeout.map(|t| t.saturating_sub(started.elapsed())), &waited(timeout.unwrap_or_default()))?;
        let got = if let Some(got) = next {
            got
        } else {
            let mut builder = ureq::http::Request::builder().method(method.as_str()).uri(url.as_str());
            for (n, v) in &sent {
                builder = builder.header(n, v);
            }
            let req = builder.body(body.clone()).map_err(|e| e.to_string())?;
            let mut response = agent.run(req).map_err(|e| said(&e))?;
            let headers = response.headers().iter().map(|(name, value)| Header { name: name.to_string(), value: String::from_utf8_lossy(value.as_bytes()).into_owned() }).collect();
            let status = response.status().as_u16();
            let body = response.body_mut().with_config().limit(BODY_MAX).read_to_vec().map_err(|e| said(&e))?;
            http_next::Got { version: Version::Http1, status, headers, body }
        };
        let status = got.status;
        let location = got.headers.iter().find(|h| h.name.eq_ignore_ascii_case("location")).map(|h| h.value.clone());
        if settings.follow_redirects && matches!(status, 301 | 302 | 303 | 307 | 308) && let Some(location) = location {
            if redirects >= 10 { return Err("The server redirected too many times.".into()); }
            let target = url.join(&location).map_err(|_| "The server sent an invalid redirect address.".to_string())?;
            if url.scheme() == "https" && target.scheme() != "https" {
                return Err("The server tried to redirect from HTTPS to an insecure address.".into());
            }
            if !may_connect(target.as_str()) {
                return Err(format!("This extension may not follow a redirect to {}.", target));
            }
            if target.origin() != url.origin() {
                headers.retain(|h| !matches!(h.name.trim().to_ascii_lowercase().as_str(), "authorization" | "cookie" | "proxy-authorization"));
            }
            if (status == 303 && method != "HEAD") || (matches!(status, 301 | 302) && method == "POST") {
                method = "GET".into();
                body.clear();
                kind = None;
                named = false;
                headers.retain(|h| !matches!(h.name.trim().to_ascii_lowercase().as_str(), "content-length" | "content-type" | "transfer-encoding"));
            }
            redirects += 1;
            url = target;
            continue;
        }
        break got;
    };
    let http_next::Got { version, status, headers, body } = answer;
    let took = started.elapsed();
    let millis = u32::try_from(took.as_millis()).unwrap_or(u32::MAX);
    Ok((ResponseBytes { status, headers, body, millis }, took, version))
}

/// The answer with its body as text, as `send` and `send-with` give it.
pub fn text(r: ResponseBytes) -> Response {
    Response { status: r.status, headers: r.headers, body: String::from_utf8_lossy(&r.body).into_owned(), millis: r.millis }
}

/// Why there is no answer, in words a person can act on.
fn said(e: &ureq::Error, timeout: Duration) -> String {
    match e {
        ureq::Error::Timeout(_) => waited(timeout),
        ureq::Error::HostNotFound => "That host was not found.".into(),
        ureq::Error::ConnectionFailed => "Could not connect to that address.".into(),
        ureq::Error::ConnectProxyFailed(why) => format!("The proxy would not connect to the address: {why}."),
        ureq::Error::BodyExceedsLimit(_) => format!("The answer is larger than {} MB.", BODY_MAX >> 20),
        ureq::Error::Io(e) => io_said(e),
        e => e.to_string(),
    }
}

/// That no answer came within `timeout`.
fn waited(timeout: Duration) -> String {
    if timeout.as_millis().is_multiple_of(1000) { format!("No answer within {} s.", timeout.as_secs()) } else { format!("No answer within {} ms.", timeout.as_millis()) }
}

/// A failed connection, in words, without the OS's error number.
pub(super) fn io_said(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused => "The connection was refused: nothing is listening at that address and port.".into(),
        ConnectionReset | ConnectionAborted | UnexpectedEof => "The server closed the connection before it answered.".into(),
        TimedOut => "The connection timed out.".into(),
        NetworkUnreachable | HostUnreachable | AddrNotAvailable => "That address cannot be reached from this network.".into(),
        _ => {
            let text = e.to_string();
            let text = text.split(" (os error").next().unwrap_or(&text);
            format!("Could not reach the server: {}.", text.trim_end_matches('.'))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn sends_method_headers_and_body_and_a_404_is_an_answer() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while !String::from_utf8_lossy(&got).contains("\"a\":1}") {
                let n = socket.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"err\":\"no\"}\n").unwrap();
            String::from_utf8_lossy(&got).into_owned()
        });

        let headers = vec![Header { name: "X-Token".into(), value: "abc".into() }];
        let r = Request { method: "post".into(), url: format!("http://127.0.0.1:{port}/users?id=1"), headers, body: "{\"a\":1}".into() };
        let answer = send_now(r, plain(), (b"{\"a\":1}".to_vec(), None)).unwrap();

        let seen = server.join().unwrap().to_ascii_lowercase();
        assert!(seen.starts_with("post /users?id=1 http/1.1"), "{seen}");
        assert!(seen.contains("x-token: abc"), "{seen}");
        assert_eq!(answer.status, 404);
        assert_eq!(answer.body, b"{\"err\":\"no\"}\n");
        assert_eq!(text(answer.clone()).body, "{\"err\":\"no\"}\n");
        assert!(answer.headers.iter().any(|h| h.name == "content-type" && h.value == "application/json"));
    }

    #[test]
    fn a_closed_port_is_said_in_words() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let r = Request { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), headers: vec![], body: String::new() };
        let e = send_now(r, plain(), (Vec::new(), None)).unwrap_err();
        assert_eq!(e, "The connection was refused: nothing is listening at that address and port.");
        let other = std::io::Error::other("Broken pipe (os error 32)");
        assert_eq!(io_said(&other), "Could not reach the server: Broken pipe.");
    }

    #[test]
    fn a_send_given_up_on_counts_as_running_until_it_ends() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let running = Arc::new(AtomicUsize::new(0));
        let r = Request { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), headers: vec![], body: String::new() };
        drop(start(r, plain(), Version::Http1, None, |_| false, |_| true, &running).unwrap());
        assert_eq!(running.load(Ordering::SeqCst), 1, "dropping the answer does not end the request");
        // The server hangs up; the send ends and stops counting.
        drop(listener.accept().unwrap());
        let started = Instant::now();
        while running.load(Ordering::SeqCst) > 0 {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn cancel_gives_up_on_a_server_that_never_answers() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            s.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let answer = send(Request { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), headers: vec![], body: String::new() }, plain(), Version::Http1, None, |_| false, |_| true, &stop);
        assert_eq!(answer.unwrap_err(), "Cancelled.");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(listener);
    }

    #[test]
    fn a_method_outside_the_list_is_refused() {
        assert!(send_now(Request { method: "TRACE".into(), url: "http://127.0.0.1:1/".into(), headers: vec![], body: String::new() }, plain(), (vec![], None)).is_err());
    }

    #[test]
    fn parts_carry_text_and_a_chosen_file_and_refuse_any_other() {
        let dir = std::env::temp_dir().join(format!("portix-parts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.bin");
        std::fs::write(&file, [0u8, 1, 2]).unwrap();
        let path = file.to_string_lossy().into_owned();
        let r = Request { method: "POST".into(), url: String::new(), headers: vec![], body: String::new() };
        let parts = || Some(Payload::Parts(vec![Part { name: "note".into(), value: "hi".into(), file: false }, Part { name: "up".into(), value: path.clone(), file: true }]));
        let (bytes, kind) = body(&r, parts(), |p| p == file).unwrap();
        let kind = kind.unwrap();
        let boundary = kind.strip_prefix("multipart/form-data; boundary=").unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("name=\"note\"\r\n\r\nhi\r\n"), "{text}");
        assert!(text.contains("name=\"up\"; filename=\"a.bin\""), "{text}");
        assert!(bytes.windows(3).any(|w| w == [0, 1, 2]));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
        assert!(body(&r, parts(), |_| false).unwrap_err().starts_with("Choose a.bin again"));
        assert_eq!(body(&r, Some(Payload::File(path.clone())), |p| p == file).unwrap().0, vec![0, 1, 2]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_redirect_not_followed_is_the_answer() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).unwrap();
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: s=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let settings = Settings { follow_redirects: false, timeout_ms: 2000, ..plain() };
        let r = Request { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), headers: vec![], body: String::new() };
        let answer = send_now(r, settings, (vec![], None)).unwrap();
        assert_eq!(answer.status, 302);
        assert!(answer.headers.iter().any(|h| h.name == "set-cookie" && h.value == "s=1"));
    }

    #[test]
    fn a_redirect_to_a_disallowed_origin_is_refused() {
        // The allowed origin answers 302 to another port; only the first origin
        // is granted, so following must stop at the re-check.
        let internal = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let internal_port = internal.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = internal.accept() {
                let _ = s.read(&mut [0u8; 2048]);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nSECRET");
            }
        });
        let allowed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let allowed_port = allowed.local_addr().unwrap().port();
        let redirect = format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{internal_port}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = allowed.accept() {
                let _ = s.read(&mut [0u8; 2048]);
                let _ = s.write_all(redirect.as_bytes());
            }
        });
        let origin = format!("http://127.0.0.1:{allowed_port}");
        let r = Request { method: "GET".into(), url: format!("{origin}/"), headers: vec![], body: String::new() };
        let settings = Settings { timeout_ms: 2000, ..plain() };
        let err = send_now_checked(r, settings, Version::Http1, (vec![], None), move |u| u.starts_with(&origin)).unwrap_err();
        assert!(err.contains("may not follow a redirect"), "{err}");
    }

    #[test]
    fn http2_sends_over_h2c_and_follows_a_redirect() {
        let rt = crate::infra::runtime::runtime();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        // Each send dials its own connection: the redirect comes on a second.
        rt.spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut conn = h2::server::handshake(tcp).await.unwrap();
                    while let Some(Ok((request, mut reply))) = conn.accept().await {
                        let path = request.uri().path().to_owned();
                        let seen = format!("{} {path} {}", request.method(), request.headers()["x-token"].to_str().unwrap());
                        let mut body = request.into_body();
                        let mut got = Vec::new();
                        while let Some(Ok(c)) = body.data().await {
                            got.extend_from_slice(&c);
                        }
                        let answer = if path == "/old" { http::Response::builder().status(307).header("location", "/new") } else { http::Response::builder().status(201) };
                        let mut send = reply.send_response(answer.body(()).unwrap(), false).unwrap();
                        send.send_data(bytes::Bytes::from(format!("{seen} {}", String::from_utf8_lossy(&got))), true).unwrap();
                    }
                });
            }
        });
        let headers = vec![Header { name: "X-Token".into(), value: "abc".into() }];
        let r = Request { method: "POST".into(), url: format!("http://127.0.0.1:{port}/old"), headers, body: "hi".into() };
        let (answer, _, used) = send_now_checked(r, plain(), Version::Http2, (b"hi".to_vec(), None), |_| true).unwrap();
        assert_eq!((answer.status, used), (201, Version::Http2));
        assert_eq!(String::from_utf8_lossy(&answer.body), "POST /new abc hi");
    }

    #[test]
    fn http2_and_http3_refuse_a_proxy_and_http3_needs_https() {
        let r = || Request { method: "GET".into(), url: "http://127.0.0.1:9/".into(), headers: vec![], body: String::new() };
        let proxied = Settings { proxy: "http://127.0.0.1:8080".into(), ..plain() };
        assert!(send_now_checked(r(), proxied, Version::Http2, (vec![], None), |_| true).unwrap_err().contains("HTTP/1.1 only"));
        assert_eq!(send_now_checked(r(), plain(), Version::Http3, (vec![], None), |_| true).unwrap_err(), "HTTP/3 needs an https:// address.");
    }


    #[test]
    #[ignore = "reaches the internet"]
    fn a_public_server_answers_over_http2_and_http3() {
        // Asked for, and fallen to: Auto takes HTTP/2 where the server agrees to it.
        for (asked, came) in [(Version::Http2, Version::Http2), (Version::Http3, Version::Http3), (Version::Auto, Version::Http2), (Version::Http3Fallback, Version::Http3)] {
            let r = Request { method: "GET".into(), url: "https://cloudflare.com/cdn-cgi/trace".into(), headers: vec![], body: String::new() };
            let (answer, _, used) = send_now_checked(r, plain(), asked, (vec![], None), |_| true).unwrap();
            let body = String::from_utf8_lossy(&answer.body);
            assert_eq!(used, came);
            assert!(body.contains(if came == Version::Http3 { "http=http/3" } else { "http=http/2" }), "{body}");
        }
        // github.com has no HTTP/3: it falls back, within the 3 s QUIC is given.
        let r = Request { method: "GET".into(), url: "https://github.com/".into(), headers: vec![], body: String::new() };
        let started = Instant::now();
        let (answer, _, used) = send_now_checked(r, plain(), Version::Http3Fallback, (vec![], None), |_| true).unwrap();
        assert_eq!((answer.status, used), (200, Version::Http2));
        assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    }


    #[test]
    fn auto_and_http3_fallback_send_http1_to_http_and_fallback_dials_tcp_when_quic_fails() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().take(2).flatten() {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf);
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
            }
        });
        for asked in [Version::Auto, Version::Http3Fallback] {
            let r = Request { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), headers: vec![], body: String::new() };
            let (answer, _, used) = send_now_checked(r, plain(), asked, (vec![], None), |_| true).unwrap();
            assert_eq!((answer.status, used), (200, Version::Http1));
        }
        // Nothing listens over UDP or TCP: QUIC gives up, then the TCP fallback is what says why.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let r = Request { method: "GET".into(), url: format!("https://127.0.0.1:{closed}/"), headers: vec![], body: String::new() };
        let e = send_now_checked(r, plain(), Version::Http3Fallback, (vec![], None), |_| true).unwrap_err();
        assert!(e.starts_with("The connection was refused"), "{e}");
    }

}

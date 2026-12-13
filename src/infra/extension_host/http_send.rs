//! `http::send` for extensions: one request, its whole answer as text.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::http::{Header, Request, Response};

const TIMEOUT: Duration = Duration::from_secs(30);
/// The most of an answer's body read.
const BODY_MAX: u64 = 10 << 20;
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// `stop` set while it waits gives up on the answer; the request itself runs out on its own.
pub fn send(request: Request, stop: &AtomicBool) -> Result<Response, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || drop(tx.send(send_now(request))));
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(answer) => return answer,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("The request stopped.".into()),
            Err(_) if stop.load(Ordering::SeqCst) => return Err("Cancelled.".into()),
            Err(_) => {}
        }
    }
}

fn send_now(request: Request) -> Result<Response, String> {
    let method = request.method.trim().to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("{method} is not a method Portix sends."));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(TIMEOUT)).build().into();
    let mut builder = ureq::http::Request::builder().method(method.as_str()).uri(request.url.trim());
    for h in &request.headers {
        builder = builder.header(h.name.trim(), h.value.trim());
    }
    let started = Instant::now();
    let answer = if request.body.is_empty() {
        builder.body(()).map_err(|e| e.to_string()).and_then(|r| agent.run(r).map_err(|e| said(&e)))
    } else {
        builder.body(request.body).map_err(|e| e.to_string()).and_then(|r| agent.run(r).map_err(|e| said(&e)))
    };
    let mut answer = answer?;
    let headers = answer.headers().iter().map(|(name, value)| Header { name: name.to_string(), value: String::from_utf8_lossy(value.as_bytes()).into_owned() }).collect();
    let status = answer.status().as_u16();
    let body = answer.body_mut().with_config().limit(BODY_MAX).read_to_vec().map_err(|e| said(&e))?;
    let millis = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    Ok(Response { status, headers, body: String::from_utf8_lossy(&body).into_owned(), millis })
}

/// Why there is no answer, in words a person can act on.
fn said(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => format!("No answer within {} s.", TIMEOUT.as_secs()),
        ureq::Error::HostNotFound => "That host was not found.".into(),
        ureq::Error::ConnectionFailed => "Could not connect to that address.".into(),
        ureq::Error::BodyExceedsLimit(_) => format!("The answer is larger than {} MB.", BODY_MAX >> 20),
        e => e.to_string(),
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
        let answer = send_now(Request { method: "post".into(), url: format!("http://127.0.0.1:{port}/users?id=1"), headers, body: "{\"a\":1}".into() }).unwrap();

        let seen = server.join().unwrap().to_ascii_lowercase();
        assert!(seen.starts_with("post /users?id=1 http/1.1"), "{seen}");
        assert!(seen.contains("x-token: abc"), "{seen}");
        assert_eq!(answer.status, 404);
        assert_eq!(answer.body, "{\"err\":\"no\"}\n");
        assert!(answer.headers.iter().any(|h| h.name == "content-type" && h.value == "application/json"));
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
        let answer = send(Request { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), headers: vec![], body: String::new() }, &stop);
        assert_eq!(answer.unwrap_err(), "Cancelled.");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(listener);
    }

    #[test]
    fn a_method_outside_the_list_is_refused() {
        assert!(send_now(Request { method: "TRACE".into(), url: "http://127.0.0.1:1/".into(), headers: vec![], body: String::new() }).is_err());
    }
}

//! Running the one program a `process:exec` capability allows: by name,
//! without a shell, with a small environment, a time limit and an output
//! limit (its newest part is kept). The caller has already checked the capability.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_OUTPUT: u64 = 8 << 20;

#[derive(Debug)]
pub struct Output {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// PATH as a login shell would have it: an app opened from the Dock gets
/// only the system folders, where Homebrew and user tools are not.
#[cfg(unix)]
fn path() -> String {
    let mut dirs: Vec<String> = std::env::var("PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(String::from).collect();
    let home = std::env::var("HOME").unwrap_or_default();
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].iter().map(|d| d.to_string()).chain([format!("{home}/.local/bin"), format!("{home}/bin")]) {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.join(":")
}

/// Windows apps get the user's full PATH already.
#[cfg(windows)]
fn path() -> String {
    std::env::var("PATH").unwrap_or_default()
}

/// Only what a command-line tool needs to find its own settings; ssh also
/// needs the agent's socket to use the keys loaded in ssh-agent.
#[cfg(unix)]
const KEEP_ENV: &[&str] = &["HOME", "USER", "LANG", "KUBECONFIG", "SSH_AUTH_SOCK"];
/// Windows tools also need the system folder and the user's profile folders.
#[cfg(windows)]
const KEEP_ENV: &[&str] = &["SystemRoot", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "PATHEXT", "KUBECONFIG"];

/// Reads everything the program writes, so it runs to its end, and keeps
/// the newest [`MAX_OUTPUT`] bytes from the start of a whole line: the end
/// of a long log is the part wanted.
fn drain(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let max = MAX_OUTPUT as usize;
        let (mut buf, mut chunk, mut cut) = (Vec::new(), vec![0u8; 64 << 10], false);
        loop {
            match r.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    // Dropped in big steps, so the copying stays rare.
                    if buf.len() > 2 * max {
                        buf.drain(..buf.len() - max);
                        cut = true;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if buf.len() > max {
            buf.drain(..buf.len() - max);
            cut = true;
        }
        if cut {
            let start = buf.iter().position(|b| *b == b'\n').map_or(buf.len(), |i| i + 1);
            buf.drain(..start);
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

pub fn run(command: &str, args: &[String]) -> Result<Output, String> {
    // The demo touches nothing on this computer.
    if crate::infra::ssh::backend::on() {
        return Err(format!("Extensions do not run programs in demo mode, so {command} did not run."));
    }
    let mut cmd = Command::new(command);
    cmd.args(args).env_clear().env("PATH", path()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for key in KEEP_ENV {
        if let Ok(v) = std::env::var(key) {
            cmd.env(key, v);
        }
    }
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{command} is not installed, or not on PATH."),
        _ => format!("{command} did not start: {e}"),
    })?;
    let (out, err) = (drain(child.stdout.take().expect("piped")), drain(child.stderr.take().expect("piped")));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code().unwrap_or(-1),
            Ok(None) if started.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{command} did not finish within {} s and was stopped.", TIMEOUT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    };
    Ok(Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn runs_without_a_shell() {
        // `;` and `$HOME` reach echo as plain text: no shell expands them.
        let out = run("echo", &["a;b".into(), "$HOME".into()]).unwrap();
        assert_eq!((out.status, out.stdout.as_str()), (0, "a;b $HOME\n"));
        assert!(run("no-such-program-portix", &[]).unwrap_err().contains("not installed"));
        assert!(path().contains("/opt/homebrew/bin"));
    }

    #[test]
    fn a_long_output_keeps_its_newest_whole_lines() {
        // 12 MB of numbered lines: more than is kept, so the oldest go.
        let out = run("sh", &["-c".into(), "i=0; while [ $i -lt 1500 ]; do printf '%s %08d\\n' \"$(head -c 8000 /dev/zero | tr '\\0' x)\" $i; i=$((i+1)); done".into()]).unwrap();
        assert_eq!(out.status, 0, "the program ran to its end");
        assert!(out.stdout.len() as u64 <= MAX_OUTPUT);
        assert!(out.stdout.ends_with("x 00001499\n"), "the newest line is kept");
        assert!(out.stdout.starts_with('x') && out.stdout.lines().all(|l| l.len() == 8009), "only whole lines");
    }
}

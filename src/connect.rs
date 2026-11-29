#![allow(dead_code)] // consumed by Task 7; drop this then

use std::collections::HashMap;

use portix_ssh::domain::profile::SshProfile;

use crate::profiles::{AuthMethod, Profile};

pub enum PasswordSource {
    Saved(String),
    Ask,
}

pub fn password_source(read: Result<Option<String>, String>) -> PasswordSource {
    match read {
        Ok(Some(pw)) if !pw.is_empty() => PasswordSource::Saved(pw),
        _ => PasswordSource::Ask,
    }
}

/// Holds secrets: deliberately no `Debug`.
#[derive(Default)]
pub struct Secrets {
    pub passwords: HashMap<String, String>,
    pub passphrases: HashMap<String, String>,
}

/// Jump hosts of `target`, outermost first, ending with `target` itself.
pub fn chain<'a>(target: &'a Profile, all: &'a [Profile]) -> Result<Vec<&'a Profile>, String> {
    let mut out = vec![target];
    let mut cur = target;
    // The Flutter app may write "" for "no jump".
    while let Some(id) = cur.jump_profile_id.as_deref().filter(|s| !s.is_empty()) {
        let next = all.iter().find(|p| p.id == id).ok_or("jump profile not found")?;
        if out.iter().any(|p| std::ptr::eq(*p, next) || p.id == next.id) {
            return Err("jump loop".into());
        }
        out.push(next);
        cur = next;
    }
    out.reverse();
    Ok(out)
}

fn valid_user(u: &str) -> bool {
    !u.is_empty()
        && u.len() <= 32
        && !u.starts_with('-')
        && u.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// The host reaches known_hosts, so no whitespace or control characters.
fn valid_host(h: &str) -> bool {
    if h.is_empty() || h.len() > 253 || h.starts_with('-') {
        return false;
    }
    let name = h.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
    let v6 = h.contains(':') && h.chars().all(|c| c.is_ascii_hexdigit() || ":.".contains(c));
    name || v6
}

fn hop(p: &Profile, secrets: &Secrets, jump: Option<Box<SshProfile>>) -> Result<SshProfile, String> {
    if !valid_host(&p.host) {
        return Err("invalid host".into());
    }
    if !valid_user(&p.username) {
        return Err("invalid username".into());
    }
    let port = match p.port {
        None => 22,
        Some(n) => u16::try_from(n).ok().filter(|&n| n != 0).ok_or("invalid port")?,
    };
    let (password, private_key_path, key_passphrase) = match (p.auth_method, p.private_key_path.as_deref()) {
        (AuthMethod::Password, _) => (secrets.passwords.get(&p.id).cloned(), None, None),
        // ssh-agent: portix-ssh falls back to it when both are None.
        (AuthMethod::SshKey, None | Some("")) => (None, None, None),
        // portix-ssh expands a leading `~/` itself.
        (AuthMethod::SshKey, Some(path)) => {
            (None, Some(path.to_owned()), secrets.passphrases.get(&p.id).cloned())
        }
    };
    Ok(SshProfile {
        id: p.id.clone(),
        name: p.name.clone(),
        host: p.host.clone(),
        port,
        username: p.username.clone(),
        password,
        private_key_path,
        key_passphrase,
        jump_host: jump,
        forward_agent: p.forward_agent,
        command: None,
    })
}

pub fn build(target: &Profile, all: &[Profile], secrets: &Secrets) -> Result<SshProfile, String> {
    let mut built: Option<Box<SshProfile>> = None;
    for p in chain(target, all)? {
        built = Some(Box::new(hop(p, secrets, built)?));
    }
    built.map(|b| *b).ok_or_else(|| "empty chain".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, jump: Option<&str>) -> Profile {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "host": format!("{id}.example"), "username": "u",
            "port": 22, "jumpProfileId": jump
        }))
        .unwrap()
    }
    fn ids(v: Vec<&Profile>) -> Vec<&str> {
        v.into_iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn password_source_err_and_empty_ask() {
        assert!(matches!(password_source(Err("x".into())), PasswordSource::Ask));
        assert!(matches!(password_source(Ok(None)), PasswordSource::Ask));
        assert!(matches!(password_source(Ok(Some("".into()))), PasswordSource::Ask));
        assert!(matches!(password_source(Ok(Some("x".into()))), PasswordSource::Saved(s) if s == "x"));
    }

    #[test]
    fn chain_self_loop() {
        let a = p("a", Some("a"));
        assert_eq!(chain(&a, std::slice::from_ref(&a)).unwrap_err(), "jump loop");
    }

    #[test]
    fn chain_two_profile_loop() {
        let all = [p("a", Some("b")), p("b", Some("a"))];
        assert_eq!(chain(&all[0], &all).unwrap_err(), "jump loop");
    }

    #[test]
    fn chain_missing() {
        let a = p("a", Some("zz"));
        assert_eq!(chain(&a, std::slice::from_ref(&a)).unwrap_err(), "jump profile not found");
    }

    #[test]
    fn chain_empty_jump_id_is_none() {
        let a = p("a", Some(""));
        assert_eq!(ids(chain(&a, std::slice::from_ref(&a)).unwrap()), ["a"]);
    }

    #[test]
    fn chain_two_levels() {
        let all = [p("a", Some("b")), p("b", Some("c")), p("c", None)];
        assert_eq!(ids(chain(&all[0], &all).unwrap()), ["c", "b", "a"]);
    }

    #[test]
    fn build_nests_jump_hosts() {
        let all = [p("a", Some("b")), p("b", Some("c")), p("c", None)];
        let mut s = Secrets::default();
        for id in ["a", "b", "c"] {
            s.passwords.insert(id.into(), format!("pw-{id}"));
        }
        let t = build(&all[0], &all, &s).unwrap();
        assert_eq!((t.id.as_str(), t.password.as_deref()), ("a", Some("pw-a")));
        let b = t.jump_host.as_deref().unwrap();
        assert_eq!((b.id.as_str(), b.password.as_deref()), ("b", Some("pw-b")));
        let c = b.jump_host.as_deref().unwrap();
        assert_eq!((c.id.as_str(), c.password.as_deref()), ("c", Some("pw-c")));
        assert!(c.jump_host.is_none());
        assert_eq!((c.host.as_str(), c.port, c.username.as_str()), ("c.example", 22, "u"));
    }

    #[test]
    fn build_ssh_key_uses_path_and_passphrase() {
        let k: Profile = serde_json::from_value(serde_json::json!({
            "id": "k", "name": "k", "host": "h", "username": "u",
            "authMethod": "sshKey", "privateKeyPath": "~/.ssh/id"
        }))
        .unwrap();
        let mut s = Secrets::default();
        s.passwords.insert("k".into(), "ignored".into());
        s.passphrases.insert("k".into(), "pp".into());
        let t = build(&k, std::slice::from_ref(&k), &s).unwrap();
        assert_eq!(t.port, 22);
        assert_eq!(t.password, None);
        assert_eq!(t.private_key_path.as_deref(), Some("~/.ssh/id"));
        assert_eq!(t.key_passphrase.as_deref(), Some("pp"));
    }

    #[test]
    fn build_agent_profile_has_no_secrets() {
        let k: Profile = serde_json::from_value(serde_json::json!({
            "id": "k", "name": "k", "host": "h", "username": "u", "authMethod": "sshKey"
        }))
        .unwrap();
        let mut s = Secrets::default();
        s.passwords.insert("k".into(), "pw".into());
        s.passphrases.insert("k".into(), "pp".into());
        let t = build(&k, std::slice::from_ref(&k), &s).unwrap();
        assert!(t.password.is_none() && t.private_key_path.is_none() && t.key_passphrase.is_none());
    }

    #[test]
    fn build_rejects_port_zero_and_70000() {
        for port in [0u32, 70000] {
            let mut v = serde_json::json!({"id":"a","name":"a","host":"h","username":"u"});
            v["port"] = port.into();
            let a: Profile = serde_json::from_value(v).unwrap();
            let err = build(&a, std::slice::from_ref(&a), &Secrets::default()).unwrap_err();
            assert_eq!(err, "invalid port");
        }
    }

    #[test]
    fn build_validates_every_hop() {
        let mut bad = p("b", None);
        bad.host.clear();
        let all = [p("a", Some("b")), bad];
        assert_eq!(build(&all[0], &all, &Secrets::default()).unwrap_err(), "invalid host");
        let mut bad = p("b", None);
        bad.username.clear();
        let all = [p("a", Some("b")), bad];
        assert_eq!(build(&all[0], &all, &Secrets::default()).unwrap_err(), "invalid username");
    }

    #[test]
    fn build_rejects_hostile_host_and_username() {
        for host in ["x\nevil.com ssh-ed25519 AAAA", "a b", "-oProxy", "h\u{7f}"] {
            let mut a = p("a", None);
            a.host = host.into();
            let err = build(&a, std::slice::from_ref(&a), &Secrets::default()).unwrap_err();
            assert_eq!(err, "invalid host", "{host:?}");
        }
        for user in ["u\nx", "a b", "-x"] {
            let mut a = p("a", None);
            a.username = user.into();
            let err = build(&a, std::slice::from_ref(&a), &Secrets::default()).unwrap_err();
            assert_eq!(err, "invalid username", "{user:?}");
        }
        let mut hop_b = p("b", None);
        hop_b.host = "b\nx".into();
        let all = [p("a", Some("b")), hop_b];
        assert_eq!(build(&all[0], &all, &Secrets::default()).unwrap_err(), "invalid host");
    }

    #[test]
    fn no_secret_logging() {
        for src in [include_str!("connect.rs"), include_str!("keychain.rs")] {
            for needle in [concat!("print", "ln!"), concat!("eprint", "ln!"), concat!("db", "g!"), concat!("lo", "g::")] {
                assert!(!src.contains(needle), "{needle}");
            }
        }
    }
}

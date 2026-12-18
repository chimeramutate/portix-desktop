use std::collections::{HashMap, HashSet};
use std::path::Path;

use portix_ssh::domain::errors::PortixError;
use portix_ssh::domain::profile::SshProfile;

use crate::domain::ssh::profiles::{AuthMethod, Profile};
use crate::domain::vault::{Entry, Kind};

/// A usable Keychain secret; a failed, missing or empty read means ask instead.
pub fn saved_secret(read: Result<Option<String>, String>) -> Option<String> {
    read.ok().flatten().filter(|s| !s.is_empty())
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

/// Points every profile with a vault entry at it: a Password entry gives the
/// sign-in (and the username when the profile has none), an SshKey entry the
/// key file. Returns profile id -> entry id for the ones it changed; a missing
/// entry, or one of another kind, leaves the profile's own settings.
pub fn resolve_vault(profiles: &mut [Profile], entries: &[Entry]) -> HashMap<String, String> {
    let mut used = HashMap::new();
    for p in profiles {
        let Some(e) = p.vault_id.as_deref().and_then(|id| entries.iter().find(|e| e.id == id)) else { continue };
        match &e.kind {
            Kind::Password { username } => {
                p.auth_method = AuthMethod::Password;
                if p.username.is_empty() {
                    p.username = username.clone();
                }
            }
            Kind::SshKey { key_path } => {
                p.auth_method = AuthMethod::SshKey;
                p.credential_label = key_path.clone();
            }
            Kind::AccessKey { .. } => continue,
        }
        used.insert(p.id.clone(), e.id.clone());
    }
    used
}

/// The failed-connect card's line for a hop whose credential came from the Vault.
pub fn vault_note(entry_name: &str, password: bool) -> String {
    let what = if password { "This password comes" } else { "This key and its passphrase come" };
    format!("{what} from the Vault entry \u{201c}{entry_name}\u{201d}. Update it there.")
}

/// A vault secret for a resolved hop: its password, or its key's passphrase.
pub fn insert_vault_secret(p: &Profile, secret: String, s: &mut Secrets) {
    let map = if p.auth_method == AuthMethod::Password { &mut s.passwords } else { &mut s.passphrases };
    map.insert(p.id.clone(), secret);
}

pub(crate) fn valid_user(u: &str) -> bool {
    !u.is_empty()
        && u.len() <= 32
        && !u.starts_with('-')
        && u.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// The host reaches known_hosts, so no whitespace or control characters.
pub(crate) fn valid_host(h: &str) -> bool {
    if h.is_empty() || h.len() > 253 || h.starts_with('-') {
        return false;
    }
    let name = h.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
    let v6 = h.contains(':') && h.chars().all(|c| c.is_ascii_hexdigit() || ":.".contains(c));
    name || v6
}

fn hop(p: &Profile, secrets: &Secrets, jump: Option<Box<SshProfile>>) -> Result<SshProfile, String> {
    // The id keys Keychain slots and secret maps.
    if p.id.is_empty() {
        return Err("invalid profile id".into());
    }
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
    let (password, private_key_path, key_passphrase) = match (p.auth_method, p.key_path()) {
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

/// What the UI does after a failed connect.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    HostKey { host: String, port: u16 },
    HostKeyChanged { host: String, port: u16 },
    Prompts { host: String, port: u16 },
    Passphrase { profile_id: String },
    Failed(String),
}

pub fn classify(err: &PortixError, target_id: &str) -> Outcome {
    match err {
        PortixError::HostKeyUnknown { host, port, .. } => Outcome::HostKey { host: host.clone(), port: *port },
        PortixError::HostKeyChanged { host, port, .. } => Outcome::HostKeyChanged { host: host.clone(), port: *port },
        PortixError::KeyboardInteractiveRequired { host, port } => Outcome::Prompts { host: host.clone(), port: *port },
        PortixError::KeyPassphraseRequired(_) | PortixError::KeyPassphraseIncorrect(_) => {
            Outcome::Passphrase { profile_id: target_id.to_owned() }
        }
        PortixError::AuthenticationFailed { .. } => Outcome::Failed("authentication failed".into()),
        other => Outcome::Failed(other.to_string()),
    }
}

/// A failed connect in words: what happened, and what to check.
#[derive(Debug, PartialEq)]
pub struct Explained {
    pub reason: &'static str,
    pub hint: &'static str,
}

/// Reads the error text portix-ssh and the OS give, the same on every path a connect can fail.
pub fn explain(msg: &str) -> Explained {
    let m = msg.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
    let (reason, hint) = if has(&["connection timed out", "timed out connecting"]) {
        ("The server didn't answer in time.", "Check that you're on the right network or VPN, and that the server is up with its SSH port open.")
    } else if has(&["authentication timed out"]) {
        ("The server stopped answering while signing in.", "Try again. If it keeps happening, the server may be busy or a firewall is cutting the connection.")
    } else if has(&["authentication failed", "permission denied"]) {
        ("The server didn't accept the sign-in.", "Check the username, and the password or key the profile uses.")
    } else if has(&["connection refused"]) {
        ("The server refused the connection.", "Nothing answers on its SSH port. Check the port in the profile, and that SSH is running on the server.")
    } else if has(&["lookup address", "nodename nor servname", "name or service not known", "no such host", "temporary failure in name resolution"]) {
        ("The server's name couldn't be found.", "Check the host name in the profile. A name that only resolves inside a network needs that network or its VPN.")
    } else if has(&["network is unreachable", "no route to host", "host is down", "host unreachable"]) {
        ("The server can't be reached from this network.", "Connect to the network or VPN the server is on, then try again.")
    } else if has(&["connection reset", "broken pipe", "connection closed", "disconnected"]) {
        ("The connection was closed before signing in finished.", "The server or a firewall ended it. Try again, and check the server allows SSH from here.")
    } else if has(&["ssh agent"]) {
        ("The SSH agent couldn't be used.", "Make sure the agent is running and holds the key for this server.")
    } else if has(&["invalid profile"]) {
        ("The profile is missing something it needs.", "Open the profile and fill in what is missing.")
    } else if has(&["already connecting", "waiting for input"]) {
        ("Another connect to this server is still going.", "Finish or cancel that one, then try again.")
    } else {
        ("Something went wrong while connecting.", "Try again. The details below say what the connection reported.")
    };
    Explained { reason, hint }
}

/// The chain hop whose key file a passphrase error names. portix-ssh shows
/// the path with a leading `~/` expanded.
pub fn passphrase_owner<'a>(err: &PortixError, chain: &[&'a Profile], home: &Path) -> Option<&'a str> {
    let (PortixError::KeyPassphraseRequired(shown) | PortixError::KeyPassphraseIncorrect(shown)) = err else {
        return None;
    };
    chain.iter().find_map(|p| {
        let path = p.key_path()?;
        let path = match path.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => path.into(),
        };
        (path == Path::new(shown)).then_some(p.id.as_str())
    })
}

/// Connects in flight, one per (host, port) of every hop in the chain.
#[derive(Default)]
pub struct Attempts {
    live: HashSet<(String, u16)>,
    shut_down: bool,
}

impl Attempts {
    /// Takes every hop's (host, port), or none of them.
    pub fn begin(&mut self, keys: &[(String, u16)]) -> Result<(), String> {
        if keys.iter().any(|k| self.live.contains(k)) {
            return Err("already connecting".into());
        }
        self.live.extend(keys.iter().cloned());
        Ok(())
    }

    /// Some hop of `keys` is in a connect still going.
    pub fn busy(&self, keys: &[(String, u16)]) -> bool {
        keys.iter().any(|k| self.live.contains(k))
    }

    /// True when the app is quitting: disconnect the new session at once.
    pub fn finish(&mut self, keys: &[(String, u16)]) -> bool {
        for k in keys {
            self.live.remove(k);
        }
        self.shut_down
    }

    pub fn shutdown(&mut self) {
        self.shut_down = true;
    }
}

/// After AuthenticationFailed at `failed` (host, port): the hop whose Keychain
/// password to drop and ask for again. `hops` is (id, host, port), outermost
/// first. The matching hop if its password came from Keychain; None if it was
/// typed, so a typed mistake does not loop. With no match, the old guess: the
/// target, else the innermost Keychain hop.
pub fn reprompt_after_auth_failure(
    keychain_sourced: &HashSet<String>,
    hops: &[(&str, &str, u16)],
    failed: (&str, u16),
    target: &str,
) -> Option<String> {
    let matching: Vec<_> = hops.iter().filter(|(_, h, p)| (*h, *p) == failed).collect();
    if !matching.is_empty() {
        return matching.into_iter().rev().find(|(id, ..)| keychain_sourced.contains(*id)).map(|(id, ..)| (*id).to_owned());
    }
    if keychain_sourced.contains(target) {
        return Some(target.to_owned());
    }
    hops.iter().rev().find(|(id, ..)| keychain_sourced.contains(*id)).map(|(id, ..)| (*id).to_owned())
}

/// (profile id, secret) pairs for Keychain: only after a successful connect,
/// so a wrong password is never saved.
pub fn secrets_to_save(connected: bool, pending: &Secrets, save: bool) -> Vec<(String, String)> {
    if !(connected && save) {
        return Vec::new();
    }
    pending.passwords.iter().chain(&pending.passphrases).map(|(id, s)| (id.clone(), s.clone())).collect()
}

/// Runs `f` on every item, even after one fails; true if all succeeded.
/// For Keychain writes, so one failed save does not skip the rest.
pub fn try_every<T>(items: &[T], f: impl FnMut(&T) -> bool) -> bool {
    items.iter().map(f).fold(true, |all, ok| all & ok)
}

/// Keychain entries to delete after a successful connect: hops whose
/// Keychain password was rejected this attempt and was not saved again.
pub fn stale_keychain_ids(rejected: &HashSet<String>, pending: &Secrets) -> Vec<String> {
    rejected
        .iter()
        .filter(|id| !pending.passwords.contains_key(*id) && !pending.passphrases.contains_key(*id))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, jump: Option<&str>) -> Profile {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "host": format!("{id}.example"), "username": "u",
            "port": 22, "jumpProfileId": jump, "authMethod": "password"
        }))
        .unwrap()
    }
    fn ids(v: Vec<&Profile>) -> Vec<&str> {
        v.into_iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn saved_secret_err_and_empty_ask() {
        assert_eq!(saved_secret(Err("x".into())), None);
        assert_eq!(saved_secret(Ok(None)), None);
        assert_eq!(saved_secret(Ok(Some("".into()))), None);
        assert_eq!(saved_secret(Ok(Some("x".into()))).as_deref(), Some("x"));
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
            "authMethod": "sshKey", "credentialLabel": "~/.ssh/id"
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


    fn entries() -> Vec<Entry> {
        serde_json::from_value(serde_json::json!([
            {"id": "v-pw", "name": "pw", "kind": "password", "username": "root"},
            {"id": "v-key", "name": "key", "kind": "sshKey", "keyPath": "~/.ssh/vault"},
        ]))
        .unwrap()
    }

    #[test]
    fn build_uses_vault_password_and_username() {
        let mut a = p("a", None);
        a.auth_method = AuthMethod::SshKey;
        a.username.clear();
        a.vault_id = Some("v-pw".into());
        let mut all = [a];
        let used = resolve_vault(&mut all, &entries());
        assert_eq!(used.get("a").map(String::as_str), Some("v-pw"));
        let mut s = Secrets::default();
        insert_vault_secret(&all[0], "vault-pw".into(), &mut s);
        let t = build(&all[0], &all, &s).unwrap();
        assert_eq!((t.username.as_str(), t.password.as_deref()), ("root", Some("vault-pw")));
        assert!(t.private_key_path.is_none());
    }

    #[test]
    fn vault_username_does_not_override_the_profiles() {
        let mut all = [p("a", None)];
        all[0].vault_id = Some("v-pw".into());
        resolve_vault(&mut all, &entries());
        assert_eq!(all[0].username, "u");
    }

    #[test]
    fn build_uses_vault_key_and_passphrase_on_a_jump_hop() {
        let mut j = p("j", None);
        j.vault_id = Some("v-key".into());
        let mut all = [p("t", Some("j")), j];
        resolve_vault(&mut all, &entries());
        let mut s = Secrets::default();
        s.passwords.insert("t".into(), "pw-t".into());
        insert_vault_secret(&all[1], "pp".into(), &mut s);
        let t = build(&all[0], &all, &s).unwrap();
        let j = t.jump_host.as_deref().unwrap();
        assert_eq!(j.private_key_path.as_deref(), Some("~/.ssh/vault"));
        assert_eq!((j.password.as_deref(), j.key_passphrase.as_deref()), (None, Some("pp")));
        assert_eq!(t.password.as_deref(), Some("pw-t"));
    }

    #[test]
    fn vault_note_names_the_entry() {
        assert_eq!(vault_note("Ops", true), "This password comes from the Vault entry \u{201c}Ops\u{201d}. Update it there.");
        assert!(vault_note("Ops", false).starts_with("This key and its passphrase come"));
    }

    #[test]
    fn missing_vault_entry_keeps_the_profiles_settings() {
        let mut all = [p("a", None)];
        all[0].vault_id = Some("gone".into());
        let before = format!("{:?}", all[0]);
        assert!(resolve_vault(&mut all, &entries()).is_empty());
        assert_eq!(format!("{:?}", all[0]), before);
        let mut s = Secrets::default();
        s.passwords.insert("a".into(), "own".into());
        assert_eq!(build(&all[0], &all, &s).unwrap().password.as_deref(), Some("own"));
    }

    #[test]
    fn explain_names_the_common_failures() {
        assert_eq!(explain("connection timed out").reason, "The server didn't answer in time.");
        assert_eq!(explain("Connection refused (os error 61)").reason, "The server refused the connection.");
        assert_eq!(explain("failed to lookup address information: nodename nor servname provided").reason, "The server's name couldn't be found.");
        assert_eq!(explain("No route to host (os error 65)").reason, "The server can't be reached from this network.");
        assert_eq!(explain("authentication failed").reason, "The server didn't accept the sign-in.");
        assert_eq!(explain("authentication timed out").reason, "The server stopped answering while signing in.");
        assert_eq!(explain("something odd").reason, "Something went wrong while connecting.");
    }

    #[test]
    fn classify_maps_each_variant() {
        let h = || "j.example".to_string();
        assert_eq!(
            classify(&PortixError::HostKeyUnknown { host: h(), port: 2222, fingerprint: "f".into() }, "t"),
            Outcome::HostKey { host: h(), port: 2222 }
        );
        assert_eq!(
            classify(&PortixError::HostKeyChanged { host: h(), port: 22, line: 3, fingerprint: "f".into() }, "t"),
            Outcome::HostKeyChanged { host: h(), port: 22 }
        );
        assert_eq!(
            classify(&PortixError::KeyboardInteractiveRequired { host: h(), port: 22 }, "t"),
            Outcome::Prompts { host: h(), port: 22 }
        );
        assert_eq!(
            classify(&PortixError::KeyPassphraseRequired("/k".into()), "t"),
            Outcome::Passphrase { profile_id: "t".into() }
        );
        assert_eq!(
            classify(&PortixError::KeyPassphraseIncorrect("/k".into()), "t"),
            Outcome::Passphrase { profile_id: "t".into() }
        );
        assert_eq!(
            classify(&PortixError::AuthenticationFailed { host: h(), port: 2222 }, "t"),
            Outcome::Failed("authentication failed".into())
        );
        assert_eq!(classify(&PortixError::ConnectionTimeout, "t"), Outcome::Failed("connection timed out".into()));
    }

    #[test]
    fn passphrase_owner_finds_jump_hop() {
        let mut j = p("j", None);
        j.auth_method = AuthMethod::SshKey;
        j.credential_label = "~/.ssh/jump".into();
        let mut t = p("t", Some("j"));
        t.auth_method = AuthMethod::SshKey;
        t.credential_label = "/keys/t".into();
        let chain = [&j, &t];
        let home = Path::new("/home/u");
        let err = |path: &str| PortixError::KeyPassphraseRequired(path.into());
        assert_eq!(passphrase_owner(&err("/home/u/.ssh/jump"), &chain, home), Some("j"));
        assert_eq!(passphrase_owner(&PortixError::KeyPassphraseIncorrect("/keys/t".into()), &chain, home), Some("t"));
        assert_eq!(passphrase_owner(&err("/other"), &chain, home), None);
        assert_eq!(passphrase_owner(&PortixError::AuthenticationFailed { host: "j".into(), port: 22 }, &chain, home), None);
    }

    fn keys(v: &[(&str, u16)]) -> Vec<(String, u16)> {
        v.iter().map(|(h, p)| (h.to_string(), *p)).collect()
    }

    #[test]
    fn attempts_refuse_second_connect_same_host() {
        let mut a = Attempts::default();
        let h = keys(&[("h", 22)]);
        assert_eq!(a.begin(&h), Ok(()));
        assert_eq!(a.begin(&h), Err("already connecting".into()));
        assert!(!a.finish(&h));
        assert_eq!(a.begin(&h), Ok(()));
    }

    #[test]
    fn attempts_allow_different_port() {
        let mut a = Attempts::default();
        assert_eq!(a.begin(&keys(&[("h", 22)])), Ok(()));
        assert_eq!(a.begin(&keys(&[("h", 2222)])), Ok(()));
    }

    #[test]
    fn attempts_refuse_shared_jump_host_all_or_nothing() {
        let mut a = Attempts::default();
        let first = keys(&[("j", 22), ("t1", 22)]);
        let second = keys(&[("j", 22), ("t2", 22)]);
        assert_eq!(a.begin(&first), Ok(()));
        assert_eq!(a.begin(&second), Err("already connecting".into()));
        // The refused attempt took nothing: t2 alone is still free.
        assert_eq!(a.begin(&keys(&[("t2", 22)])), Ok(()));
        a.finish(&keys(&[("t2", 22)]));
        assert!(!a.finish(&first));
        assert_eq!(a.begin(&second), Ok(()));
        a.finish(&second);
        assert_eq!(a.begin(&first), Ok(()));
    }

    #[test]
    fn attempts_chain_through_own_host_twice_is_fine() {
        let mut a = Attempts::default();
        assert_eq!(a.begin(&keys(&[("h", 22), ("h", 22)])), Ok(()));
    }

    #[test]
    fn finish_after_shutdown_drops() {
        let mut a = Attempts::default();
        let h = keys(&[("h", 22)]);
        a.begin(&h).unwrap();
        a.shutdown();
        assert!(a.finish(&h));
    }

    fn set(v: &[&str]) -> HashSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
    const HOPS: [(&str, &str, u16); 3] = [("j1", "j1.example", 22), ("j2", "j2.example", 2222), ("t", "t.example", 22)];

    #[test]
    fn reprompt_the_failing_jump_hop_not_the_target() {
        let got = reprompt_after_auth_failure(&set(&["j2", "t"]), &HOPS, ("j2.example", 2222), "t");
        assert_eq!(got, Some("j2".into()));
        let got = reprompt_after_auth_failure(&set(&["j1", "t"]), &HOPS, ("t.example", 22), "t");
        assert_eq!(got, Some("t".into()));
    }

    #[test]
    fn reprompt_none_when_failing_hop_was_typed() {
        // The failing hop's password was typed: the banner stays, no loop,
        // even though other hops came from Keychain.
        assert_eq!(reprompt_after_auth_failure(&set(&["j1", "t"]), &HOPS, ("j2.example", 2222), "t"), None);
        // Same host, other port: not that hop.
        assert_eq!(reprompt_after_auth_failure(&set(&["j1"]), &HOPS, ("j2.example", 22), "t"), Some("j1".into()));
    }

    #[test]
    fn reprompt_falls_back_when_no_hop_matches() {
        let none = ("elsewhere", 22);
        assert_eq!(reprompt_after_auth_failure(&set(&["j1", "t"]), &HOPS, none, "t"), Some("t".into()));
        assert_eq!(reprompt_after_auth_failure(&set(&["j1", "j2"]), &HOPS, none, "t"), Some("j2".into()));
        assert_eq!(reprompt_after_auth_failure(&set(&["j1"]), &HOPS, none, "t"), Some("j1".into()));
        assert_eq!(reprompt_after_auth_failure(&set(&[]), &HOPS, none, "t"), None);
        // A stale id not in this chain is ignored.
        assert_eq!(reprompt_after_auth_failure(&set(&["x"]), &HOPS, none, "t"), None);
    }

    #[test]
    fn build_rejects_empty_profile_id() {
        let a = p("", None);
        assert_eq!(build(&a, std::slice::from_ref(&a), &Secrets::default()).unwrap_err(), "invalid profile id");
    }

    #[test]
    fn secrets_saved_only_on_success() {
        let mut s = Secrets::default();
        s.passwords.insert("a".into(), "pw".into());
        s.passphrases.insert("k".into(), "pp".into());
        assert!(secrets_to_save(false, &s, true).is_empty());
        assert!(secrets_to_save(true, &s, false).is_empty());
        let mut got = secrets_to_save(true, &s, true);
        got.sort();
        assert_eq!(got, [("a".to_string(), "pw".to_string()), ("k".to_string(), "pp".to_string())]);
    }

    #[test]
    fn every_write_is_tried_after_a_failure() {
        let mut tried = Vec::new();
        let ok = try_every(&["a", "b", "c"], |id| {
            tried.push(*id);
            *id != "a"
        });
        assert!(!ok);
        assert_eq!(tried, ["a", "b", "c"]);
        assert!(try_every(&["a", "b"], |_| true));
        assert!(try_every::<&str>(&[], |_| false));
    }

    #[test]
    fn stale_ids_are_rejected_and_not_saved_again() {
        let mut pending = Secrets::default();
        pending.passwords.insert("j".into(), "new".into());
        // One Keychain slot per id, so a passphrase saved again counts too.
        pending.passphrases.insert("k".into(), "pp".into());
        let mut got = stale_keychain_ids(&set(&["j", "k", "t"]), &pending);
        got.sort();
        assert_eq!(got, ["t"]);
        assert!(stale_keychain_ids(&set(&[]), &pending).is_empty());
    }

    #[test]
    fn no_secret_logging() {
        for src in [include_str!("connect.rs"), include_str!("../../infra/ssh/keychain.rs"), include_str!("../../features/ssh/session.rs"), include_str!("../../infra/ssh/store.rs"), include_str!("profile_form.rs")] {
            for needle in [concat!("print", "ln!"), concat!("eprint", "ln!"), concat!("db", "g!"), concat!("lo", "g::")] {
                // At a word start only, so a path like `Dialog::X` is no hit.
                let hit = src
                    .match_indices(needle)
                    .any(|(i, _)| !src[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
                assert!(!hit, "{needle}");
            }
        }
    }
}

//! Saved passwords: the Keychain on macOS, the Secret Service (GNOME Keyring,
//! KWallet) through `secret-tool` on Linux, the Credential Manager on Windows.

pub const SERVICE: &str = "Portix SSH Profile Password";

pub fn valid_account(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(char::is_control)
}

fn check(id: &str) -> Result<(), String> {
    if valid_account(id) { Ok(()) } else { Err("invalid keychain account".into()) }
}

/// Errors never carry the secret; a missing item is `Ok(None)`.
pub fn read_password(id: &str) -> Result<Option<String>, String> {
    read(SERVICE, id)
}

pub fn save_password(id: &str, secret: &str) -> Result<(), String> {
    save(SERVICE, id, secret)
}

/// A missing item is `Ok`: there is nothing left to remove.
pub fn delete_password(id: &str) -> Result<(), String> {
    delete(SERVICE, id)
}

/// In demo mode a profile's secret goes by its id, anything else by service and id.
fn demo_id(service: &str, id: &str) -> String {
    if service == SERVICE { id.to_owned() } else { format!("{service}:{id}") }
}

/// The secret under `service` and `id`, as [`read_password`] reads a profile's.
pub fn read(service: &str, id: &str) -> Result<Option<String>, String> {
    check(id)?;
    if crate::infra::ssh::backend::on() {
        return Ok(crate::infra::ssh::backend::secret(&demo_id(service, id)));
    }
    platform::read(service, id)
}

pub fn save(service: &str, id: &str, secret: &str) -> Result<(), String> {
    check(id)?;
    if crate::infra::ssh::backend::on() {
        return Ok(crate::infra::ssh::backend::save_secret(&demo_id(service, id), secret));
    }
    platform::save(service, id, secret)
}

pub fn delete(service: &str, id: &str) -> Result<(), String> {
    check(id)?;
    if crate::infra::ssh::backend::on() {
        return Ok(crate::infra::ssh::backend::forget_secret(&demo_id(service, id)));
    }
    platform::delete(service, id)
}

#[cfg(target_os = "macos")]
mod platform {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    /// errSecItemNotFound
    const NOT_FOUND: i32 = -25300;

    pub fn read(service: &str, id: &str) -> Result<Option<String>, String> {
        match get_generic_password(service, id) {
            Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| "saved password is not UTF-8".into()),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(format!("keychain read failed ({})", e.code())),
        }
    }

    pub fn save(service: &str, id: &str, secret: &str) -> Result<(), String> {
        set_generic_password(service, id, secret.as_bytes()).map_err(|e| format!("keychain write failed ({})", e.code()))
    }

    pub fn delete(service: &str, id: &str) -> Result<(), String> {
        match delete_generic_password(service, id) {
            Err(e) if e.code() != NOT_FOUND => Err(format!("keychain delete failed ({})", e.code())),
            _ => Ok(()),
        }
    }
}

/// `secret-tool` from libsecret: the secret goes through stdin and stdout,
/// never argv or the environment.
#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::io::Write;
    use std::process::{Command, Output, Stdio};

    fn secret_tool(args: &[&str], service: &str, id: &str, input: Option<&str>) -> Result<Output, String> {
        let mut child = Command::new("secret-tool")
            .args(args)
            .args(["service", service, "account", id])
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => "secret-tool is missing: install libsecret-tools to save passwords".to_string(),
                _ => format!("secret-tool did not start ({})", e.kind()),
            })?;
        if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(text.as_bytes()).map_err(|e| format!("keychain write failed ({})", e.kind()))?;
        }
        child.wait_with_output().map_err(|e| format!("secret-tool failed ({})", e.kind()))
    }

    pub fn read(service: &str, id: &str) -> Result<Option<String>, String> {
        let out = secret_tool(&["lookup"], service, id, None)?;
        // lookup exits 1 with no output when there is no such item.
        if out.stdout.is_empty() {
            return if out.status.success() || out.status.code() == Some(1) { Ok(None) } else { Err("keychain read failed".into()) };
        }
        String::from_utf8(out.stdout).map(Some).map_err(|_| "saved password is not UTF-8".into())
    }

    pub fn save(service: &str, id: &str, secret: &str) -> Result<(), String> {
        let label = format!("Portix: {id}");
        let out = secret_tool(&["store", "--label", &label], service, id, Some(secret))?;
        if out.status.success() { Ok(()) } else { Err("keychain write failed".into()) }
    }

    pub fn delete(service: &str, id: &str) -> Result<(), String> {
        // clear succeeds, or exits 1 when nothing matched: both leave nothing behind.
        let out = secret_tool(&["clear"], service, id, None)?;
        if out.status.success() || out.status.code() == Some(1) { Ok(()) } else { Err("keychain delete failed".into()) }
    }
}

/// Generic credentials named `<service>:<id>`, for this user only.
#[cfg(windows)]
mod platform {
    use std::io;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };

    /// ERROR_NOT_FOUND
    const NOT_FOUND: i32 = 1168;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn target(service: &str, id: &str) -> Vec<u16> {
        wide(&format!("{service}:{id}"))
    }

    fn code() -> i32 {
        io::Error::last_os_error().raw_os_error().unwrap_or(-1)
    }

    pub fn read(service: &str, id: &str) -> Result<Option<String>, String> {
        let t = target(service, id);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: on success `cred` points at one credential, read and then freed.
        unsafe {
            if CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) == 0 {
                let c = code();
                return if c == NOT_FOUND { Ok(None) } else { Err(format!("keychain read failed ({c})")) };
            }
            let blob = std::slice::from_raw_parts((*cred).CredentialBlob, (*cred).CredentialBlobSize as usize).to_vec();
            CredFree(cred.cast());
            String::from_utf8(blob).map(Some).map_err(|_| "saved password is not UTF-8".into())
        }
    }

    pub fn save(service: &str, id: &str, secret: &str) -> Result<(), String> {
        let mut t = target(service, id);
        let mut user = wide(id);
        let mut blob = secret.as_bytes().to_vec();
        // SAFETY: every pointer in `cred` outlives the call, which copies them.
        unsafe {
            let mut cred: CREDENTIALW = std::mem::zeroed();
            cred.Type = CRED_TYPE_GENERIC;
            cred.TargetName = t.as_mut_ptr();
            cred.UserName = user.as_mut_ptr();
            cred.CredentialBlobSize = blob.len() as u32;
            cred.CredentialBlob = blob.as_mut_ptr();
            cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
            let ok = CredWriteW(&cred, 0) != 0;
            blob.fill(0);
            if ok { Ok(()) } else { Err(format!("keychain write failed ({})", code())) }
        }
    }

    pub fn delete(service: &str, id: &str) -> Result<(), String> {
        let t = target(service, id);
        // SAFETY: a NUL-terminated name that outlives the call.
        if unsafe { CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0 || code() == NOT_FOUND {
            Ok(())
        } else {
            Err(format!("keychain delete failed ({})", code()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_account_rejects_empty_and_control() {
        for bad in ["", "a\nb", "a\u{7f}"] {
            assert!(!valid_account(bad), "{bad:?}");
        }
        assert!(valid_account("3f2b8c1e-9d4a-4b6e-8f10-1a2b3c4d5e6f"));
    }

    #[test]
    fn delete_refuses_invalid_account() {
        assert_eq!(delete_password(""), Err("invalid keychain account".into()));
        assert_eq!(delete_password("a\nb"), Err("invalid keychain account".into()));
    }

    /// Touches the real Keychain; run by hand with `--ignored`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn roundtrip() {
        use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};
        let id = format!("portix-test-{}", std::process::id());
        assert_eq!(get_generic_password("Portix SSH Test", &id).ok(), None);
        set_generic_password("Portix SSH Test", &id, b"s3cret").unwrap();
        let got = get_generic_password("Portix SSH Test", &id).unwrap();
        assert_eq!(got, b"s3cret");
        delete_generic_password("Portix SSH Test", &id).unwrap();
    }

    #[test]
    fn no_secret_logging() {
        let src = include_str!("keychain.rs");
        for needle in [concat!("print", "ln!"), concat!("eprint", "ln!"), concat!("db", "g!"), concat!("lo", "g::")] {
            assert!(!src.contains(needle), "{needle}");
        }
    }
}

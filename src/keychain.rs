#![allow(dead_code)] // consumed by Task 7; drop this then

use security_framework::passwords::{get_generic_password, set_generic_password};

pub const SERVICE: &str = "Portix SSH Profile Password";

/// errSecItemNotFound
const NOT_FOUND: i32 = -25300;

pub fn valid_account(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(char::is_control)
}

fn check(id: &str) -> Result<(), String> {
    if valid_account(id) { Ok(()) } else { Err("invalid keychain account".into()) }
}

/// Errors never carry the secret; a missing item is `Ok(None)`.
pub fn read_password(id: &str) -> Result<Option<String>, String> {
    check(id)?;
    match get_generic_password(SERVICE, id) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| "saved password is not UTF-8".into()),
        Err(e) if e.code() == NOT_FOUND => Ok(None),
        Err(e) => Err(format!("keychain read failed ({})", e.code())),
    }
}

pub fn save_password(id: &str, secret: &str) -> Result<(), String> {
    check(id)?;
    set_generic_password(SERVICE, id, secret.as_bytes())
        .map_err(|e| format!("keychain write failed ({})", e.code()))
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

    /// Touches the real Keychain; run by hand with `--ignored`.
    #[test]
    #[ignore]
    fn roundtrip() {
        let id = format!("portix-test-{}", std::process::id());
        assert_eq!(get_generic_password("Portix SSH Test", &id).ok(), None);
        set_generic_password("Portix SSH Test", &id, b"s3cret").unwrap();
        let got = get_generic_password("Portix SSH Test", &id).unwrap();
        assert_eq!(got, b"s3cret");
        security_framework::passwords::delete_generic_password("Portix SSH Test", &id).unwrap();
    }

    #[test]
    fn no_secret_logging() {
        let src = include_str!("keychain.rs");
        for needle in [concat!("print", "ln!"), concat!("eprint", "ln!"), concat!("db", "g!"), concat!("lo", "g::")] {
            assert!(!src.contains(needle), "{needle}");
        }
    }
}

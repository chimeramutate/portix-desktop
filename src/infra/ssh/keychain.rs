use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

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
    if crate::infra::ssh::backend::on() {
        return Ok(crate::infra::ssh::backend::secret(id));
    }
    match get_generic_password(SERVICE, id) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| "saved password is not UTF-8".into()),
        Err(e) if e.code() == NOT_FOUND => Ok(None),
        Err(e) => Err(format!("keychain read failed ({})", e.code())),
    }
}

pub fn save_password(id: &str, secret: &str) -> Result<(), String> {
    check(id)?;
    if crate::infra::ssh::backend::on() {
        return Ok(crate::infra::ssh::backend::save_secret(id, secret));
    }
    set_generic_password(SERVICE, id, secret.as_bytes())
        .map_err(|e| format!("keychain write failed ({})", e.code()))
}

/// A missing item is `Ok`: there is nothing left to remove.
pub fn delete_password(id: &str) -> Result<(), String> {
    check(id)?;
    if crate::infra::ssh::backend::on() {
        return Ok(crate::infra::ssh::backend::forget_secret(id));
    }
    match delete_generic_password(SERVICE, id) {
        Err(e) if e.code() != NOT_FOUND => Err(format!("keychain delete failed ({})", e.code())),
        _ => Ok(()),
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
    #[test]
    #[ignore]
    fn roundtrip() {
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

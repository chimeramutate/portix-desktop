//! The outside world: the SSH/SFTP backend (real or demo), the local disk,
//! profiles.json, the Keychain, local apps and the async runtime.
//! Depends on `domain`, never on the UI.

pub mod runtime;
pub mod sftp;
pub mod ssh;

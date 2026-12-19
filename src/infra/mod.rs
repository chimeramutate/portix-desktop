//! The outside world: the SSH/SFTP backend (real or demo), the local disk,
//! profiles.json and settings.json, the Keychain, local apps and the async runtime.
//! Depends on `domain`, never on the UI.

pub mod app_update;
pub mod extension_host;
pub mod extension_store;
pub mod extensions;
pub mod runtime;
pub mod settings;
pub mod sftp;
pub mod ssh;
pub mod storage;
pub mod tunnels;

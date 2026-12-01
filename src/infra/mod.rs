//! The outside world: the SSH/SFTP backend (real or demo), the local disk,
//! profiles.json, the Keychain, local apps and the async runtime.
//! Depends on `domain`, never on the UI.

pub mod apps;
pub mod backend;
pub mod keychain;
pub mod local_fs;
pub mod runtime;
pub mod store;
pub mod transfer_run;

//! Extensions, in the style of Zed: a folder with an `extension.toml`, files
//! for what needs no code (terminal themes) and `extension.wasm` for what
//! runs. Extensions are separate from SSH: they never get profiles,
//! terminals or secrets; what they may do is what their manifest asks and
//! the user allowed.

pub mod manifest;
pub mod theme;

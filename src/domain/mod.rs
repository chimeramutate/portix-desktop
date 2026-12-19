//! The rules of the app: profiles, connections, files, transfers and diffs,
//! as plain data and functions. Nothing here touches the disk, the network,
//! the Keychain or the UI; `tests::domain_stays_pure` holds that line.

pub mod sftp;
pub mod ssh;
pub mod storage;
pub mod tunnels;

#[cfg(test)]
mod tests {
    /// Domain code may use other domain modules, std and plain libraries,
    /// never the app's disk, network, UI or window code.
    #[test]
    fn domain_stays_pure() {
        let sources = [
            ("ssh/connect", include_str!("ssh/connect.rs")),
            ("sftp/editors", include_str!("sftp/editors.rs")),
            ("sftp/files", include_str!("sftp/files.rs")),
            ("ssh/profile_file", include_str!("ssh/profile_file.rs")),
            ("ssh/import_formats", include_str!("ssh/import_formats.rs")),
            ("ssh/profile_form", include_str!("ssh/profile_form.rs")),
            ("ssh/profiles", include_str!("ssh/profiles.rs")),
            ("ssh/split", include_str!("ssh/split.rs")),
            ("storage", include_str!("storage.rs")),
            ("tunnels", include_str!("tunnels.rs")),
            ("sftp/text_diff", include_str!("sftp/text_diff.rs")),
            ("sftp/transfers", include_str!("sftp/transfers.rs")),
        ];
        let forbidden = ["crate::infra", "crate::ui", "crate::features", "crate::workspace", "crate::app", "gpui", "tokio", "std::fs", "std::process"];
        for (name, src) in sources {
            for f in forbidden {
                assert!(!src.contains(f), "domain/{name}.rs uses {f}");
            }
        }
    }
}

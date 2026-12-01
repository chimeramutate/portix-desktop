//! The rules of the app: profiles, connections, files, transfers and diffs,
//! as plain data and functions. Nothing here touches the disk, the network,
//! the Keychain or the UI; `tests::domain_stays_pure` holds that line.

pub mod connect;
pub mod editors;
pub mod files;
pub mod profile_form;
pub mod profiles;
pub mod text_diff;
pub mod transfers;

#[cfg(test)]
mod tests {
    /// Domain code may use other domain modules, std and plain libraries,
    /// never the app's disk, network, UI or window code.
    #[test]
    fn domain_stays_pure() {
        let sources = [
            ("connect", include_str!("connect.rs")),
            ("editors", include_str!("editors.rs")),
            ("files", include_str!("files.rs")),
            ("profile_form", include_str!("profile_form.rs")),
            ("profiles", include_str!("profiles.rs")),
            ("text_diff", include_str!("text_diff.rs")),
            ("transfers", include_str!("transfers.rs")),
        ];
        let forbidden = ["crate::infra", "crate::ui", "crate::features", "crate::workspace", "crate::app", "gpui", "tokio", "std::fs", "std::process"];
        for (name, src) in sources {
            for f in forbidden {
                assert!(!src.contains(f), "domain/{name}.rs uses {f}");
            }
        }
    }
}

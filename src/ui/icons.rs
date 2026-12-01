//! The Flutter app's SVG icons: OS logos for profiles, and the
//! material-icon-theme file and folder icons for the Files view.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use portix_ui::gpui::{Image, ImageFormat};

// `FILE_ICONS: &[(name, svg bytes)]`, sorted by name; written by build.rs from assets/files.
include!(concat!(env!("OUT_DIR"), "/file_icons.rs"));

/// The OS logos, by the file name `osIconAsset` ends with.
const OS_ICONS: [(&str, &[u8]); 9] = [
    ("apple.svg", include_bytes!("../../assets/os/apple.svg")),
    ("arch-linux.svg", include_bytes!("../../assets/os/arch-linux.svg")),
    ("centos-linux.svg", include_bytes!("../../assets/os/centos-linux.svg")),
    ("debian-linux.svg", include_bytes!("../../assets/os/debian-linux.svg")),
    ("fedora-linux.svg", include_bytes!("../../assets/os/fedora-linux.svg")),
    ("linux.svg", include_bytes!("../../assets/os/linux.svg")),
    ("redhat-linux.svg", include_bytes!("../../assets/os/redhat-linux.svg")),
    ("ubuntu-linux.svg", include_bytes!("../../assets/os/ubuntu-linux.svg")),
    ("windows.svg", include_bytes!("../../assets/os/windows.svg")),
];

fn svg(bytes: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()))
}

/// Flutter's `osIconAssetFor`: the logo for an OS name from a system snapshot.
pub fn os_icon_asset_for(os: &str) -> &'static str {
    let os = os.to_lowercase();
    let has = |s: &str| os.contains(s);
    if has("ubuntu") {
        "assets/icons/os/ubuntu-linux.svg"
    } else if has("debian") {
        "assets/icons/os/debian-linux.svg"
    } else if has("fedora") {
        "assets/icons/os/fedora-linux.svg"
    } else if has("centos") {
        "assets/icons/os/centos-linux.svg"
    } else if has("red hat") || has("redhat") {
        "assets/icons/os/redhat-linux.svg"
    } else if has("arch") {
        "assets/icons/os/arch-linux.svg"
    } else if has("windows") {
        "assets/icons/os/windows.svg"
    } else if has("darwin") || has("mac") || has("apple") {
        "assets/icons/os/apple.svg"
    } else {
        "assets/icons/os/linux.svg"
    }
}

/// The logo for `asset`; None when it is empty or not one of Flutter's.
pub fn os_logo(asset: &str) -> Option<Arc<Image>> {
    static LOGOS: OnceLock<Vec<(&str, Arc<Image>)>> = OnceLock::new();
    let logos = LOGOS.get_or_init(|| OS_ICONS.iter().map(|(name, bytes)| (*name, svg(bytes))).collect());
    let file = asset.trim().rsplit('/').next()?;
    logos.iter().find(|(name, _)| *name == file).map(|(_, logo)| logo.clone())
}

/// Material's outlined palette, as the Flutter terminal toolbar shows it,
/// drawn in `color`; one image per color.
pub fn palette_icon(color: u32) -> Arc<Image> {
    static CACHE: OnceLock<Mutex<HashMap<u32, Arc<Image>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry(color)
        .or_insert_with(|| {
            svg(format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#{color:06x}"><path d="M12 22C6.49 22 2 17.51 2 12S6.49 2 12 2s10 4.04 10 9c0 3.31-2.69 6-6 6h-1.77c-.28 0-.5.22-.5.5 0 .12.05.23.13.33.41.47.64 1.06.64 1.67 0 1.38-1.12 2.5-2.5 2.5zm0-18c-4.41 0-8 3.59-8 8s3.59 8 8 8c.28 0 .5-.22.5-.5 0-.16-.08-.28-.14-.35-.41-.46-.63-1.05-.63-1.65 0-1.38 1.12-2.5 2.5-2.5H16c2.21 0 4-1.79 4-4 0-3.86-3.59-7-8-7z"/><circle cx="6.5" cy="11.5" r="1.5"/><circle cx="9.5" cy="7.5" r="1.5"/><circle cx="14.5" cy="7.5" r="1.5"/><circle cx="17.5" cy="11.5" r="1.5"/></svg>"##
            ).as_bytes())
        })
        .clone()
}

#[derive(Default)]
struct Maps {
    name: HashMap<&'static str, &'static str>,
    ext: HashMap<&'static str, &'static str>,
    lang: HashMap<&'static str, &'static str>,
    folder: HashMap<&'static str, &'static str>,
}

fn maps() -> &'static Maps {
    static MAPS: OnceLock<Maps> = OnceLock::new();
    MAPS.get_or_init(|| {
        let mut m = Maps::default();
        for line in include_str!("../../assets/files/icons.tsv").lines().filter(|l| !l.starts_with('#')) {
            let mut cols = line.split('\t');
            let (Some(kind), Some(key), Some(icon)) = (cols.next(), cols.next(), cols.next()) else { continue };
            let map = match kind {
                "name" => &mut m.name,
                "ext" => &mut m.ext,
                "lang" => &mut m.lang,
                _ => &mut m.folder,
            };
            map.insert(key, icon);
        }
        m
    })
}

/// Flutter's `iconAssetFor`: an exact name first, then the longest extension
/// (`d.ts` before `ts`), then a language id, then the default icon.
fn icon_name(name: &str, folder: bool) -> &'static str {
    let m = maps();
    let lower = name.to_lowercase();
    if folder {
        return m.folder.get(lower.as_str()).copied().unwrap_or("folder");
    }
    if let Some(icon) = m.name.get(lower.as_str()) {
        return icon;
    }
    // From the first dot, so `.env` matches the `env` extension as in VS Code.
    for (dot, _) in lower.match_indices('.') {
        let ext = &lower[dot + 1..];
        if let Some(icon) = m.ext.get(ext).or_else(|| m.lang.get(ext)) {
            return icon;
        }
    }
    "file"
}

/// The icon for a file or folder row, built once per icon.
pub fn file_icon(name: &str, folder: bool) -> Arc<Image> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Arc<Image>>>> = OnceLock::new();
    let icon = icon_name(name, folder);
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    cache
        .entry(icon)
        .or_insert_with(|| {
            let ix = FILE_ICONS.binary_search_by_key(&icon, |(n, _)| n).unwrap_or_else(|_| {
                FILE_ICONS.binary_search_by_key(&"file", |(n, _)| n).expect("file.svg is bundled")
            });
            svg(FILE_ICONS[ix].1)
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_logo_matches_flutter_asset_paths() {
        assert!(os_logo("assets/icons/os/ubuntu-linux.svg").is_some());
        assert!(os_logo("assets/icons/os/windows.svg").is_some());
        assert!(os_logo("").is_none());
        assert!(os_logo("assets/icons/os/plan9.svg").is_none());
    }

    #[test]
    fn os_names_map_like_flutter() {
        assert_eq!(os_icon_asset_for("Ubuntu 24.04 LTS"), "assets/icons/os/ubuntu-linux.svg");
        assert_eq!(os_icon_asset_for("Red Hat Enterprise Linux 9"), "assets/icons/os/redhat-linux.svg");
        assert_eq!(os_icon_asset_for("Darwin 25.5"), "assets/icons/os/apple.svg");
        assert_eq!(os_icon_asset_for("Alpine Linux"), "assets/icons/os/linux.svg");
        assert!(os_logo(os_icon_asset_for("Arch Linux")).is_some());
    }

    #[test]
    fn icon_lookup_follows_flutter() {
        assert_eq!(icon_name("Logs", true), "folder-log");
        assert_eq!(icon_name("src", true), "folder-src");
        assert_eq!(icon_name("whatever", true), "folder");
        assert_eq!(icon_name("Cargo.toml", false), icon_name("cargo.toml", false));
        assert_eq!(icon_name("main.rs", false), "rust");
        assert_eq!(icon_name("index.d.ts", false), "typescript-def");
        assert_eq!(icon_name("app.ts", false), "typescript");
        assert_eq!(icon_name("db.sql.gz", false), "zip");
        assert_eq!(icon_name("README", false), "readme");
        assert_eq!(icon_name("zz-unknown", false), "file");
    }

    /// Every icon the maps name is bundled, so no row falls back by accident.
    #[test]
    fn every_mapped_icon_is_bundled() {
        let m = maps();
        assert!(m.folder.len() > 4000 && m.ext.len() > 1000);
        for icon in [&m.name, &m.ext, &m.lang, &m.folder].into_iter().flat_map(|map| map.values()).chain(&["file", "folder"]) {
            assert!(FILE_ICONS.binary_search_by_key(icon, |(n, _)| n).is_ok(), "{icon}");
        }
    }
}

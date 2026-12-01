//! The Flutter app's SVG icons: OS logos for profiles, and the
//! material-icon-theme file and folder icons for the Files view.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use portix_ui::gpui::{Image, ImageFormat};

// `FILE_ICONS: &[(name, svg bytes)]`, sorted by name; written by build.rs from assets/files.
include!(concat!(env!("OUT_DIR"), "/file_icons.rs"));

/// The OS logos, by the file name `osIconAsset` ends with.
const OS_ICONS: [(&str, &[u8]); 9] = [
    ("apple.svg", include_bytes!("../assets/os/apple.svg")),
    ("arch-linux.svg", include_bytes!("../assets/os/arch-linux.svg")),
    ("centos-linux.svg", include_bytes!("../assets/os/centos-linux.svg")),
    ("debian-linux.svg", include_bytes!("../assets/os/debian-linux.svg")),
    ("fedora-linux.svg", include_bytes!("../assets/os/fedora-linux.svg")),
    ("linux.svg", include_bytes!("../assets/os/linux.svg")),
    ("redhat-linux.svg", include_bytes!("../assets/os/redhat-linux.svg")),
    ("ubuntu-linux.svg", include_bytes!("../assets/os/ubuntu-linux.svg")),
    ("windows.svg", include_bytes!("../assets/os/windows.svg")),
];

/// Swaps red and blue in every `#rgb` / `#rrggbb` color.
// ponytail: portix-gpui ed4765a draws SVG images as RGBA where it wants BGRA (its
// PNG path swaps, its SVG path does not), so this cancels it out. Every bundled
// icon uses only hex colors. Drop it once portix-gpui swaps SVG pixels too.
fn bgr(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(i) = rest.find('#') {
        out.push_str(&rest[..=i]);
        rest = &rest[i + 1..];
        let n = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        let hex = &rest[..n];
        if hex.chars().all(|c| c.is_ascii_hexdigit()) {
            match n {
                6 => out.push_str(&format!("{}{}{}", &hex[4..6], &hex[2..4], &hex[0..2])),
                3 => out.extend(hex.chars().rev()),
                _ => out.push_str(hex),
            }
        } else {
            out.push_str(hex);
        }
        rest = &rest[n..];
    }
    out.push_str(rest);
    out
}

fn svg(bytes: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, bgr(&String::from_utf8_lossy(bytes)).into_bytes()))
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
        for line in include_str!("../assets/files/icons.tsv").lines().filter(|l| !l.starts_with('#')) {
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
    fn bgr_swaps_only_hex_colors() {
        assert_eq!(bgr("fill=\"#DD4814\""), "fill=\"#1448DD\"");
        assert_eq!(bgr("stop-color:#E68C3F;fill:#abc"), "stop-color:#3F8CE6;fill:#cba");
        assert_eq!(bgr("url(#linearGradient1) url(#a1b2c3d) url(#a)"), "url(#linearGradient1) url(#a1b2c3d) url(#a)");
        assert_eq!(bgr("#FFFFFF white #000000"), "#FFFFFF white #000000");
    }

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

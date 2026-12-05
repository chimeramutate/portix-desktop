//! A newer Portix: the latest release on GitHub, the installer for this
//! system from it, and putting it in place. Nothing about the user is sent;
//! GitHub sees a plain request from "Portix".

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::infra::extensions::PORTIX;
use crate::infra::sftp::apps;
use crate::infra::ssh::backend;

const LATEST: &str = "https://api.github.com/repos/chimeramutate/portix-desktop/releases/latest";
/// An installer is tens of MB; anything far bigger is not one.
const MAX_INSTALLER: u64 = 400 << 20;

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
    /// `sha256:<hex>`, which GitHub works out itself on upload.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn version(&self) -> &str {
        self.tag_name.trim_start_matches('v')
    }
}

/// A version's numbers, its `-beta.1` style suffix left out.
fn numbers(v: &str) -> Vec<u64> {
    v.split_once('-').map_or(v, |(c, _)| c).split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

pub fn newer(latest: &str, running: &str) -> bool {
    numbers(latest) > numbers(running)
}

/// What went wrong with GitHub, in words a person can act on.
fn why(e: &ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(403 | 429) => "GitHub allows only a few checks an hour from one network. Try again later.".into(),
        ureq::Error::StatusCode(404) => "No release of Portix is published yet.".into(),
        ureq::Error::StatusCode(_) => "GitHub did not answer as it should. Try again later.".into(),
        _ => "Portix could not reach GitHub. Check your connection and try again.".into(),
    }
}

/// The latest release, if it is newer than this Portix. Blocks; run it off the UI thread.
pub fn check() -> Result<Option<Release>, String> {
    if backend::on() {
        return Ok(None);
    }
    let response = ureq::get(LATEST)
        .header("User-Agent", "Portix")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| why(&e))?;
    let mut text = String::new();
    response.into_body().into_reader().take(2 << 20).read_to_string(&mut text).map_err(|_| "The answer from GitHub was cut off. Try again later.")?;
    let release: Release = serde_json::from_str(&text).map_err(|_| "GitHub's answer could not be read. Try again later.")?;
    Ok(newer(release.version(), PORTIX).then_some(release))
}

/// The installer for `os` and `arch` (as Rust names them) among `names`.
/// A Linux install from a .deb or .rpm gets none: the package manager updates it.
pub fn asset_for<'a>(names: &[&'a str], os: &str, arch: &str, appimage: bool) -> Option<&'a str> {
    let ends: Vec<String> = match (os, arch) {
        ("macos", "aarch64") => vec!["-macos-apple-silicon.dmg".into(), "-macos-universal.dmg".into()],
        ("macos", _) => vec!["-macos-intel.dmg".into(), "-macos-universal.dmg".into()],
        ("windows", "x86_64") => vec!["-windows-x64-setup.exe".into()],
        ("linux", arch) if appimage => vec![format!("-linux-{arch}.AppImage")],
        _ => vec![],
    };
    ends.iter().find_map(|end| names.iter().copied().find(|n| n.ends_with(end.as_str())))
}

/// Downloads `asset` whole, checked against its size and GitHub's sha256.
fn download(asset: &Asset) -> Result<Vec<u8>, String> {
    if asset.size > MAX_INSTALLER || !asset.browser_download_url.starts_with("https://") {
        return Err("The release's installer does not look right, so it was not downloaded.".into());
    }
    let response = ureq::get(&asset.browser_download_url).header("User-Agent", "Portix").call().map_err(|e| why(&e))?;
    let mut bytes = Vec::new();
    response.into_body().into_reader().take(asset.size + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let sha_ok = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).is_none_or(|want| portix_extension::package::sha256(&bytes) == want);
    if bytes.len() as u64 != asset.size || !sha_ok {
        return Err(format!("The download of {} does not match the release, so it was not used.", asset.name));
    }
    Ok(bytes)
}

/// Writes `bytes` to `path` in one step: a half-written installer never stands there.
fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let part = path.with_extension("part");
    std::fs::write(&part, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&part, path).map_err(|e| e.to_string())
}

fn downloads() -> PathBuf {
    backend::home().map(|h| h.join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir)
}

/// Gets `release` going on this system and says what happens next.
/// Blocks; run it off the UI thread.
pub fn install(release: &Release) -> Result<String, String> {
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file());
    let names: Vec<&str> = release.assets.iter().map(|a| a.name.as_str()).collect();
    let Some(name) = asset_for(&names, std::env::consts::OS, std::env::consts::ARCH, appimage.is_some()) else {
        // A .deb or .rpm (or a system without a build): the release page has them.
        apps::open_url(&release.html_url).map_err(|e| e.to_string())?;
        return Ok(format!("The page of Portix {} is open in your browser: install the package for your system from there.", release.version()));
    };
    let asset = release.assets.iter().find(|a| a.name == name).ok_or("The installer went missing from the release.")?;
    let bytes = download(asset)?;
    if let Some(running) = appimage {
        // The AppImage is replaced where it is; the next start is the new one.
        write_whole(&running, &bytes)?;
        return Ok(format!("Portix {} is in place. Restart Portix to use it.", release.version()));
    }
    let path = downloads().join(name);
    write_whole(&path, &bytes)?;
    apps::open(crate::domain::sftp::editors::DEFAULT_APP, &path).map_err(|e| e.to_string())?;
    Ok(if cfg!(target_os = "macos") {
        format!("Portix {} is open in Finder: drag it to Applications, replacing this one, then start it again.", release.version())
    } else {
        format!("The Portix {} installer has started. Close Portix when it asks.", release.version())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installer_for_each_system() {
        let new = ["Portix-0.1.2-macos-apple-silicon.dmg", "Portix-0.1.2-macos-intel.dmg", "Portix-0.1.2-windows-x64-setup.exe", "Portix-0.1.2-linux-x86_64.AppImage", "Portix-0.1.2-linux-aarch64.AppImage", "portix_0.1.2-1_amd64.deb"];
        assert_eq!(asset_for(&new, "macos", "aarch64", false), Some("Portix-0.1.2-macos-apple-silicon.dmg"));
        assert_eq!(asset_for(&new, "macos", "x86_64", false), Some("Portix-0.1.2-macos-intel.dmg"));
        assert_eq!(asset_for(&new, "windows", "x86_64", false), Some("Portix-0.1.2-windows-x64-setup.exe"));
        assert_eq!(asset_for(&new, "linux", "aarch64", true), Some("Portix-0.1.2-linux-aarch64.AppImage"));
        assert_eq!(asset_for(&new, "linux", "x86_64", false), None, "a .deb install: its package manager updates it");
        let old = ["Portix-0.1.1-macos-universal.dmg"];
        assert_eq!(asset_for(&old, "macos", "aarch64", false), Some("Portix-0.1.1-macos-universal.dmg"));
    }

    #[test]
    fn github_errors_read_plainly() {
        assert!(why(&ureq::Error::StatusCode(403)).contains("Try again later"));
        assert!(why(&ureq::Error::HostNotFound).contains("connection"));
        assert!(!why(&ureq::Error::StatusCode(500)).contains("500"));
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("0.1.10", "0.1.9") && newer("0.2.0", "0.1.99") && newer("1.0.0", "0.9.0"));
        assert!(!newer("0.1.1", "0.1.1") && !newer("0.1.0", "0.1.1") && !newer("0.1.2-beta.1", "0.1.2"));
    }
}

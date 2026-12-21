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
    // No digest, no install: a size alone does not say the file is the release's.
    let sha_ok = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).is_some_and(|want| portix_extension::package::sha256(&bytes) == want);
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

/// What Relaunch does once a newer Portix is in place.
#[derive(Clone, Debug, PartialEq)]
pub enum Ready {
    /// The new Portix stands here: it starts once this one has quit.
    Start(PathBuf),
    /// Windows: the installer, run quietly as this Portix quits; it starts the new one.
    Installer(PathBuf),
}

/// How far an update got by itself.
pub enum Installed {
    /// In place, or ready to go in: Relaunch finishes it.
    Ready(Ready),
    /// The user installs it (a .deb or .rpm, or Portix not run from its app):
    /// what to do, and the program file that changes once they have.
    ByHand(String, Option<PathBuf>),
}

/// This program's file. On Linux a file replaced while running reads "… (deleted)".
fn this_program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let text = exe.to_string_lossy();
    Some(text.strip_suffix(" (deleted)").map_or(exe.clone(), PathBuf::from))
}

/// The `Portix.app` this Portix runs from: `…/Portix.app/Contents/MacOS/portix`.
fn running_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().nth(3).filter(|b| b.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

/// Puts the app in `dmg` where `bundle` is: copied beside it, then swapped
/// in with two renames, so a failed copy leaves this Portix as it was.
/// A running app's files may be replaced; it keeps running from what it loaded.
fn replace_bundle(dmg: &Path, bundle: &Path) -> Result<(), String> {
    let run = |cmd: &mut std::process::Command| -> Result<(), String> {
        let out = cmd.output().map_err(|e| e.to_string())?;
        if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()) }
    };
    let parent = bundle.parent().ok_or("Portix's folder could not be found.")?;
    let mount = dmg.with_extension("mount");
    let _ = std::fs::create_dir_all(&mount);
    run(std::process::Command::new("/usr/bin/hdiutil").args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(&mount).arg(dmg))?;
    let done = (|| {
        let app = std::fs::read_dir(&mount).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "app")).ok_or("The download has no Portix in it.")?;
        let (new, old) = (parent.join(".Portix-update.app"), parent.join(".Portix-old.app"));
        let _ = std::fs::remove_dir_all(&new);
        let _ = std::fs::remove_dir_all(&old);
        run(std::process::Command::new("/usr/bin/ditto").arg(&app).arg(&new))?;
        std::fs::rename(bundle, &old).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::rename(&new, bundle) {
            let _ = std::fs::rename(&old, bundle);
            return Err(e.to_string());
        }
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    })();
    let _ = run(std::process::Command::new("/usr/bin/hdiutil").args(["detach", "-quiet"]).arg(&mount));
    let _ = std::fs::remove_dir(&mount);
    let _ = std::fs::remove_file(dmg);
    done
}

/// Gets `release` in place on this system, or says what the user does.
/// Blocks; run it off the UI thread.
pub fn install(release: &Release) -> Result<Installed, String> {
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file());
    let names: Vec<&str> = release.assets.iter().map(|a| a.name.as_str()).collect();
    let Some(name) = asset_for(&names, std::env::consts::OS, std::env::consts::ARCH, appimage.is_some()) else {
        // A .deb or .rpm (or a system without a build): the release page has them.
        apps::open_url(&release.html_url).map_err(|e| e.to_string())?;
        let said = format!("The page of Portix {} is open in your browser: install the package for your system, and Portix offers to relaunch.", release.version());
        return Ok(Installed::ByHand(said, this_program()));
    };
    let asset = release.assets.iter().find(|a| a.name == name).ok_or("The installer went missing from the release.")?;
    let bytes = download(asset)?;
    if let Some(running) = appimage {
        // The AppImage is replaced where it is; the next start is the new one.
        write_whole(&running, &bytes)?;
        return Ok(Installed::Ready(Ready::Start(running)));
    }
    if cfg!(windows) {
        let path = std::env::temp_dir().join(name);
        write_whole(&path, &bytes)?;
        return Ok(Installed::Ready(Ready::Installer(path)));
    }
    if let Some(bundle) = this_program().as_deref().and_then(running_bundle) {
        let dmg = std::env::temp_dir().join(name);
        write_whole(&dmg, &bytes)?;
        match replace_bundle(&dmg, &bundle) {
            Ok(()) => return Ok(Installed::Ready(Ready::Start(bundle))),
            // A folder Portix may not write to: the drag in Finder still works.
            Err(_) => {}
        }
    }
    let path = downloads().join(name);
    write_whole(&path, &bytes)?;
    apps::open(crate::domain::sftp::editors::DEFAULT_APP, &path).map_err(|e| e.to_string())?;
    Ok(Installed::ByHand(format!("Portix {} is open in Finder: quit Portix, drag it to Applications, then start it again.", release.version()), None))
}

/// Starts what `ready` names once this Portix has quit; the caller quits next.
pub fn relaunch(ready: &Ready) -> std::io::Result<()> {
    match ready {
        Ready::Installer(setup) => {
            // Closes this Portix if it is still there, and starts the new one when done.
            std::process::Command::new(setup).args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS"]).spawn()?;
        }
        Ready::Start(path) => {
            // Waits for this process to end, so the two never run at once.
            let start: Vec<&std::ffi::OsStr> = if cfg!(target_os = "macos") { vec!["/usr/bin/open".as_ref(), path.as_os_str()] } else { vec![path.as_os_str()] };
            std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(r#"pid=$1; shift; while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done; exec "$@""#)
                .arg("sh")
                .arg(std::process::id().to_string())
                .args(start)
                .spawn()?;
        }
    }
    Ok(())
}

/// When the program file is replaced, as a package manager does: its time changes.
pub fn changed_since(path: &Path, at: std::time::SystemTime) -> bool {
    std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t != at)
}

pub fn modified(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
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
    fn the_running_app_is_the_bundle_around_its_program() {
        assert_eq!(running_bundle(Path::new("/Applications/Portix.app/Contents/MacOS/portix")), Some(PathBuf::from("/Applications/Portix.app")));
        assert_eq!(running_bundle(Path::new("/Users/me/portix/target/release/portix")), None, "a build run from its folder is not an app");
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

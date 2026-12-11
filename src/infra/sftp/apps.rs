//! The apps on this computer that can open files, and launching them: by
//! name with `open` on macOS, the default app with `xdg-open` on Linux and
//! Explorer on Windows.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::domain::sftp::editors::{CODE_EDITORS, DEFAULT_APP, Editor};

/// The code editors installed in `apps` folders, then the default app.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn installed_in(apps: &[PathBuf]) -> Vec<Editor> {
    let mut found: Vec<Editor> = CODE_EDITORS
        .into_iter()
        .filter(|e| e.app.is_some_and(|a| apps.iter().any(|dir| dir.join(format!("{a}.app")).exists())))
        .collect();
    found.push(DEFAULT_APP);
    found
}

/// Installed editors, looked up in /Applications and ~/Applications. Touches the disk.
#[cfg(target_os = "macos")]
pub fn installed() -> Vec<Editor> {
    let mut apps = vec![PathBuf::from("/Applications")];
    apps.extend(std::env::home_dir().map(|h| h.join("Applications")));
    installed_in(&apps)
}

/// The first of `commands` that is an executable file in one of `dirs`.
#[cfg(unix)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn find_in(dirs: &[PathBuf], commands: &[&'static str]) -> Option<(&'static str, PathBuf)> {
    use std::os::unix::fs::PermissionsExt;
    commands.iter().find_map(|c| {
        dirs.iter().map(|d| d.join(c)).find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)).map(|p| (*c, p))
    })
}

/// The editors of `LINUX_EDITORS` found in `dirs`, then the default app.
#[cfg(unix)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn linux_editors_in(dirs: &[PathBuf]) -> Vec<Editor> {
    let mut found: Vec<Editor> = crate::domain::sftp::editors::LINUX_EDITORS.iter().filter_map(|(name, commands)| find_in(dirs, commands).map(|(c, _)| Editor { name, app: Some(c) })).collect();
    found.push(DEFAULT_APP);
    found
}

/// Where Linux keeps programs: PATH, and the places an app opened from the
/// desktop may not have on its PATH (Snap, Flatpak, `~/.local/bin`).
#[cfg(all(unix, not(target_os = "macos")))]
fn program_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(["/usr/local/bin", "/usr/bin", "/snap/bin", "/var/lib/flatpak/exports/bin"].map(PathBuf::from));
    if let Some(home) = std::env::home_dir() {
        dirs.extend([home.join(".local/bin"), home.join(".local/share/flatpak/exports/bin")]);
    }
    dirs
}

/// The code and text editors installed, then the default app. Touches the disk.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn installed() -> Vec<Editor> {
    linux_editors_in(&program_dirs())
}

/// Windows opens files with their default app.
#[cfg(windows)]
pub fn installed() -> Vec<Editor> {
    vec![DEFAULT_APP]
}

/// The icon Finder shows for `editor`'s app, as a 64-point PNG (128 pixels,
/// for Retina); for the default app, the icon of `file`'s type. Cached for
/// the run. Touches the disk; run it off the UI thread.
#[cfg(target_os = "macos")]
pub fn icon(editor: Editor, file: &str) -> Option<std::sync::Arc<Vec<u8>>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<Vec<u8>>>>>> = OnceLock::new();
    let ext = Path::new(file).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let key = editor.app.map_or_else(|| format!(".{ext}"), String::from);
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(&key) {
        return hit.clone();
    }
    let png = match editor.app {
        Some(app) => {
            let mut dirs = vec![PathBuf::from("/Applications")];
            dirs.extend(std::env::home_dir().map(|h| h.join("Applications")));
            dirs.iter().map(|d| d.join(format!("{app}.app"))).find(|p| p.exists()).and_then(|p| mac_icon::of_file(&p))
        }
        None => mac_icon::of_type(&ext),
    }
    .map(Arc::new);
    cache.lock().ok()?.insert(key, png.clone());
    png
}

/// Other systems show a letter in place of an app's icon.
#[cfg(not(target_os = "macos"))]
pub fn icon(_: Editor, _: &str) -> Option<std::sync::Arc<Vec<u8>>> {
    None
}

#[cfg(target_os = "macos")]
mod mac_icon {
    use cocoa::base::{id, nil};
    use cocoa::foundation::{NSRect, NSPoint, NSSize, NSString};
    use objc::{class, msg_send, sel, sel_impl};
    use std::path::Path;

    /// NSBitmapImageFileTypePNG.
    const PNG: u64 = 4;

    pub fn of_file(path: &Path) -> Option<Vec<u8>> {
        // SAFETY: NSWorkspace and NSImage may be used off the main thread; every
        // object here is autoreleased in the pool drained before returning.
        unsafe { png(|ws| msg_send![ws, iconForFile: ns(&path.to_string_lossy())]) }
    }

    pub fn of_type(ext: &str) -> Option<Vec<u8>> {
        // SAFETY: as in `of_file`.
        unsafe { png(|ws| msg_send![ws, iconForFileType: ns(ext)]) }
    }

    /// An autoreleased NSString; call inside `png`'s pool.
    unsafe fn ns(s: &str) -> id {
        unsafe {
            let s = NSString::alloc(nil).init_str(s);
            msg_send![s, autorelease]
        }
    }

    unsafe fn png(get: impl FnOnce(id) -> id) -> Option<Vec<u8>> {
        unsafe {
            let pool: id = msg_send![class!(NSAutoreleasePool), new];
            let ws: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let image = get(ws);
            let mut out = None;
            if image != nil {
                // The representation drawn at 128 pixels, not the 1024 one.
                let mut rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(128., 128.));
                let cg: *mut std::ffi::c_void = msg_send![image, CGImageForProposedRect: &mut rect context: nil hints: nil];
                if !cg.is_null() {
                    let rep: id = msg_send![class!(NSBitmapImageRep), alloc];
                    let rep: id = msg_send![rep, initWithCGImage: cg];
                    let data: id = msg_send![rep, representationUsingType: PNG properties: nil];
                    if data != nil {
                        let len: usize = msg_send![data, length];
                        let bytes: *const u8 = msg_send![data, bytes];
                        out = Some(std::slice::from_raw_parts(bytes, len).to_vec());
                    }
                    let _: () = msg_send![rep, release];
                }
            }
            let _: () = msg_send![pool, drain];
            out
        }
    }
}

/// Opens `path` with `open`, which returns once the app has it. The path is
/// one argument, never parsed by a shell. Blocks; run it off the UI thread.
#[cfg(target_os = "macos")]
pub fn open(editor: Editor, path: &Path) -> io::Result<()> {
    let mut cmd = Command::new("/usr/bin/open");
    if let Some(app) = editor.app {
        cmd.arg("-a").arg(app);
    }
    let status = cmd.arg(path).status()?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("{} could not open the file", editor.name))) }
}

/// Shows `path` selected in a Finder window. Blocks; run it off the UI thread.
#[cfg(target_os = "macos")]
pub fn reveal(path: &Path) -> io::Result<()> {
    Command::new("/usr/bin/open").arg("-R").arg(path).status().map(drop)
}

/// The editor chosen, else the default app; the path is one argument, never
/// a shell's. An editor keeps running after this returns.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn open(editor: Editor, path: &Path) -> io::Result<()> {
    let Some(command) = editor.app else {
        let status = Command::new("xdg-open").arg(path).status()?;
        return if status.success() { Ok(()) } else { Err(io::Error::other(format!("{} could not open the file", editor.name))) };
    };
    let (_, program) = find_in(&program_dirs(), &[command]).ok_or_else(|| io::Error::other(format!("{} is no longer installed", editor.name)))?;
    let mut child = Command::new(program).arg(path).spawn()?;
    // Waited for elsewhere, so it does not linger once closed.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The folder holding `path`, in the file manager.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn reveal(path: &Path) -> io::Result<()> {
    Command::new("xdg-open").arg(path.parent().unwrap_or(path)).status().map(drop)
}

/// Explorer opens the file with its default app. No `cmd /c start`: cmd
/// would read `&` and `^` in a file name as commands. Explorer's exit code
/// says nothing, so starting it is success.
#[cfg(windows)]
pub fn open(_: Editor, path: &Path) -> io::Result<()> {
    Command::new("explorer.exe").arg(path).spawn().map(drop)
}

/// An Explorer window with the file selected. Windows paths cannot hold `"`.
#[cfg(windows)]
pub fn reveal(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn().map(drop)
}

/// An https link in the default browser. The link is one argument, never a shell's.
pub fn open_url(url: &str) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let program = "/usr/bin/open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    #[cfg(windows)]
    let program = "explorer.exe";
    Command::new(program).arg(url).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_finds_app_bundles_and_always_offers_default() {
        let dir = std::env::temp_dir().join(format!("portix-editors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Zed.app")).unwrap();
        let got: Vec<&str> = installed_in(std::slice::from_ref(&dir)).iter().map(|e| e.name).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, ["Zed", DEFAULT_APP.name]);
    }

    #[cfg(unix)]
    #[test]
    fn linux_editors_are_found_by_their_commands() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("portix-linux-editors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (bin, flatpak) = (dir.join("bin"), dir.join("flatpak"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&flatpak).unwrap();
        for (d, name, mode) in [(&bin, "gedit", 0o755), (&flatpak, "com.visualstudio.code", 0o755), (&bin, "subl", 0o644)] {
            std::fs::write(d.join(name), "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(d.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        }
        std::fs::create_dir_all(bin.join("kate")).unwrap();
        let got = linux_editors_in(&[bin, flatpak]);
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<&str> = got.iter().map(|e| e.name).collect();
        assert_eq!(names, ["Visual Studio Code", "gedit", DEFAULT_APP.name], "code editors first; a file that cannot run, or a folder, is not an editor");
        assert_eq!(got[0].app, Some("com.visualstudio.code"));
    }
}

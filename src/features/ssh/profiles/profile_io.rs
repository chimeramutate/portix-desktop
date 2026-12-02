//! Import and Export in the Profiles view: the file dialogs, and the disk
//! work off the UI thread. The rules for what goes in and out live in
//! `domain::ssh::profile_file`.

use std::path::PathBuf;

use portix_ui::{Palette, gpui};
use gpui::{Context, PathPromptOptions, Window, div, prelude::*, rgb};

use crate::features::ssh::connecting::spinner;

use crate::domain::ssh::profile_file::{self, FILE_NAME, MAX_BYTES};
use crate::infra::runtime::runtime;
use crate::infra::ssh::{backend, store};
use crate::workspace::Workspace;

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// What an import did, for the toast or the banner.
#[derive(Debug, PartialEq)]
struct Report {
    added: usize,
    duplicates: usize,
    invalid: usize,
    /// Imported profiles that run a command on connect: worth a look first.
    startup: Vec<String>,
    /// Some imported profile signs in with a password, which the file cannot carry.
    passwords: bool,
}

impl Report {
    fn title(&self) -> String {
        if self.added == 0 { "Nothing imported".into() } else { format!("Imported {}", plural(self.added, "profile")) }
    }

    fn detail(&self) -> String {
        let mut notes = Vec::new();
        if self.duplicates > 0 {
            notes.push(format!("{} already here", plural(self.duplicates, "profile")));
        }
        if self.invalid > 0 {
            notes.push(format!("{} without a name, host or valid port", plural(self.invalid, "entry")));
        }
        if self.passwords {
            notes.push("enter passwords again on first connect".into());
        }
        if !self.startup.is_empty() {
            notes.push(format!("check the startup command of {} in Edit before connecting", self.startup.join(", ")));
        }
        if notes.is_empty() { "Agent forwarding is off for every imported profile.".into() } else { capitalize(&notes.join("; ")) + "." }
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// Reads, checks and appends the file at `path`.
fn import_file(path: PathBuf, store_path: PathBuf) -> Result<(Vec<crate::domain::ssh::profiles::Profile>, Report), String> {
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!("{} is {} MB; a profile file is far smaller.", path.display(), size >> 20));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let existing = store::read_raw(&store_path)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    let got = profile_file::import(&text, &existing, now)?;
    let report = Report {
        added: got.profiles.len(),
        duplicates: got.duplicates,
        invalid: got.invalid,
        passwords: got.profiles.iter().any(|p| p.get("authMethod").and_then(|v| v.as_str()) == Some("password")),
        startup: got.startup,
    };
    let list = if got.profiles.is_empty() { store::load_profiles(&store_path)? } else { store::append(&store_path, got.profiles)? };
    Ok((list, report))
}

impl Workspace {
    /// The bar shown while a file is read or written, under the top bar.
    pub(crate) fn profile_busy_bar(&self, p: &'static Palette) -> Option<impl IntoElement> {
        let label = self.profile_busy.clone()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface))
                .text_sm()
                .child(spinner("profile-io-spin", 16., p.accent))
                .child(label),
        )
    }

    fn set_busy(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        // A new run's bar replaces the last run's result.
        if label.is_some() {
            self.open_error = None;
        }
        self.profile_busy = label;
        cx.notify();
    }

    pub(crate) fn import_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_busy.is_some() {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import".into()) });
        let store_path = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let _ = this.update(cx, |this, cx| this.set_busy(Some(format!("Importing {name}\u{2026}")), cx));
            let result = runtime().spawn_blocking(move || import_file(path, store_path)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.set_busy(None, cx);
                match result {
                    // A startup command to check, or nothing added: the banner, which waits.
                    Ok((list, report)) if !report.startup.is_empty() || report.added == 0 => {
                        this.profiles = list;
                        this.open_error = Some((report.title(), report.detail()));
                    }
                    Ok((list, report)) => {
                        this.profiles = list;
                        this.toast(report.title(), report.detail(), None, cx);
                    }
                    Err(e) => this.open_error = Some(("Import failed".into(), e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The group on screen, or every profile when it is empty.
    pub(crate) fn export_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_busy.is_some() {
            return;
        }
        let ids: Vec<String> = self.visible().iter().map(|p| p.id.clone()).collect();
        if self.profiles.is_empty() {
            self.open_error = Some(("Nothing to export".into(), "There are no profiles yet.".into()));
            return cx.notify();
        }
        let dir = backend::home().map(|h| h.join("Downloads")).filter(|d| d.is_dir()).or_else(backend::home).unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some(FILE_NAME));
        let store_path = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut path))) = picked.await else { return };
            if path.extension().is_none_or(|e| e != "json") {
                path.set_extension("json");
            }
            let file = path.clone();
            let count = if ids.is_empty() { "all profiles".to_owned() } else { plural(ids.len(), "profile") };
            let _ = this.update(cx, |this, cx| this.set_busy(Some(format!("Exporting {count}\u{2026}")), cx));
            let result = runtime()
                .spawn_blocking(move || {
                    let all = store::read_raw(&store_path)?;
                    let chosen: Vec<_> =
                        all.into_iter().filter(|p| ids.is_empty() || p.get("id").and_then(|v| v.as_str()).is_some_and(|id| ids.iter().any(|i| i == id))).collect();
                    store::write_atomic(&path, &profile_file::export(&chosen, &store::utc_now()))?;
                    Ok::<_, String>(chosen.len())
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.set_busy(None, cx);
                match result {
                    Ok(n) => {
                        let name = file.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        let detail = format!("Saved as {name}. Passwords are not in it.");
                        this.toast(format!("Exported {}", plural(n, "profile")), detail, Some(file), cx);
                    }
                    Err(e) => this.open_error = Some(("Export failed".into(), e)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_appends_and_reports() {
        let d = std::env::temp_dir().join(format!("portix-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let store_path = d.join("profiles.json");
        std::fs::write(&store_path, r#"[{"id":"a","name":"web","host":"web","username":"u"}]"#).unwrap();
        let file = d.join("in.json");
        std::fs::write(&file, r#"[{"name":"web","host":"web","username":"u"},{"name":"db","host":"db","startupCommand":"uptime"}]"#).unwrap();
        let (list, report) = import_file(file, store_path.clone()).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(report.title(), "Imported 1 profile");
        let text = report.detail();
        assert!(text.starts_with("1 profile already here") && text.contains("startup command of db"), "{text}");
        std::fs::remove_dir_all(&d).unwrap();
    }
}

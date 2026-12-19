//! Import and Export in the Profiles view: the file dialogs, and the disk
//! work off the UI thread. The rules for what goes in and out live in
//! `domain::ssh::profile_file`.

use std::path::PathBuf;

use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, PathPromptOptions, Window, div, img, prelude::*, px, rgb};

use crate::features::ssh::connecting::spinner;

use crate::app::actions::DialogCancel;
use crate::domain::ssh::import_formats::{self, Source};
use crate::domain::ssh::profile_file::{self, FILE_NAME, MAX_BYTES};
use crate::ui::icons::{Glyph, glyph};
use crate::infra::runtime::runtime;
use crate::infra::ssh::{backend, store};
use crate::workspace::Workspace;

/// Which dialog is open: where profiles come from, or what file to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoDialog {
    Import,
    Export,
}

/// What Export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Read back by Portix here or in the Flutter app.
    Portix,
    /// A sheet for a spreadsheet or another app.
    Csv,
}

/// A tile's mark and its color.
fn source_mark(s: Source) -> (Glyph, u32) {
    match s {
        Source::Portix => (Glyph::Description, 0x4ade80),
        Source::SshConfig => (Glyph::Folder, 0x7cc4fa),
        Source::Csv => (Glyph::TableChart, 0x86efac),
        Source::Putty => (Glyph::Terminal, 0xfbbf24),
        Source::MobaXterm => (Glyph::Terminal, 0x5eead4),
        Source::SecureCrt => (Glyph::Lock, 0xa5b4fc),
    }
}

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
    /// What the source's reader left out, such as PuTTY's .ppk keys.
    note: Option<&'static str>,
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
        let text = if notes.is_empty() { "Agent forwarding is off for every imported profile.".into() } else { capitalize(&notes.join("; ")) + "." };
        match self.note {
            Some(n) => format!("{text} {n}"),
            None => text,
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// Reads `path` as `source` writes it, checks it and appends what is new.
fn import_file(path: PathBuf, store_path: PathBuf, source: Source) -> Result<(Vec<crate::domain::ssh::profiles::Profile>, Report), String> {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!("{name} is {} MB; a profile file is far smaller.", size >> 20));
    }
    let text = import_formats::decode(&std::fs::read(&path).map_err(|e| e.to_string())?);
    let existing = store::read_raw(&store_path)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    let home = backend::home().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    let parsed = match source {
        Source::Portix => None,
        Source::SshConfig => Some(import_formats::ssh_config(&text, &home)),
        Source::Csv => Some(import_formats::csv(&text)?),
        Source::Putty => Some(import_formats::putty_reg(&text)),
        Source::MobaXterm => Some(import_formats::mobaxterm(&text)),
        Source::SecureCrt => Some(import_formats::securecrt(&text)?),
    };
    let note = parsed.as_ref().and_then(|p| p.note);
    let got = match parsed {
        None => profile_file::import(&text, &existing, now)?,
        Some(p) if p.raws.is_empty() => return Err(format!("No SSH sessions in {name}. {}", source.hint())),
        Some(p) => profile_file::import_raws(p.raws, &existing, now)?,
    };
    let report = Report {
        added: got.profiles.len(),
        duplicates: got.duplicates,
        invalid: got.invalid,
        passwords: got.profiles.iter().any(|p| p.get("authMethod").and_then(|v| v.as_str()) == Some("password")),
        startup: got.startup,
        note,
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

    pub(crate) fn open_io(&mut self, which: IoDialog, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_busy.is_some() {
            return;
        }
        if which == IoDialog::Export && self.profiles.is_empty() {
            self.open_error = Some(("Nothing to export".into(), "There are no profiles yet.".into()));
            return cx.notify();
        }
        self.io_dialog = Some(which);
        window.focus(&self.dialog_focus);
        cx.notify();
    }

    fn close_io(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.io_dialog = None;
        window.focus(&self.grid_focus);
        cx.notify();
    }

    /// ~/.ssh/config is read where it is when there is one; every other source is a file the user picks.
    fn import_profiles(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        self.close_io(window, cx);
        let config = backend::home().map(|h| h.join(".ssh").join("config")).filter(|c| c.is_file());
        let picked = (source != Source::SshConfig || config.is_none())
            .then(|| cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(format!("Import from {}", source.label()).into()) }));
        let store_path = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let path = match picked {
                Some(picked) => {
                    let Ok(Ok(Some(paths))) = picked.await else { return };
                    let Some(path) = paths.into_iter().next() else { return };
                    path
                }
                None => match config {
                    Some(c) => c,
                    None => return,
                },
            };
            let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let _ = this.update(cx, |this, cx| this.set_busy(Some(format!("Importing {name}\u{2026}")), cx));
            let result = runtime().spawn_blocking(move || import_file(path, store_path, source)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.set_busy(None, cx);
                match result {
                    // A startup command to check, or nothing added: the banner, which waits.
                    Ok((list, report)) if !report.startup.is_empty() || report.added == 0 => {
                        this.set_profiles(list);
                        this.open_error = Some((report.title(), report.detail()));
                    }
                    Ok((list, report)) => {
                        this.set_profiles(list);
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
    fn export_profiles(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        self.close_io(window, cx);
        let ids: Vec<String> = self.visible().iter().map(|p| p.id.clone()).collect();
        let ext = match format {
            Format::Portix => "json",
            Format::Csv => "csv",
        };
        // A group's export is named after it: portix-profile-production.json.
        let stem = FILE_NAME.trim_end_matches(".json");
        let name = match self.group.as_deref().map(file_slug).filter(|g| !g.is_empty()) {
            Some(g) => format!("{stem}-{g}.{ext}"),
            None => format!("{stem}.{ext}"),
        };
        let dir = backend::home().map(|h| h.join("Downloads")).filter(|d| d.is_dir()).or_else(backend::home).unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        let store_path = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut path))) = picked.await else { return };
            if path.extension().is_none_or(|e| e != ext) {
                path.set_extension(ext);
            }
            let file = path.clone();
            let count = if ids.is_empty() { "all profiles".to_owned() } else { plural(ids.len(), "profile") };
            let _ = this.update(cx, |this, cx| this.set_busy(Some(format!("Exporting {count}\u{2026}")), cx));
            let result = runtime()
                .spawn_blocking(move || {
                    let all = store::read_raw(&store_path)?;
                    let chosen: Vec<_> =
                        all.into_iter().filter(|p| ids.is_empty() || p.get("id").and_then(|v| v.as_str()).is_some_and(|id| ids.iter().any(|i| i == id))).collect();
                    match format {
                        Format::Portix => store::write_atomic(&path, &profile_file::export(&chosen, &store::utc_now()))?,
                        Format::Csv => store::write_text_atomic(&path, &import_formats::to_csv(&chosen))?,
                    }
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

impl Workspace {
    /// Import: a tile per source. Export: a tile per format. Escape or a
    /// click outside closes it.
    pub(crate) fn io_dialog_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let which = self.io_dialog?;
        let tile = |id: &'static str, mark: (Glyph, u32), label: &'static str, file: &'static str, hint: &'static str| {
            div()
                .id(id)
                .tab_index(0)
                .w(px(96.))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .tooltip(ui::tooltip(hint.into()))
                .child(
                    div()
                        .size(px(84.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(16.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.surface_card))
                        .hover(|h| h.border_color(rgb(p.accent)))
                        .child(img(glyph(mark.0, mark.1)).size(px(38.))),
                )
                .child(div().flex().flex_col().items_center().child(div().text_sm().child(label)).child(div().text_xs().text_color(rgb(p.muted)).child(file)))
        };
        let (title, subtitle, tiles): (&str, String, Vec<_>) = match which {
            IoDialog::Import => (
                "Import profiles",
                "Pick where your servers are; hover a tile to see how to get its file. Passwords are never read: sign in once after importing.".into(),
                Source::ALL
                    .into_iter()
                    .map(|s| {
                        tile(s.label(), source_mark(s), s.label(), s.file(), s.hint())
                            .on_click(cx.listener(move |this, _, window, cx| this.import_profiles(s, window, cx)))
                            .into_any_element()
                    })
                    .collect(),
            ),
            IoDialog::Export => {
                let shown = plural(self.visible().len(), "profile");
                let scope = match self.group.as_deref() {
                    Some(g) => format!("the {shown} in {}; open All profiles to export every profile", if g.is_empty() { "no group" } else { g }),
                    None => "every profile".to_owned(),
                };
                (
                    "Export profiles",
                    format!("Writes {scope}. Passwords are never in the file."),
                    vec![
                        tile("export-portix", (Glyph::Description, 0x4ade80), "Portix", ".json", "For Portix on another computer")
                            .on_click(cx.listener(|this, _, window, cx| this.export_profiles(Format::Portix, window, cx)))
                            .into_any_element(),
                        tile("export-csv", (Glyph::TableChart, 0x86efac), "CSV", ".csv", "For a spreadsheet or another app")
                            .on_click(cx.listener(|this, _, window, cx| this.export_profiles(Format::Csv, window, cx)))
                            .into_any_element(),
                    ],
                )
            }
        };
        Some(
            div()
                .id("io-overlay")
                .key_context("Dialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.close_io(window, cx)))
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(ui::alpha(0x000000, 0.6))
                .on_click(cx.listener(|this, _, window, cx| this.close_io(window, cx)))
                .child(
                    div()
                        .id("io-dialog")
                        .w(px(720.))
                        .p_6()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.surface))
                        .text_color(rgb(p.text))
                        .shadow_lg()
                        // A click on the dialog itself is not a click outside it.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(div().text_sm().text_color(rgb(p.muted)).child(subtitle))
                        .child(div().py_2().flex().flex_wrap().justify_center().gap_4().children(tiles))
                        .child(
                            div().flex().justify_end().child(
                                div()
                                    .id("io-cancel")
                                    .tab_index(0)
                                    .px_3()
                                    .py_1()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .cursor_pointer()
                                    .text_sm()
                                    .hover(|h| h.bg(rgb(p.surface_card)))
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| this.close_io(window, cx))),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// A group name as part of a file name: lowercase letters and digits, the rest one dash.
fn file_slug(name: &str) -> String {
    name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-")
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
        let (list, report) = import_file(file, store_path.clone(), Source::Portix).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(report.title(), "Imported 1 profile");
        let text = report.detail();
        assert!(text.starts_with("1 profile already here") && text.contains("startup command of db"), "{text}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Each sample in tests/fixtures/import, read from disk as the Import dialog
    /// reads it, into an empty profiles.json: names, groups, ports and users as
    /// the other app had them, and nothing secret written.
    #[test]
    fn every_sample_file_imports() {
        let samples: [(&str, Source, &[(&str, &str, u32, &str, &str)], Option<&str>); 6] = [
            ("portix-profile.json", Source::Portix, &[("web (Portix)", "web.portix.example", 22, "deploy", "Portix"), ("db (Portix)", "db.portix.example", 5022, "postgres", "Portix")], None),
            ("ssh_config", Source::SshConfig, &[("gateway", "gw.sshconfig.example", 2201, "ops", "SSH config"), ("app-1", "10.20.0.11", 22, "deploy", "SSH config")], None),
            ("servers.csv", Source::Csv, &[("api, primary", "api.csv.example", 22, "ubuntu", "CSV"), ("cache", "cache.csv.example", 6022, "redis", "CSV")], None),
            ("putty-sessions.reg", Source::Putty, &[("Build Server", "build.putty.example", 22, "builder", "PuTTY")], Some(".ppk")),
            ("mobaxterm.mxtsessions", Source::MobaXterm, &[("mail (admin)", "mail.moba.example", 22, "admin", "MobaXterm"), ("acme-web", "web.acme.moba.example", 2222, "www", "Clients / Acme")], None),
            ("securecrt-settings.xml", Source::SecureCrt, &[("billing", "billing.crt.example", 2201, "ops", "Production")], None),
        ];
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/import");
        for (file, source, want, note) in samples {
            let d = std::env::temp_dir().join(format!("portix-import-{}-{file}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            let store_path = d.join("profiles.json");
            std::fs::write(&store_path, "[]").unwrap();
            let (list, report) = import_file(fixtures.join(file), store_path.clone(), source).unwrap_or_else(|e| panic!("{file}: {e}"));
            let got: Vec<_> = list.iter().map(|p| (p.name.as_str(), p.host.as_str(), p.port.unwrap_or(22), p.username.as_str(), p.group.as_str())).collect();
            assert_eq!(got, want, "{file}");
            assert_eq!(report.added, want.len(), "{file}");
            assert_eq!(note.is_some(), report.detail().contains(note.unwrap_or("\u{0}")), "{file}: {}", report.detail());
            let saved = std::fs::read_to_string(&store_path).unwrap();
            assert!(!saved.contains("never-read") && !saved.contains("\"forwardAgent\": true"), "{file}");
            if source == Source::SshConfig {
                assert_eq!(list[1].jump_profile_id.as_deref(), Some(list[0].id.as_str()));
                assert!(list[1].credential_label.ends_with("/.ssh/id_ed25519"));
            }
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    #[test]
    fn group_names_become_file_names() {
        assert_eq!(file_slug("Clients / Acme"), "clients-acme");
        assert_eq!(file_slug("  Prod_2 "), "prod-2");
        assert_eq!(file_slug("//"), "");
    }

    /// A sample picked under another app's tile is refused with an error and
    /// writes nothing, so a wrong file never adds half-read servers.
    #[test]
    fn a_sample_under_the_wrong_tile_is_refused() {
        let samples = [
            ("portix-profile.json", Source::Portix),
            ("ssh_config", Source::SshConfig),
            ("servers.csv", Source::Csv),
            ("putty-sessions.reg", Source::Putty),
            ("mobaxterm.mxtsessions", Source::MobaXterm),
            ("securecrt-settings.xml", Source::SecureCrt),
        ];
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/import");
        let d = std::env::temp_dir().join(format!("portix-import-wrong-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let store_path = d.join("profiles.json");
        for (file, own) in samples {
            for source in Source::ALL.into_iter().filter(|s| *s != own) {
                std::fs::write(&store_path, "[]").unwrap();
                let got = import_file(fixtures.join(file), store_path.clone(), source).map(|(list, _)| list.len());
                assert!(got.is_err(), "{file} under {}: {got:?}", source.label());
                assert_eq!(std::fs::read_to_string(&store_path).unwrap(), "[]", "{file} under {}", source.label());
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}

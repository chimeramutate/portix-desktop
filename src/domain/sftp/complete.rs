//! Tab completion of a typed folder path, as a shell does it: the folder to
//! list, the folders there that start with what was typed, and how far the
//! text can grow before the choices part ways.

/// The typed text up to and including its last separator, and the name after it.
/// `/m` gives (`/`, `m`); `docs` gives (``, `docs`). A local path may use `\`.
pub fn split(typed: &str, remote: bool) -> (&str, &str) {
    let at = typed.rfind(|c| c == '/' || (!remote && c == '\\'));
    at.map_or(("", typed), |i| (&typed[..=i], &typed[i + 1..]))
}

/// The folder whose names complete `head`: `head` itself, or the pane's folder
/// for a bare name. `~` alone stays `~` for the caller to expand.
pub fn folder(head: &str, pane_dir: &str) -> String {
    match head {
        "" => pane_dir.to_owned(),
        "/" => "/".to_owned(),
        h => h.trim_end_matches(['/', '\\']).to_owned(),
    }
}

/// Folder names starting with `prefix`, ignoring case, sorted. Hidden ones
/// only when the prefix asks for them with a leading dot.
pub fn candidates<'a>(folders: impl IntoIterator<Item = &'a str>, prefix: &str) -> Vec<String> {
    let want = prefix.to_lowercase();
    let mut out: Vec<String> = folders
        .into_iter()
        .filter(|n| *n != "." && *n != "..")
        .filter(|n| prefix.starts_with('.') || !n.starts_with('.'))
        .filter(|n| n.to_lowercase().starts_with(&want))
        .map(str::to_owned)
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// The longest start all `names` share, ignoring case, spelled as the first one.
pub fn common_prefix(names: &[String]) -> String {
    let Some(first) = names.first() else { return String::new() };
    let mut end = first.len();
    for n in &names[1..] {
        let shared = first.chars().zip(n.chars()).take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase())).map(|(a, _)| a.len_utf8()).sum();
        end = end.min(shared);
    }
    first[..end].to_owned()
}

/// What Tab writes into the box: a single choice as a whole folder with its
/// separator, several as far as they agree (in their spelling), none as typed.
pub fn completed(head: &str, typed_name: &str, choices: &[String]) -> String {
    match choices {
        [] => format!("{head}{typed_name}"),
        [one] => format!("{head}{one}/"),
        many => format!("{head}{}", common_prefix(many)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn splits_at_the_last_separator() {
        assert_eq!(split("/m", true), ("/", "m"));
        assert_eq!(split("/home/asep/Doc", true), ("/home/asep/", "Doc"));
        assert_eq!(split("/home/", true), ("/home/", ""));
        assert_eq!(split("docs", true), ("", "docs"));
        assert_eq!(split("~/D", true), ("~/", "D"));
        assert_eq!(split(r"C:\Users\a", false), (r"C:\Users\", "a"));
        assert_eq!(split(r"a\b", true), ("", r"a\b"), "a backslash is a name character on the server");
    }

    #[test]
    fn folder_to_list() {
        assert_eq!(folder("", "/srv"), "/srv");
        assert_eq!(folder("/", "/srv"), "/");
        assert_eq!(folder("/home/asep/", "/srv"), "/home/asep");
        assert_eq!(folder("~/", "/srv"), "~");
    }

    #[test]
    fn candidates_by_prefix() {
        let names = ["media", "mnt", "Music", ".mozilla", "opt", "..", "."];
        assert_eq!(candidates(names, "m"), s(&["media", "mnt", "Music"]));
        assert_eq!(candidates(names, "M"), s(&["media", "mnt", "Music"]));
        assert_eq!(candidates(names, ".m"), s(&[".mozilla"]));
        assert_eq!(candidates(names, ""), s(&["media", "mnt", "Music", "opt"]));
        assert!(candidates(names, "x").is_empty());
    }

    #[test]
    fn completion() {
        assert_eq!(completed("/", "o", &s(&["opt"])), "/opt/");
        assert_eq!(completed("/", "m", &s(&["media", "mnt"])), "/m");
        assert_eq!(completed("/home/", "d", &s(&["Documents", "Downloads"])), "/home/Do");
        assert_eq!(completed("/", "Mu", &s(&["music", "musik"])), "/musi", "spelled as the folders are");
        assert_eq!(completed("/", "x", &[]), "/x");
        assert_eq!(common_prefix(&s(&["café-a", "café-b"])), "café-");
    }
}

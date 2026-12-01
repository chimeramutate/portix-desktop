//! The line diff shown before an edited copy is uploaded, in the Flutter
//! app's format: changed lines with 2 lines of context, `···` between
//! hunks, at most 120 lines.

const CONTEXT: usize = 2;
const MAX_LINES: usize = 120;
/// Above this many line pairs the LCS table is too big; lines are paired by position instead.
const MAX_CELLS: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Same,
    Added,
    Removed,
    /// `···` between hunks, or a message in place of a diff.
    Note,
}

#[derive(Debug, PartialEq)]
pub struct TextDiff {
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<(Kind, String)>,
}

fn note(text: &str) -> TextDiff {
    TextDiff { added: 0, removed: 0, lines: vec![(Kind::Note, text.into())] }
}

/// The file's text, or None when it is binary or not UTF-8.
pub fn as_text(bytes: Vec<u8>) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Every line of `before` and `after`, kept, removed or added, in order.
fn edit_script<'a>(before: &[&'a str], after: &[&'a str]) -> Vec<(Kind, &'a str)> {
    let (n, m) = (before.len(), after.len());
    if n.saturating_mul(m) > MAX_CELLS {
        // ponytail: positional pairing for huge files, as the Flutter app always does.
        return (0..n.max(m))
            .flat_map(|i| match (before.get(i), after.get(i)) {
                (Some(a), Some(b)) if a == b => vec![(Kind::Same, *a)],
                (a, b) => a.map(|a| (Kind::Removed, *a)).into_iter().chain(b.map(|b| (Kind::Added, *b))).collect(),
            })
            .collect();
    }
    // lcs[i][j]: longest common subsequence of before[i..] and after[j..].
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if before[i] == after[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::with_capacity(n.max(m)));
    while i < n || j < m {
        if i < n && j < m && before[i] == after[j] {
            out.push((Kind::Same, before[i]));
            (i, j) = (i + 1, j + 1);
        } else if i < n && (j == m || lcs[i + 1][j] >= lcs[i][j + 1]) {
            // Removals before additions, so a changed line reads old then new.
            out.push((Kind::Removed, before[i]));
            i += 1;
        } else {
            out.push((Kind::Added, after[j]));
            j += 1;
        }
    }
    out
}

/// None on either side means binary or unreadable.
pub fn diff(before: Option<&str>, after: Option<&str>) -> TextDiff {
    let (Some(before), Some(after)) = (before, after) else {
        return note("Binary or non-text diff preview is not available.");
    };
    let (b, a): (Vec<&str>, Vec<&str>) = (before.split('\n').collect(), after.split('\n').collect());
    let script = edit_script(&b, &a);
    let changed: Vec<usize> = (0..script.len()).filter(|&i| script[i].0 != Kind::Same).collect();
    if changed.is_empty() {
        return note("No textual diff detected.");
    }
    let shown = |i: usize| changed.iter().any(|&c| i + CONTEXT >= c && i <= c + CONTEXT);
    let mut out = TextDiff { added: 0, removed: 0, lines: Vec::new() };
    let mut last: Option<usize> = None;
    for (i, (kind, text)) in script.iter().enumerate().filter(|(i, _)| shown(*i)) {
        match kind {
            Kind::Added => out.added += 1,
            Kind::Removed => out.removed += 1,
            _ => {}
        }
        if out.lines.len() >= MAX_LINES {
            continue;
        }
        if last.is_some_and(|l| i > l + 1) {
            out.lines.push((Kind::Note, "\u{b7}\u{b7}\u{b7}".into()));
        }
        last = Some(i);
        out.lines.push((*kind, (*text).into()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(d: &TextDiff) -> Vec<(Kind, &str)> {
        d.lines.iter().map(|(k, t)| (*k, t.as_str())).collect()
    }

    #[test]
    fn an_inserted_line_is_one_addition() {
        let d = diff(Some("a\nb\nc\nd\ne\nf"), Some("a\nb\nc\nNEW\nd\ne\nf"));
        assert_eq!((d.added, d.removed), (1, 0));
        assert_eq!(
            kinds(&d),
            [(Kind::Same, "b"), (Kind::Same, "c"), (Kind::Added, "NEW"), (Kind::Same, "d"), (Kind::Same, "e")]
        );
    }

    #[test]
    fn a_changed_line_is_removed_then_added() {
        let d = diff(Some("port: 8080\nlog: info"), Some("port: 9090\nlog: info"));
        assert_eq!((d.added, d.removed), (1, 1));
        assert_eq!(kinds(&d), [(Kind::Removed, "port: 8080"), (Kind::Added, "port: 9090"), (Kind::Same, "log: info")]);
    }

    #[test]
    fn far_apart_changes_are_split_by_dots() {
        let before: Vec<String> = (0..20).map(|i| format!("l{i}")).collect();
        let mut after = before.clone();
        after[1] = "X".into();
        after[18] = "Y".into();
        let d = diff(Some(&before.join("\n")), Some(&after.join("\n")));
        assert!(d.lines.contains(&(Kind::Note, "\u{b7}\u{b7}\u{b7}".into())));
        assert_eq!((d.added, d.removed), (2, 2));
    }

    #[test]
    fn same_text_and_binary_give_messages() {
        assert_eq!(diff(Some("x"), Some("x")).lines, [(Kind::Note, "No textual diff detected.".into())]);
        assert_eq!(diff(None, Some("x")).lines[0].1, "Binary or non-text diff preview is not available.");
        assert_eq!(as_text(vec![b'a', 0]), None);
        assert_eq!(as_text(b"ok".to_vec()).as_deref(), Some("ok"));
    }

    #[test]
    fn preview_is_capped_but_counts_are_not() {
        let after: Vec<String> = (0..300).map(|i| format!("n{i}")).collect();
        let d = diff(Some(""), Some(&after.join("\n")));
        assert_eq!(d.lines.len(), MAX_LINES);
        assert_eq!(d.added, 300);
    }
}

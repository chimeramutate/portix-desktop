//! Finding text in what an extension shows: matches in a log, for the find
//! bar, and which table rows a search keeps. Case is ignored for ASCII.

use std::ops::Range;

/// Most matches a find bar counts.
pub const MAX_MATCHES: usize = 10_000;

/// Where `query` occurs in `text`: (line, byte range in that line), in order.
pub fn find_in(text: &str, query: &str) -> Vec<(usize, Range<usize>)> {
    if query.is_empty() {
        return Vec::new();
    }
    // ASCII lowercasing keeps byte offsets, so the ranges fit the original line.
    let q = query.to_ascii_lowercase();
    text.lines()
        .enumerate()
        .flat_map(|(ix, line)| line.to_ascii_lowercase().match_indices(&q).map(|(at, _)| (ix, at..at + q.len())).collect::<Vec<_>>())
        .take(MAX_MATCHES)
        .collect()
}

/// Whether a row has `query` in any cell.
pub fn row_shown(cells: &[String], query: &str) -> bool {
    let q = query.trim().to_ascii_lowercase();
    q.is_empty() || cells.iter().any(|c| c.to_ascii_lowercase().contains(&q))
}

/// The match after (or before) `current`, wrapping around.
pub fn step(current: usize, count: usize, forward: bool) -> usize {
    match (count, forward) {
        (0, _) => 0,
        (n, true) => (current + 1) % n,
        (n, false) => (current + n - 1) % n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_match_ignoring_case() {
        let log = "GET /health 200\nERROR db timeout\nretry: Timeout again, timeout\n";
        assert_eq!(find_in(log, "timeout"), [(1, 9..16), (2, 7..14), (2, 22..29)]);
        assert!(find_in(log, "").is_empty());
        assert!(find_in(log, "nothing").is_empty());
        // Byte ranges stay on the original line with non-ASCII text before them.
        let m = find_in("café ERROR", "error");
        assert_eq!(&"café ERROR"[m[0].1.clone()], "ERROR");
        assert_eq!(find_in(&"a\n".repeat(MAX_MATCHES + 5), "a").len(), MAX_MATCHES);
    }

    #[test]
    fn search_keeps_rows_with_the_text() {
        let row = ["web-7f9c".to_string(), "CrashLoopBackOff".to_string()];
        assert!(row_shown(&row, "crash") && row_shown(&row, " WEB ") && row_shown(&row, ""));
        assert!(!row_shown(&row, "api"));
    }

    #[test]
    fn next_and_previous_wrap() {
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(0, 0, true), 0);
    }
}

//! Finding text in what an extension shows: matches in a log, for the find
//! bar, and which table rows a search keeps. Case is ignored for ASCII.

use std::ops::Range;

/// Most matches a find bar counts.
pub const MAX_MATCHES: usize = 10_000;

/// A find bar's query, as the log search reads it: words that must all be
/// in a line, any case; `-word` must not be; `"two words"` is one.
#[derive(Default)]
pub struct Query {
    want: Vec<String>,
    not: Vec<String>,
}

impl Query {
    pub fn parse(query: &str) -> Query {
        let mut q = Query::default();
        let mut rest = query.trim_start();
        while !rest.is_empty() {
            let exclude = rest.len() > 1 && rest.starts_with('-') && !rest[1..].starts_with(char::is_whitespace);
            let word = if exclude { &rest[1..] } else { rest };
            // A quoted phrase ends at its closing quote; any other word at a space.
            let (term, after) = match word.strip_prefix('"').and_then(|w| w.split_once('"')) {
                Some((phrase, after)) => (phrase, after),
                None => word.split_once(char::is_whitespace).unwrap_or((word, "")),
            };
            if !term.is_empty() {
                (if exclude { &mut q.not } else { &mut q.want }).push(term.to_ascii_lowercase());
            }
            rest = after.trim_start();
        }
        q
    }

    pub fn is_empty(&self) -> bool {
        self.want.is_empty() && self.not.is_empty()
    }

    /// Whether a line is one the query asks for.
    pub fn keeps(&self, line: &str) -> bool {
        let l = line.to_ascii_lowercase();
        self.want.iter().all(|w| l.contains(w.as_str())) && !self.not.iter().any(|n| l.contains(n.as_str()))
    }
}

/// Where the words of `query` occur in the lines of `text` it keeps:
/// (line, byte range in that line), in order.
pub fn find_in(text: &str, query: &str) -> Vec<(usize, Range<usize>)> {
    let q = Query::parse(query);
    if q.want.is_empty() {
        return Vec::new();
    }
    // ASCII lowercasing keeps byte offsets, so the ranges fit the original line.
    text.lines()
        .enumerate()
        .filter(|(_, line)| q.keeps(line))
        .flat_map(|(ix, line)| {
            let lower = line.to_ascii_lowercase();
            let mut found: Vec<Range<usize>> = q.want.iter().flat_map(|w| lower.match_indices(w.as_str()).map(|(at, _)| at..at + w.len()).collect::<Vec<_>>()).collect();
            found.sort_by_key(|r| r.start);
            found.into_iter().map(move |r| (ix, r))
        })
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
        // A position past the end (the log got shorter) counts as the last match.
        (n, true) => (current.min(n - 1) + 1) % n,
        (n, false) => (current.min(n - 1) + n - 1) % n,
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
    fn words_must_all_be_there_and_minus_ones_not() {
        let log = "ERROR db timeout\nERROR disk full\nINFO db ok\nERROR db \"retry later\" timeout";
        assert_eq!(find_in(log, "error db").iter().map(|m| m.0).collect::<Vec<_>>(), [0, 0, 3, 3]);
        assert_eq!(find_in(log, "error -timeout").iter().map(|m| m.0).collect::<Vec<_>>(), [1]);
        assert_eq!(find_in(log, "\"db ok\""), [(2, 5..10)]);
        let q = Query::parse("-timeout");
        assert!(q.keeps("INFO db ok") && !q.keeps("db timeout") && !q.is_empty());
        assert!(Query::parse("  ").is_empty() && Query::parse("-").keeps("a - b"), "a lone minus is a word");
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
        assert_eq!(step(19, 9, false), 7, "fewer matches: back from the last");
        assert_eq!(step(19, 9, true), 0);
    }
}

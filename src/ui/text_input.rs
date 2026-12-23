//! A text input, one line or several (`multiline`), adapted from portix-gpui `examples/input.rs`
//! (Apache-2.0, from Zed's gpui). Changes: a `masked` mode for secrets
//! (renders bullets, no copy or cut, content wiped on clear and drop),
//! char boundaries in place of grapheme clusters (no unicode-segmentation
//! dependency), no placeholder, and Portix palette colors.

use std::ops::Range;
use std::rc::Rc;

use portix_ui::{self as ui, gpui};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, LayoutId, MouseButton, MouseDownEvent,
    ContentMask, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine, Style, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, anchored, deferred, div, fill, point, prelude::*, px, rgb, size, Edges, Position,
};

actions!(
    text_input,
    [Backspace, Delete, Left, Right, SelectLeft, SelectRight, SelectAll, Home, End, ShowCharacterPalette, Paste, Cut, Copy, Newline, LineUp, LineDown, SuggestOpen, SuggestUp, SuggestDown, SuggestAccept, SuggestClose, Indent, Outdent, ToggleComment]
);

const BULLET: char = '•';
const LINE: f32 = 20.;
/// A multiline input is this many lines tall, at least and at most; more scroll.
const MIN_LINES: usize = 5;
const MAX_LINES: usize = 12;

/// No Debug: a masked input holds a secret. Put it in a flex column (as
/// `field` does): a plain block around it can be measured to its empty
/// content on a page with wrapping text, and the input shrinks to a sliver.
pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    masked: bool,
    /// A masked input with an eye: whether it is showing the text now. None, no eye.
    shown: Option<bool>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// Each line as drawn, with the offset it starts at in the display text.
    /// Each row: where it starts, its text, and how far in it is drawn.
    last_layout: Option<Vec<(usize, ShapedLine, Pixels)>>,
    last_bounds: Option<Bounds<Pixels>>,
    /// A multiline box's first row in view, as the wheel or the cursor left
    /// it; the cursor where it was when last drawn, and how many rows show.
    scroll_row: usize,
    cursor_seen: Option<usize>,
    rows_shown: usize,
    /// Wheel movement not yet a whole row.
    wheel_rest: f32,
    /// Goes up with every change to the content; the bracket guides found for it.
    revision: u64,
    guides: (u64, Rc<Vec<(usize, usize, usize)>>),
    /// A code box that does not wrap: how far its text is slid left, and the most it can be.
    scroll_x: Pixels,
    max_scroll_x: Pixels,
    multiline: bool,
    /// Long lines go on below instead of sliding sideways.
    wrap: bool,
    /// Drawn as code: a fixed-width font, line numbers, the cursor's line lit.
    code: bool,
    /// With `multiline`: the most lines it grows to before it scrolls.
    max_lines: usize,
    /// With `multiline`: takes the height its parent leaves, rather than growing with its lines.
    fill: bool,
    /// No border or background: a box around it draws them.
    bare: bool,
    /// A single line 28 tall in 13 px text, for a compact view.
    pub dense: bool,
    is_selecting: bool,
    /// The characters typing or pasting may add; the rest are dropped.
    allow: fn(char) -> bool,
    /// Set, `{{name}}` is marked: in the accent when named here, red when not.
    variables: Option<Rc<Variables>>,
    /// The `{{name}}` under the pointer, its value, and where the pointer is.
    hover: Option<(String, Option<String>, Point<Pixels>)>,
    /// Saves an edited value: (name, value). Set, a known variable's value can be edited in its card.
    edit: Option<EditVariable>,
    /// The card's text box, and what closes the card when it loses the focus.
    editor: Option<(Entity<TextInput>, gpui::Subscription)>,
    /// The pointer is over the text box, or over its variable's card: either keeps the card open.
    over_input: bool,
    over_card: bool,
    /// The `{{name}}` list is open, with this row picked.
    suggest: Option<usize>,
    suggest_scroll: gpui::ScrollHandle,
}

/// A variable: its name, its value, and where it lives.
pub type Var = (String, String, String);

/// Saves a variable's value edited in its card: (name, value).
pub type EditVariable = Rc<dyn Fn(String, String, &mut App)>;

/// What `{{name}}` is checked against: name, value and where it lives, such
/// as Collection; `scope` is where a name with no value would go.
#[derive(PartialEq)]
pub struct Variables {
    pub values: Vec<Var>,
    pub scope: String,
}

/// The part of a `{{name` the cursor at `at` is typing: where the name starts, and what is typed of it.
fn typing_variable(text: &str, at: usize) -> Option<(usize, &str)> {
    let open = text[..at].rfind("{{")? + 2;
    let typed = &text[open..at];
    (!typed.contains(['}', '{', '\n', ' '])).then_some((open, typed))
}

/// The names `typed` matches, those it starts first, as Postman lists them.
fn suggestions<'a>(vars: &'a Variables, typed: &str) -> Vec<&'a Var> {
    let typed = typed.to_lowercase();
    let mut found: Vec<_> = vars.values.iter().filter(|(k, ..)| k.to_lowercase().contains(&typed)).collect();
    // The user's own before generated ones such as `$guid`.
    found.sort_by_key(|(k, ..)| (!k.to_lowercase().starts_with(&typed), k.starts_with('$'), k.to_lowercase()));
    found
}

/// Each `{{name}}` in `text`: its range and the name, trimmed.
fn variable_spans(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("{{").map(|i| from + i) {
        let Some(close) = text[open + 2..].find("}}").map(|i| open + 2 + i) else { break };
        let name = &text[open + 2..close];
        if name.contains(['{', '\n']) {
            from = open + 1;
            continue;
        }
        spans.push((open..close + 2, name.trim()));
        from = close + 2;
    }
    spans
}

/// The colour of each common token in JSON and source snippets, as byte ranges
/// (matching `TextRun` and the editor's shaped text). Shared by the code input
/// and the extension viewers.
pub(crate) fn code_tokens(text: &str, p: &ui::Palette) -> Vec<(Range<usize>, u32)> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let color = match bytes[i] {
            b'"' | b'\'' | b'`' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' { i = (i + 2).min(bytes.len()); }
                    else if bytes[i] == quote { i += 1; break; }
                    else { i += 1; }
                }
                let mut after = i;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() { after += 1; }
                if quote == b'"' && bytes.get(after) == Some(&b':') { p.green } else { p.cyan }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                p.muted
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = text[i + 2..].find("*/").map_or(bytes.len(), |n| i + 2 + n + 2);
                p.muted
            }
            b'0'..=b'9' | b'-' if bytes[i].is_ascii_digit() || (bytes[i] == b'-' && bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit())) => {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'+' | b'-' | b'_')) { i += 1; }
                p.amber
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' => {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'$')) { i += 1; }
                match &text[start..i] {
                    "true" | "false" | "null" | "undefined" | "None" | "Some" => p.amber,
                    "fn" | "let" | "mut" | "const" | "var" | "function" | "return" | "if" | "else" | "match" | "pub" | "use" | "struct" | "async" | "await" | "new" | "throw" | "class" | "import" | "from" | "as" => p.accent,
                    _ => continue,
                }
            }
            _ => { i += 1; continue; }
        };
        tokens.push((start..i, color));
    }
    tokens
}

/// `code_tokens` as text runs over `base`.
fn syntax_runs(text: &str, base: TextRun, p: &ui::Palette) -> Vec<TextRun> {
    let tokens = code_tokens(text, p);
    let mut runs = Vec::with_capacity(tokens.len() * 2 + 1);
    let mut at = 0;
    for (range, color) in tokens {
        if range.start > at { runs.push(TextRun { len: range.start - at, ..base.clone() }); }
        runs.push(TextRun { len: range.len(), color: rgb(color).into(), ..base.clone() });
        at = range.end;
    }
    if at < text.len() { runs.push(TextRun { len: text.len() - at, ..base }); }
    runs.into_iter().filter(|r| r.len > 0).collect()
}

/// What the input shows: one bullet per char when masked.
pub fn display_text(content: &str, masked: bool) -> String {
    if masked {
        content.chars().map(|_| BULLET).collect()
    } else {
        content.to_owned()
    }
}

/// A byte offset into `content` as a byte offset into its display text.
/// A bad offset is clamped to a char boundary, so rendering never panics.
fn to_display(content: &str, masked: bool, offset: usize) -> usize {
    let mut offset = offset.min(content.len());
    while !content.is_char_boundary(offset) {
        offset -= 1;
    }
    if masked {
        content[..offset].chars().count() * BULLET.len_utf8()
    } else {
        offset
    }
}

/// A byte offset into the display text as a byte offset into `content`.
fn from_display(content: &str, masked: bool, ix: usize) -> usize {
    if masked {
        content.char_indices().nth(ix / BULLET.len_utf8()).map_or(content.len(), |(i, _)| i)
    } else {
        ix
    }
}

/// The selection after the IME replaced `range` with `new_text`. `sel_utf16` is
/// relative to `new_text`; the result is clamped inside it.
fn marked_selection(range: &Range<usize>, new_text: &str, sel_utf16: Option<Range<usize>>) -> Range<usize> {
    let byte = |utf16: usize| {
        let mut count = 0;
        new_text.char_indices().find_map(|(i, c)| {
            let hit = (count >= utf16).then_some(i);
            count += c.len_utf16();
            hit
        })
        .unwrap_or(new_text.len())
    };
    let end = range.start + new_text.len();
    sel_utf16.map_or(end..end, |r| range.start + byte(r.start)..range.start + byte(r.end))
}

/// Where the line holding `at` starts.
fn line_start(content: &str, at: usize) -> usize {
    content[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// Where the line holding `at` ends, before its line break.
fn line_end(content: &str, at: usize) -> usize {
    content[at..].find('\n').map_or(content.len(), |i| at + i)
}

/// The offset `column` bytes into the line starting at `start`, or its end,
/// on a char boundary.
fn column_in(content: &str, start: usize, column: usize) -> usize {
    let mut at = (start + column).min(line_end(content, start));
    while !content.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The line a display offset is on, and how far along it.
fn place(lines: &[(usize, ShapedLine, Pixels)], offset: usize) -> (usize, Pixels) {
    let row = lines.iter().rposition(|(start, ..)| *start <= offset).unwrap_or(0);
    lines.get(row).map_or((0, px(0.)), |(start, line, dx)| (row, *dx + line.x_for_index(offset - start)))
}

/// How far a wrapped line's later rows are drawn in: a `step` past its first
/// non-blank char, as an editor does, so they read as one line going on; not
/// at all when that leaves too little room. The indent's length in bytes, and that width.
fn hang(text: &str, width: f32, step: f32, x: impl Fn(usize) -> f32) -> (usize, f32) {
    let lead = text.len() - text.trim_start_matches([' ', '\t']).len();
    let w = x(lead) + step;
    if w * 2. > width { (0, 0.) } else { (lead, w) }
}

/// Where a line of `text` breaks to fit `width`: the start of each row after
/// the first, which are `hang` narrower. `x(i)` is how far along the line byte
/// `i` sits. A row ends after its last space past the line's indent of `lead`
/// bytes, or mid-word when the word would not fit a whole row either.
fn wrap_points(text: &str, width: f32, (lead, hang): (usize, f32), x: impl Fn(usize) -> f32) -> Vec<usize> {
    let bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
    let mut out = Vec::new();
    let mut row = 0;
    let room = |row: usize| if row == 0 { width } else { width - hang };
    while x(text.len()) > x(row) + room(row) {
        let limit = x(row) + room(row);
        let after = bounds.partition_point(|&b| b <= row);
        // At least one char a row, so even a box with no room moves on.
        let fit = bounds[after..].iter().take_while(|&&b| x(b) <= limit).last().copied().unwrap_or(bounds[after]);
        let from = row.max(lead).min(fit);
        // After a space, unless the word after it would not fit a row either: it is cut here then, not left a whole row away.
        let fits = |b: usize| x(text[b..].find(' ').map_or(text.len(), |i| b + i)) - x(b) <= width - hang;
        let at = match text[from..fit].rfind(' ').map(|i| from + i + 1).filter(|&b| b > row && fits(b)) {
            // A run of spaces stays whole at the row's end, unseen, so the next row starts at a word.
            Some(b) => b + text[b..].len() - text[b..].trim_start_matches(' ').len(),
            None => fit,
        };
        if at >= text.len() {
            break;
        }
        out.push(at);
        row = at;
    }
    out
}

/// The line number each row shows: rows a wrapped line goes on in show none.
fn numbers(shown: &str, starts: &[usize]) -> Vec<Option<usize>> {
    let mut n = 0;
    starts.iter().map(|&s| (s == 0 || shown.as_bytes().get(s - 1) == Some(&b'\n')).then(|| { n += 1; n })).collect()
}

/// The closer for an opening bracket or quote.
fn closer(open: char) -> Option<char> {
    match open {
        '{' => Some('}'),
        '[' => Some(']'),
        '(' => Some(')'),
        '"' | '\'' | '`' => Some(open),
        _ => None,
    }
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Typing `typed` over `sel` in a code box: a bracket or quote gets its pair,
/// a selection is wrapped, and a closer already after the cursor is stepped
/// over. The range to replace, its new text and the selection after; None
/// types it as is.
fn auto_pair(text: &str, sel: Range<usize>, typed: &str) -> Option<(Range<usize>, String, Range<usize>)> {
    let mut chars = typed.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return None };
    let (before, after) = (text[..sel.start].chars().next_back(), text[sel.end..].chars().next());
    let step = sel.end + c.len_utf8();
    if sel.is_empty() && after == Some(c) && matches!(c, '}' | ']' | ')' | '"' | '\'' | '`') {
        return Some((sel.clone(), String::new(), step..step));
    }
    let close = closer(c)?;
    if !sel.is_empty() {
        let inner = &text[sel.clone()];
        let start = sel.start + c.len_utf8();
        return Some((sel.clone(), format!("{c}{inner}{close}"), start..start + inner.len()));
    }
    // Not before a word, and a quote not after one or after a backslash.
    if is_word(after) || (c == close && (is_word(before) || before == Some('\\'))) {
        return None;
    }
    Some((sel.clone(), format!("{c}{close}"), step..step))
}

/// Backspace at `at` between an empty pair such as `{|}`: the range of both.
fn pair_backspace(text: &str, at: usize) -> Option<Range<usize>> {
    let open = text[..at].chars().next_back()?;
    let close = text[at..].chars().next()?;
    (closer(open) == Some(close)).then(|| at - open.len_utf8()..at + close.len_utf8())
}

/// Enter at `at` in a code box: a new line at the line's indent, 2 more after
/// `{` or `[`, and between `{|}` or `[|]` the closer on a line of its own.
/// The text that goes in, and how far into it the cursor goes.
fn pair_newline(text: &str, at: usize) -> (String, usize) {
    let start = line_start(text, at);
    let indent: String = text[start..at].chars().take_while(|&c| c == ' ' || c == '\t').collect();
    let before = text[start..at].trim_end_matches([' ', '\t']).chars().next_back();
    let open = matches!(before, Some('{' | '['));
    let line = format!("\n{indent}{}", if open { "  " } else { "" });
    let caret = line.len();
    let closes = open && matches!((before, text[at..].chars().next()), (Some('{'), Some('}')) | (Some('['), Some(']')));
    (if closes { format!("{line}\n{indent}") } else { line }, caret)
}

/// The lines `sel` touches, whole: from the start of its first to the end of
/// its last; a selection ending at a line's start leaves that line out.
fn line_span(text: &str, sel: &Range<usize>) -> Range<usize> {
    let end = if sel.end > sel.start && text[..sel.end].ends_with('\n') { sel.end - 1 } else { sel.end };
    line_start(text, sel.start)..line_end(text, end)
}

/// Tab in a code box: 2 spaces at the caret (over a selection on one line),
/// or 2 more at the start of each line a selection crosses, empty ones aside.
/// The range to replace, its new text and the selection after.
fn indent(text: &str, sel: Range<usize>) -> (Range<usize>, String, Range<usize>) {
    if !text[sel.clone()].contains('\n') {
        let at = sel.start + 2;
        return (sel, "  ".into(), at..at);
    }
    let span = line_span(text, &sel);
    let lines: Vec<String> = text[span.clone()].split('\n').map(|l| if l.is_empty() { String::new() } else { format!("  {l}") }).collect();
    let new = lines.join("\n");
    let to = span.start..span.start + new.len();
    (span, new, to)
}

/// Shift+Tab in a code box: up to 2 leading spaces, or one tab, off each line
/// the selection touches. None when none of them is indented.
fn outdent(text: &str, sel: Range<usize>) -> Option<(Range<usize>, String, Range<usize>)> {
    let span = line_span(text, &sel);
    let cut = |l: &str| if l.starts_with('\t') { 1 } else { l.len() - l.trim_start_matches(' ').len().max(l.len().saturating_sub(2)) };
    let lines: Vec<&str> = text[span.clone()].split('\n').collect();
    if lines.iter().all(|l| cut(l) == 0) {
        return None;
    }
    let new = lines.iter().map(|l| &l[cut(l)..]).collect::<Vec<_>>().join("\n");
    let after = if sel.is_empty() {
        let at = span.start + (sel.start - span.start).saturating_sub(cut(lines[0]));
        at..at
    } else {
        span.start..span.start + new.len()
    };
    Some((span, new, after))
}

/// Cmd+/ in a code box: `//` off every non-empty line the selection touches
/// when all of them start with one (and the space after it), else `// ` on
/// each at their smallest indent. The selection stays on the same text. None
/// when there is no line to change.
fn toggle_comment(text: &str, sel: Range<usize>) -> Option<(Range<usize>, String, Range<usize>)> {
    let span = line_span(text, &sel);
    let lines: Vec<&str> = text[span.clone()].split('\n').collect();
    let indent = |l: &str| l.len() - l.trim_start_matches([' ', '\t']).len();
    let full: Vec<&str> = lines.iter().copied().filter(|l| !l.trim().is_empty()).collect();
    let remove = !full.is_empty() && full.iter().all(|l| l[indent(l)..].starts_with("//"));
    let col = full.iter().map(|l| indent(l)).min().unwrap_or(0);
    // Each change: where, in the old text, how much went and how much came.
    let (mut new, mut edits, mut at) = (String::new(), Vec::new(), span.start);
    for (i, l) in lines.iter().enumerate() {
        if i > 0 {
            new.push('\n');
        }
        if l.trim().is_empty() {
            new.push_str(l);
        } else if remove {
            let p = indent(l);
            let n = if l[p + 2..].starts_with(' ') { 3 } else { 2 };
            new.push_str(&l[..p]);
            new.push_str(&l[p + n..]);
            edits.push((at + p, n, 0));
        } else {
            new.push_str(&l[..col]);
            new.push_str("// ");
            new.push_str(&l[col..]);
            edits.push((at + col, 0, 3));
        }
        at += l.len() + 1;
    }
    if edits.is_empty() {
        return None;
    }
    let map = |o: usize| {
        edits.iter().fold(o, |acc, &(p, gone, came)| {
            if o >= p + gone { acc + came - gone } else if o > p { acc - (o - p) } else { acc }
        })
    };
    let after = map(sel.start)..map(sel.end);
    Some((span, new, after))
}

/// Each `{…}` and `[…]` that closes on a later line than it opens: the line it
/// opens on, the line it closes on, and the opening line's indent in bytes.
/// Brackets in strings and comments are left out; a quote other than a
/// backtick ends at the line's end, so a stray one cannot hide the rest.
pub(crate) fn bracket_pairs(text: &str) -> Vec<(usize, usize, usize)> {
    let bytes = text.as_bytes();
    let (mut pairs, mut open, mut line, mut line_at, mut i) = (Vec::new(), Vec::new(), 0, 0, 0);
    let indent = |at: usize| text[at..].len() - text[at..].trim_start_matches([' ', '\t']).len();
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                line += 1;
                line_at = i + 1;
            }
            q @ (b'"' | b'\'' | b'`') => {
                i += 1;
                while i < bytes.len() && bytes[i] != q && (q == b'`' || bytes[i] != b'\n') {
                    if bytes[i] == b'\n' {
                        line += 1;
                        line_at = i + 1;
                    }
                    i += if bytes[i] == b'\\' && bytes.get(i + 1).is_some_and(|&b| b != b'\n') { 2 } else { 1 };
                }
                if bytes.get(i) == Some(&b'\n') {
                    continue;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = text[i + 2..].find("*/").map_or(bytes.len(), |n| i + 2 + n + 2);
                for (n, _) in text[i..end].match_indices('\n') {
                    line += 1;
                    line_at = i + n + 1;
                }
                i = end;
                continue;
            }
            b'{' | b'[' => open.push((bytes[i], line, indent(line_at))),
            c @ (b'}' | b']') => {
                if let Some(&(o, from, ind)) = open.last()
                    && (o, c) != (b'{', b']') && (o, c) != (b'[', b'}')
                {
                    open.pop();
                    if line > from {
                        pairs.push((from, line, ind));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    pairs
}

/// For rows tokenised one at a time: where each row that starts inside a
/// `/* … */` opened on a row above leaves it (past its `*/`, or the row's end).
/// None for a row that starts outside one. Strings end with their row, as
/// `code_tokens` sees a row.
pub(crate) fn block_comment_rows<'a>(rows: impl Iterator<Item = &'a str>) -> Vec<Option<usize>> {
    let mut open = false;
    rows.map(|row| {
        if !open {
            open = ends_in_block(row);
            return None;
        }
        let end = row.find("*/").map(|n| n + 2);
        // Still open past a row with no `*/`; closed, the rest may open another.
        open = end.is_none_or(|end| ends_in_block(&row[end..]));
        Some(end.unwrap_or(row.len()))
    })
    .collect()
}

/// Whether `row` ends inside a `/*` it opens, strings and `//` aside.
fn ends_in_block(row: &str) -> bool {
    let bytes = row.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            q @ (b'"' | b'\'' | b'`') => {
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => return false,
            b'/' if bytes.get(i + 1) == Some(&b'*') => match row[i + 2..].find("*/") {
                Some(n) => i += 2 + n + 1,
                None => return true,
            },
            _ => {}
        }
        i += 1;
    }
    false
}

/// Bigger than this, a code box draws no bracket guides.
// ponytail: guides skipped past 200 KB; a scan per edit, incremental if large bodies need them.
pub(crate) const GUIDES_MAX: usize = 200 * 1024;

/// Room left of the text for line numbers, in a code box.
pub(crate) const GUTTER: f32 = 36.;

/// Zeroes the whole buffer, spare capacity included, then empties it.
fn wipe(s: &mut String) {
    // SAFETY: zero bytes are valid UTF-8, and `clear` follows at once.
    let v = unsafe { s.as_mut_vec() };
    let ptr = v.as_mut_ptr();
    for i in 0..v.capacity() {
        // SAFETY: `i` is within the allocation. Volatile, so the stores survive
        // even when the buffer is freed right after (drop, grow in `splice`).
        unsafe { std::ptr::write_volatile(ptr.add(i), 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    v.clear();
}

/// Replaces `range` in place. Growing past capacity moves to a larger buffer
/// and wipes the old one, so no stale copy of the content is left in freed memory.
fn splice(s: &mut String, range: Range<usize>, new_text: &str) {
    let needed = s.len() - range.len() + new_text.len();
    if needed > s.capacity() {
        let mut grown = String::with_capacity(needed.max(s.capacity() * 2).max(64));
        grown.push_str(s);
        wipe(s);
        *s = grown;
    }
    s.replace_range(range, new_text);
}

/// Swaps the whole content for `text`, wiping the old buffer first.
fn replace(content: &mut String, text: &str) {
    wipe(content);
    content.push_str(text);
}

impl TextInput {
    pub fn new(masked: bool, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: String::new(),
            masked,
            shown: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_row: 0,
            cursor_seen: None,
            rows_shown: 0,
            wheel_rest: 0.,
            revision: 0,
            guides: (u64::MAX, Rc::default()),
            scroll_x: px(0.),
            max_scroll_x: px(0.),
            is_selecting: false,
            allow: |c| !c.is_control(),
            multiline: false,
            wrap: false,
            code: false,
            max_lines: MAX_LINES,
            fill: false,
            bare: false,
            dense: false,
            variables: None,
            hover: None,
            edit: None,
            editor: None,
            over_input: false,
            over_card: false,
            suggest: None,
            suggest_scroll: gpui::ScrollHandle::new(),
        }
    }

    /// Lets a variable's card edit its value, saved with `edit(name, value)`.
    pub fn on_edit_variable(&mut self, edit: Option<EditVariable>) {
        self.edit = edit;
    }

    fn editing(&self, window: &Window, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|(e, _)| e.read(cx).focus_handle.is_focused(window))
    }

    /// Closes the card a moment from now, unless the pointer has come back to it or its box is being typed in.
    fn close_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.over_input && !this.over_card && !this.editing(window, cx) {
                    this.close_card(false, cx);
                }
            });
        })
        .detach();
    }

    /// Closes the card; with `save`, an edited value is sent first.
    fn close_card(&mut self, save: bool, cx: &mut Context<Self>) {
        let hover = self.hover.take();
        if let (Some((name, value, _)), Some((editor, _))) = (hover, self.editor.take()) {
            let text = editor.read(cx).text();
            if let Some(edit) = self.edit.clone().filter(|_| save && Some(&text) != value.as_ref()) {
                cx.defer(move |cx| edit(name, text, cx));
            }
        }
        self.over_card = false;
        cx.notify();
    }

    /// Marks `{{name}}` against `variables`; None marks nothing.
    pub fn set_variables(&mut self, variables: Option<Variables>, cx: &mut Context<Self>) {
        if self.variables.as_deref() != variables.as_ref() {
            self.variables = variables.map(Rc::new);
            cx.notify();
        }
    }

    /// Several lines: Enter starts a new one, and the box grows to [`MAX_LINES`].
    pub fn multiline(mut self, on: bool) -> Self {
        self.multiline = on && !self.masked;
        self
    }

    /// Masked, an eye at the right shows and hides the text.
    pub fn revealable(mut self, on: bool) -> Self {
        self.shown = (on && self.hidden()).then_some(false);
        self
    }

    /// Masks the text or stops masking it, as `new` and `revealable` set it;
    /// newly masked, it shows as bullets until its eye is clicked.
    pub fn set_masked(&mut self, masked: bool, reveal: bool, cx: &mut Context<Self>) {
        if self.masked != masked {
            self.masked = masked;
            self.shown = (masked && reveal).then_some(false);
            cx.notify();
        }
    }

    /// Drawn as bullets: masked, and not shown by its eye.
    fn hidden(&self) -> bool {
        self.masked && self.shown != Some(true)
    }

    /// With `multiline`: a line wider than the box goes on below.
    pub fn wrap(mut self, on: bool) -> Self {
        self.wrap = on;
        self
    }

    /// With `multiline`: a fixed-width font, line numbers and the cursor's line lit.
    pub fn code(mut self, on: bool) -> Self {
        self.code = on;
        self
    }

    /// With `multiline`: grows to `n` lines before it scrolls; 0 keeps [`MAX_LINES`].
    pub fn max_lines(mut self, n: usize) -> Self {
        if n > 0 {
            self.max_lines = n.max(MIN_LINES);
        }
        self
    }

    /// With `multiline`: takes the height its parent leaves, at least [`MIN_LINES`], and scrolls within it.
    pub fn fill(mut self, on: bool) -> Self {
        self.fill = on;
        self
    }

    /// No border or background of its own, for a field inside a box that draws them.
    pub fn bare(mut self, on: bool) -> Self {
        self.bare = on;
        self
    }

    /// Only `allow`ed characters go in, control characters never.
    pub fn allow_only(&mut self, allow: fn(char) -> bool) {
        self.allow = allow;
    }

    /// The rows it shows: its lines, or once drawn wrapped, the rows they make.
    fn rows(&self) -> usize {
        match &self.last_layout {
            Some(lines) if self.wrap => lines.len(),
            _ => self.content.split('\n').count(),
        }
    }

    pub fn text(&self) -> String {
        self.content.clone()
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    /// Replaces the content and puts the cursor at the end.
    pub fn set_text(&mut self, text: &str) {
        replace(&mut self.content, text);
        self.revision += 1;
        self.selected_range = text.len()..text.len();
        self.selection_reversed = false;
        self.scroll_x = px(0.);
        self.marked_range = None;
        self.last_layout = None;
        self.last_bounds = None;
        self.is_selecting = false;
    }

    /// Puts the cursor at the start, so the first lines are the ones in view.
    pub fn move_to_start(&mut self) {
        self.selected_range = 0..0;
        self.selection_reversed = false;
    }

    /// Selects the whole content, so typing replaces it.
    pub fn select_everything(&mut self) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
    }

    pub fn clear(&mut self) {
        wipe(&mut self.content);
        self.revision += 1;
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.last_bounds = None;
        self.is_selecting = false;
    }
}

impl Drop for TextInput {
    fn drop(&mut self) {
        wipe(&mut self.content);
    }
}

impl TextInput {
    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_start(&self.content, self.cursor_offset()), cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_end(&self.content, self.cursor_offset()), cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return;
        }
        let at = self.cursor_offset();
        match Some(pair_newline(&self.content, at)).filter(|_| self.pairs() && self.selected_range.is_empty()) {
            Some((text, caret)) => {
                self.replace_text_in_range(None, &text, window, cx);
                // From the end of what went in, so the caret stays in the text whatever was dropped.
                let caret = self.selected_range.end.saturating_sub(text.len() - caret).max(at);
                self.selected_range = caret..caret;
            }
            None => self.replace_text_in_range(None, "\n", window, cx),
        }
    }

    fn indent(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        let edit = indent(&self.content, self.selected_range.clone());
        self.put_edit(edit, window, cx);
    }

    fn outdent(&mut self, _: &Outdent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = outdent(&self.content, self.selected_range.clone()) {
            self.put_edit(edit, window, cx);
        }
    }

    fn toggle_comment(&mut self, _: &ToggleComment, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = toggle_comment(&self.content, self.selected_range.clone()) {
            self.put_edit(edit, window, cx);
        }
    }

    /// Replaces a range with text and selects as asked: the range given, so nothing is paired.
    fn put_edit(&mut self, (range, text, after): (Range<usize>, String, Range<usize>), window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(Some(self.range_to_utf16(&range)), &text, window, cx);
        self.selected_range = after;
        self.selection_reversed = false;
    }

    /// Brackets and quotes typed come in pairs: only in a code box.
    fn pairs(&self) -> bool {
        self.code && self.multiline && !self.masked
    }

    /// The offset on the row `by` rows from the cursor's, as near below or above it as that row allows.
    fn row_beside(&self, by: isize) -> Option<usize> {
        let lines = self.last_layout.as_ref()?;
        let (row, x) = place(lines, self.cursor_offset());
        let (start, line, dx) = lines.get(row.checked_add_signed(by)?)?;
        // A row's own end, not the start of the next row it runs into.
        let end = lines.get(row.checked_add_signed(by)? + 1).map_or(usize::MAX, |(next, ..)| next - 1);
        let mut at = (start + line.closest_index_for_x(x - *dx)).min(end.max(*start)).min(self.content.len());
        while !self.content.is_char_boundary(at) {
            at -= 1;
        }
        Some(at)
    }

    fn line_up(&mut self, _: &LineUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.wrap {
            return self.move_to(self.row_beside(-1).unwrap_or(0), cx);
        }
        let at = self.cursor_offset();
        let start = line_start(&self.content, at);
        if start == 0 {
            return self.move_to(0, cx);
        }
        let above = line_start(&self.content, start - 1);
        self.move_to(column_in(&self.content, above, at - start), cx);
    }

    fn line_down(&mut self, _: &LineDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.wrap {
            return self.move_to(self.row_beside(1).unwrap_or(self.content.len()), cx);
        }
        let at = self.cursor_offset();
        let end = line_end(&self.content, at);
        if end == self.content.len() {
            return self.move_to(end, cx);
        }
        self.move_to(column_in(&self.content, end + 1, at - line_start(&self.content, at)), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let pair = pair_backspace(&self.content, self.cursor_offset()).filter(|_| self.pairs() && self.selected_range.is_empty());
        if let Some(both) = pair {
            self.selected_range = both;
        } else if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    /// The wheel over a multiline box moves its rows, and a code box that does
    /// not wrap sideways too; at either end it goes on to the page.
    fn on_scroll_wheel(&mut self, event: &gpui::ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(LINE));
        // Shift turns a mouse wheel sideways, where the system has not already.
        let (dx, dy) = if event.modifiers.shift && delta.x == px(0.) && self.max_scroll_x > px(0.) { (delta.y, px(0.)) } else { (delta.x, delta.y) };
        let mut used = false;
        if dx != px(0.) && self.max_scroll_x > px(0.) {
            let to = (self.scroll_x - dx).clamp(px(0.), self.max_scroll_x);
            used = to != self.scroll_x;
            self.scroll_x = to;
        }
        let total = self.last_layout.as_ref().map_or(0, Vec::len);
        let last = total.saturating_sub(self.rows_shown);
        if last > 0 {
            let rows = self.wheel_rest - f32::from(dy) / LINE;
            let whole = rows.trunc();
            let to = (self.scroll_row as f32 + whole).clamp(0., last as f32) as usize;
            if to == self.scroll_row && whole != 0. {
                self.wheel_rest = 0.;
            } else {
                self.wheel_rest = rows - whole;
                self.scroll_row = to;
                used = true;
            }
        }
        if used {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle);
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
        // A card being typed in stays as it is.
        if self.editing(window, cx) {
            return;
        }
        let over = self.last_bounds.is_some_and(|b| b.contains(&event.position));
        let hover = self.variables.as_ref().filter(|_| over && !self.hidden() && !self.is_selecting).and_then(|vars| {
            let at = self.index_for_mouse_position(event.position);
            let (_, name) = variable_spans(&self.content).into_iter().find(|(r, _)| r.start <= at && at < r.end)?;
            Some((name.to_owned(), vars.values.iter().find(|(k, ..)| k == name).map(|(_, v, _)| v.clone())))
        });
        let Some((name, value)) = hover else {
            // Off the name: the card waits a moment, for the pointer on its way to it.
            if self.hover.is_some() {
                self.close_soon(window, cx);
            }
            return;
        };
        if self.hover.as_ref().is_some_and(|(n, v, _)| *n == name && *v == value) {
            return;
        }
        self.editor = None;
        if let (Some(_), Some(v)) = (&self.edit, &value) {
            let editor = cx.new(|cx| {
                let mut e = TextInput::new(false, cx);
                e.set_text(v);
                e
            });
            let focus = editor.read(cx).focus_handle.clone();
            let blur = cx.on_blur(&focus, window, |this, _, cx| this.close_card(true, cx));
            self.editor = Some((editor, blur));
        }
        self.hover = Some((name, value, event.position));
        cx.notify();
    }

    fn show_character_palette(&mut self, _: &ShowCharacterPalette, window: &mut Window, _: &mut Context<Self>) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n");
            // The range given, so a pasted bracket is not paired.
            let range = Some(self.range_to_utf16(&self.selected_range));
            self.replace_text_in_range(range, &if self.multiline { text } else { text.replace('\n', " ") }, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.hidden() && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.hidden() && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.suggest = None;
        cx.notify()
    }

    /// What the `{{name}}` list holds now, if the cursor is in a name being typed.
    fn suggested(&self) -> Option<(usize, Vec<&Var>)> {
        let vars = self.variables.as_ref().filter(|_| !self.hidden())?;
        let (open, typed) = typing_variable(&self.content, self.cursor_offset())?;
        Some((open, suggestions(vars, typed)))
    }

    fn suggest_open(&mut self, _: &SuggestOpen, _: &mut Window, cx: &mut Context<Self>) {
        self.suggest = self.suggested().filter(|(_, l)| !l.is_empty()).map(|_| 0);
        cx.notify();
    }

    fn suggest_move(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.suggested().map_or(0, |(_, l)| l.len());
        if let (Some(at), true) = (self.suggest, n > 0) {
            let at = (at as isize + by).rem_euclid(n as isize) as usize;
            self.suggest = Some(at);
            self.suggest_scroll.scroll_to_item(at);
            cx.notify();
        }
    }

    fn suggest_up(&mut self, _: &SuggestUp, _: &mut Window, cx: &mut Context<Self>) {
        self.suggest_move(-1, cx);
    }

    fn suggest_down(&mut self, _: &SuggestDown, _: &mut Window, cx: &mut Context<Self>) {
        self.suggest_move(1, cx);
    }

    fn suggest_close(&mut self, _: &SuggestClose, _: &mut Window, cx: &mut Context<Self>) {
        self.suggest = None;
        cx.notify();
    }

    fn suggest_accept(&mut self, _: &SuggestAccept, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.suggest.unwrap_or(0);
        if let Some((open, list)) = self.suggested()
            && let Some((name, ..)) = list.get(at).or(list.first())
        {
            let name = name.clone();
            self.put_variable(open, &name, window, cx);
        }
    }

    /// Puts `name` in the `{{` that starts at `open`, closing it unless a `}}` already does.
    fn put_variable(&mut self, open: usize, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.cursor_offset();
        let rest = &self.content[at..];
        // Inside `{{ab|c}}`: the whole name goes, up to the braces.
        let end = rest.find("}}").filter(|i| !rest[..*i].contains(['{', '\n', ' '])).map(|i| at + i);
        let (range, text) = match end {
            Some(end) => (open..end + 2, format!("{name}}}}}")),
            None => (open..at, format!("{name}}}}}")),
        };
        self.selected_range = range.clone();
        self.replace_text_in_range(Some(self.range_to_utf16(&range)), &text, window, cx);
        self.suggest = None;
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(lines)) = (self.last_bounds.as_ref(), self.last_layout.as_ref()) else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        let row = (((position.y - bounds.top()) / px(LINE)) as usize).min(lines.len().saturating_sub(1));
        let Some((start, line, dx)) = lines.get(row) else { return self.content.len() };
        from_display(&self.content, self.hidden(), start + line.closest_index_for_x(position.x - bounds.left() - *dx))
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content[..offset].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content[offset..].chars().next().map_or(self.content.len(), |c| offset + c.len_utf8())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        // The system text services see bullets, never the secret.
        Some(display_text(&self.content[range], self.hidden()))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected_range), reversed: self.selection_reversed })
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let allow = self.allow;
        // A copy of what is typed, wiped like the content: it may be a password.
        let multiline = self.multiline;
        // A code box keeps tabs, so an indent made of them survives.
        let tabs = self.pairs();
        let mut new_text: String = new_text.chars().filter(|&c| (c == '\n' && multiline) || (c == '\t' && tabs) || (!c.is_control() && allow(c))).collect();
        // A key typed, not text put in place by the IME or the code.
        let paired = (range_utf16.is_none() && self.marked_range.is_none() && self.pairs()).then(|| auto_pair(&self.content, range.clone(), &new_text)).flatten();
        let mut caret = None;
        if let Some((at, text, sel)) = paired {
            (range, new_text, caret) = (at, text, Some(sel));
            self.selection_reversed = false;
        }
        splice(&mut self.content, range.clone(), &new_text);
        self.revision += 1;
        self.selected_range = caret.unwrap_or(range.start + new_text.len()..range.start + new_text.len());
        wipe(&mut new_text);
        self.marked_range.take();
        self.hover = None;
        self.editor = None;
        // `{{` opens the list of names; typing on in the name keeps it open and narrows it.
        let typed = typing_variable(&self.content, self.cursor_offset()).map(|(_, t)| t.is_empty());
        self.suggest = match typed {
            Some(true) => Some(0),
            Some(false) => self.suggest.map(|_| 0),
            None => None,
        };
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        splice(&mut self.content, range.clone(), new_text);
        self.revision += 1;
        self.marked_range = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        self.selected_range = marked_selection(&range, new_text, new_selected_range_utf16);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let lines = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let (row, x) = place(lines, to_display(&self.content, self.hidden(), range.start));
        let top = bounds.top() + px(LINE) * row as f32;
        let (_, end) = place(lines, to_display(&self.content, self.hidden(), range.end));
        Some(Bounds::from_corners(point(bounds.left() + x, top), point(bounds.left() + end.max(x), top + px(LINE))))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&point)?;
        let lines = self.last_layout.as_ref()?;
        let (start, line, dx) = lines.get((local.y / px(LINE)) as usize)?;
        let ix = line.index_for_x(local.x - *dx)?;
        Some(self.offset_to_utf16(from_display(&self.content, self.hidden(), start + ix)))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Option<Vec<(usize, ShapedLine, Pixels)>>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
    /// Where the text starts: left of the box once it is wider than the box.
    origin: Point<Pixels>,
    /// In a code box: each line's number, by row, and the band behind the cursor's row.
    numbers: Vec<(usize, ShapedLine)>,
    lit: Option<PaintQuad>,
    /// The first row in view and how many show.
    rows: (usize, usize),
    /// How far the text is slid left, and the most it can be, when the wheel may slide it.
    slide: (Pixels, Pixels),
    /// The bracket guides as drawn, and as found for the content's revision.
    guides: Vec<PaintQuad>,
    found: (u64, Rc<Vec<(usize, usize, usize)>>),
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // Placed over the box, inside its padding, so it takes the box's final
        // size: sized as a child, it could be measured as 0 wide on a page with
        // wrapping text, and its text and cursor were then clipped away.
        let style = Style {
            position: Position::Absolute,
            inset: Edges { top: px(if self.input.read(cx).dense { 3. } else { 5. }).into(), left: px(8. + if self.input.read(cx).code { GUTTER } else { 0. }).into(), right: px(if self.input.read(cx).shown.is_some() { 32. } else { 8. }).into(), bottom: px(if self.input.read(cx).dense { 3. } else { 5. }).into() },
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let p = ui::palette(window);
        let input = self.input.read(cx);
        let (content, masked) = (input.content.as_str(), input.hidden());
        let at = |offset| to_display(content, masked, offset);
        let selected_range = at(input.selected_range.start)..at(input.selected_range.end);
        let cursor = at(input.cursor_offset());
        let shown = display_text(content, masked);
        let style = window.text_style();

        let run = TextRun {
            len: shown.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked) = input.marked_range.as_ref() {
            let marked = at(marked.start)..at(marked.end);
            vec![
                TextRun { len: marked.start, ..run.clone() },
                TextRun {
                    len: marked.end - marked.start,
                    underline: Some(UnderlineStyle { color: Some(run.color), thickness: px(1.0), wavy: false }),
                    ..run.clone()
                },
                TextRun { len: shown.len() - marked.end, ..run },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else if input.code && input.multiline && !masked {
            syntax_runs(&shown, run, p)
        } else if let Some(vars) = input.variables.as_ref().filter(|_| !masked) {
            // `{{name}}` in the accent when it has a value, red when not.
            let mut runs = Vec::new();
            let mut at_byte = 0;
            for (range, name) in variable_spans(&shown) {
                let known = vars.values.iter().any(|(k, ..)| k == name);
                runs.push(TextRun { len: range.start - at_byte, ..run.clone() });
                runs.push(TextRun { len: range.len(), color: rgb(if known { p.accent } else { p.danger }).into(), ..run.clone() });
                at_byte = range.end;
            }
            runs.push(TextRun { len: shown.len() - at_byte, ..run });
            runs.into_iter().filter(|r| r.len > 0).collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        // Each line shaped on its own, with the runs that fall in it.
        let shape = |start: usize, end: usize| {
            let mut at_run = 0;
            let mut line_runs = Vec::new();
            for r in &runs {
                let (a, b) = (at_run.max(start), (at_run + r.len).min(end));
                if a < b {
                    line_runs.push(TextRun { len: b - a, ..r.clone() });
                }
                at_run += r.len;
            }
            window.text_system().shape_line(shown[start..end].to_owned().into(), font_size, &line_runs, None)
        };
        let wrap = input.wrap && input.multiline;
        let width = f32::from(bounds.size.width) - 2.;
        // Wrapped rows go a tab's step (2 spaces) further in than their line.
        let step = match runs.first().filter(|_| wrap) {
            Some(run) => f32::from(window.text_system().shape_line("  ".into(), font_size, &[TextRun { len: 2, ..run.clone() }], None).width),
            None => 0.,
        };
        let mut lines = Vec::new();
        let mut start = 0;
        for text in shown.split('\n') {
            let end = start + text.len();
            let whole = shape(start, end);
            let x = |i| f32::from(whole.x_for_index(i));
            let hung = if wrap { hang(text, width, step, x) } else { (0, 0.) };
            let breaks = if wrap { wrap_points(text, width, hung, x) } else { Vec::new() };
            if breaks.is_empty() {
                lines.push((start, whole, px(0.)));
            } else {
                let edges: Vec<usize> = std::iter::once(0).chain(breaks).chain([text.len()]).collect();
                lines.extend(edges.windows(2).map(|w| (start + w[0], shape(start + w[0], start + w[1]), px(if w[0] == 0 { 0. } else { hung.1 }))));
            }
            start = end + 1;
        }

        // Text wider or taller than the box slides just enough to keep the cursor in view;
        // the wheel moves the rows too, until the cursor moves again.
        let (row, x) = place(&lines, cursor);
        // A code box that does not wrap keeps where the wheel slid it, as it does its rows.
        let slides = input.code && input.multiline && !wrap;
        let max_x = if slides { lines.iter().fold(px(0.), |w, (_, l, _)| w.max(l.width)) + px(2.) - bounds.size.width } else { px(0.) }.max(px(0.));
        let moved = input.cursor_seen != Some(cursor);
        let scroll_x = if wrap {
            px(0.)
        } else if slides && !moved {
            input.scroll_x.min(max_x)
        } else if slides {
            input.scroll_x.min(x).max(x + px(2.) - bounds.size.width).clamp(px(0.), max_x)
        } else {
            (x + px(2.) - bounds.size.width).max(px(0.))
        };
        let shown_rows = ((f32::from(bounds.size.height) / LINE).floor() as usize).max(1);
        let mut first = input.scroll_row;
        if moved {
            first = first.min(row).max((row + 1).saturating_sub(shown_rows));
        }
        let first = first.min(lines.len().saturating_sub(shown_rows));
        let scroll_y = px(LINE) * first as f32;
        let (left, top) = (bounds.left() - scroll_x, bounds.top() - scroll_y);
        let (selection, cursor) = if selected_range.is_empty() {
            let quad = fill(Bounds::new(point(left + x, top + px(LINE) * row as f32), size(px(2.), px(LINE))), rgb(p.accent));
            (Vec::new(), Some(quad))
        } else {
            // A band per line the selection crosses; a line break it takes shows as a little more.
            let quads = lines
                .iter()
                .enumerate()
                .filter_map(|(i, (start, line, dx))| {
                    let end = start + line.len();
                    let (a, b) = (selected_range.start.max(*start), selected_range.end.min(end));
                    (a <= b && selected_range.start <= end && selected_range.end >= *start).then(|| {
                        let more = if selected_range.end > end { px(6.) } else { px(0.) };
                        let y = top + px(LINE) * i as f32;
                        fill(Bounds::from_corners(point(left + *dx + line.x_for_index(a - start), y), point(left + *dx + line.x_for_index(b - start) + more, y + px(LINE))), ui::alpha(p.accent, 0.3))
                    })
                })
                .collect();
            (quads, None)
        };
        // A line down from each multi-line `{` or `[`, at its line's indent, under the text; the one around the caret brighter.
        let found = match &input.guides {
            (rev, pairs) if *rev == input.revision => pairs.clone(),
            _ if input.pairs() && shown.len() <= GUIDES_MAX => Rc::new(bracket_pairs(&shown)),
            _ => Rc::default(),
        };
        let mut guides = Vec::new();
        if !found.is_empty() {
            let firsts: Vec<usize> = lines.iter().enumerate().filter(|(_, (s, ..))| *s == 0 || shown.as_bytes()[s - 1] == b'\n').map(|(i, _)| i).collect();
            let at_line = firsts.partition_point(|&f| f <= row).saturating_sub(1);
            let around = found.iter().filter(|(o, c, _)| *o < at_line && at_line < *c).map(|(o, ..)| *o).max();
            for &(o, c, ind) in found.iter() {
                let (Some(&from), Some(&to), Some(&head)) = (firsts.get(o + 1), firsts.get(c), firsts.get(o)) else { continue };
                let (y0, y1) = (top + px(LINE) * from as f32, top + px(LINE) * to as f32);
                if from >= to || y1 < bounds.top() || y0 > bounds.bottom() {
                    continue;
                }
                let line = &lines[head].1;
                let x = left + line.x_for_index(ind.min(line.len()));
                let a = if around == Some(o) { 0.3 } else { 0.12 };
                guides.push(fill(Bounds::from_corners(point(x, y0), point(x + px(1.), y1)), ui::alpha(p.text, a)));
            }
        }
        let found = (input.revision, found);
        let code = input.code && input.multiline;
        let (numbers, lit) = if code {
            let starts: Vec<usize> = lines.iter().map(|(s, ..)| *s).collect();
            let muted = TextRun { len: 0, font: style.font(), color: rgb(p.muted).into(), background_color: None, underline: None, strikethrough: None };
            let numbers = numbers(&shown, &starts)
                .into_iter()
                .enumerate()
                .filter_map(|(row, n)| n.map(|n| {
                    let n = n.to_string();
                    (row, window.text_system().shape_line(n.clone().into(), font_size, &[TextRun { len: n.len(), ..muted.clone() }], None))
                }))
                .collect();
            // The gutter sits left of the text, inside the box's padding (request_layout insets the text past it).
            let band = Bounds::from_corners(point(bounds.left() - px(GUTTER + 8.), top + px(LINE) * row as f32), point(bounds.left() - px(8.), top + px(LINE) * (row + 1) as f32));
            (numbers, Some(fill(band, ui::alpha(p.text, 0.05))))
        } else {
            (Vec::new(), None)
        };
        PrepaintState { lines: Some(lines), cursor, selection, origin: point(left, top), numbers, lit, rows: (first, shown_rows), slide: (scroll_x, max_x), guides, found }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        let Some(lines) = prepaint.lines.take() else { return };
        let origin = prepaint.origin;
        let focused = focus_handle.is_focused(window);
        // The numbers sit right-aligned in the gutter left of the text, with a divider on its right.
        if !prepaint.numbers.is_empty() {
            let gutter = Bounds::from_corners(point(bounds.left() - px(GUTTER + 8.), bounds.top()), point(bounds.left() - px(8.), bounds.bottom()));
            window.with_content_mask(Some(ContentMask { bounds: gutter }), |window| {
                if focused && let Some(lit) = prepaint.lit.take() {
                    window.paint_quad(lit);
                }
                for (row, n) in &prepaint.numbers {
                    let _ = n.paint(point(bounds.left() - px(12.) - n.width, origin.y + px(LINE) * *row as f32), px(LINE), window, cx);
                }
                window.paint_quad(fill(
                    Bounds::from_corners(point(bounds.left() - px(9.), bounds.top()), point(bounds.left() - px(8.), bounds.bottom())),
                    rgb(crate::ui::form_widgets::INPUT_BORDER),
                ));
            });
        }
        // Clipped to the box, so long text never draws over its neighbours; in a code box, at the gutter's divider.
        let clip = if prepaint.numbers.is_empty() { bounds } else { Bounds::from_corners(point(bounds.left() - px(8.), bounds.top()), bounds.bottom_right()) };
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            for guide in prepaint.guides.drain(..) {
                window.paint_quad(guide)
            }
            for selection in prepaint.selection.drain(..) {
                window.paint_quad(selection)
            }
            // Painting only fails when the text system does; the next frame retries.
            for (i, (_, line, dx)) in lines.iter().enumerate() {
                let _ = line.paint(point(origin.x + *dx, origin.y + px(LINE) * i as f32), px(LINE), window, cx);
            }
            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
        // Mouse hits and IME bounds measure from where the text starts.
        let regrow = self.input.update(cx, |input, _cx| {
            // Wrapped rows set the box's height, known only now.
            let regrow = input.wrap && input.last_layout.as_ref().map(Vec::len) != Some(lines.len());
            input.last_layout = Some(lines);
            (input.scroll_row, input.rows_shown) = prepaint.rows;
            (input.scroll_x, input.max_scroll_x) = prepaint.slide;
            input.guides = std::mem::take(&mut prepaint.found);
            input.cursor_seen = Some(to_display(&input.content, input.hidden(), input.cursor_offset()));
            input.last_bounds = Some(Bounds::from_corners(origin, bounds.bottom_right()));
            regrow
        });
        // Asked during paint, a redraw is lost; asked after it, the box takes its new height.
        if regrow {
            let input = self.input.clone();
            window.defer(cx, move |_, cx| input.update(cx, |_, cx| cx.notify()));
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(window);
        let focused = self.focus_handle.is_focused(window);
        div()
            .id(("text-input", cx.entity_id().as_u64() as usize))
            // Code: Tab indents there instead of moving the focus on.
            .key_context(match (self.multiline, self.suggest.is_some() && self.suggested().is_some_and(|(_, l)| !l.is_empty()), self.pairs()) {
                (_, true, true) => "TextInput Multiline Suggest Code",
                (_, false, true) => "TextInput Multiline Code",
                (true, true, _) => "TextInput Multiline Suggest",
                (true, false, _) => "TextInput Multiline",
                (false, true, _) => "TextInput Suggest",
                (false, false, _) => "TextInput",
            })
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::outdent))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(Self::line_up))
            .on_action(cx.listener(Self::line_down))
            .on_action(cx.listener(Self::suggest_open))
            .on_action(cx.listener(Self::suggest_up))
            .on_action(cx.listener(Self::suggest_down))
            .on_action(cx.listener(Self::suggest_accept))
            .on_action(cx.listener(Self::suggest_close))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .when(self.multiline, |d| d.on_scroll_wheel(cx.listener(Self::on_scroll_wheel)))
            .w_full()
            .relative()
            // 32 tall, like a button beside it; the text sits 5 from the top.
            .when(self.fill && self.multiline, |d| d.flex_1().min_h(px(LINE * MIN_LINES as f32 + 12.)))
            .when(!(self.fill && self.multiline), |d| d.h(px(if self.multiline { LINE * self.rows().clamp(MIN_LINES, self.max_lines) as f32 + 12. } else if self.dense { 28. } else { 32. })))
            // Bare keeps the border's width, unseen, so its text sits where a framed one's does.
            .border_1()
            .when(self.bare, |d| d.border_color(gpui::transparent_black()))
            .when(!self.bare, |d| d.rounded(px(6.)).border_color(rgb(if focused { p.accent } else { crate::ui::form_widgets::INPUT_BORDER })).bg(rgb(p.surface_dark)))
            .text_sm()
            .when(self.dense, |d| d.text_size(px(13.)))
            .when(self.code && self.multiline, |d| d.font_family(crate::ui::MONO))
            .line_height(px(20.))
            .text_color(rgb(p.text))
            .on_hover(cx.listener(|this, over: &bool, window, cx| {
                this.over_input = *over;
                if !*over && this.hover.is_some() {
                    this.close_soon(window, cx);
                }
            }))
            .child(TextElement { input: cx.entity() })
            .children(self.shown.map(|shown| {
                let icon = crate::ui::icons::glyph(if shown { crate::ui::icons::Glyph::VisibilityOff } else { crate::ui::icons::Glyph::Visibility }, p.muted);
                div()
                    .id("reveal")
                    .absolute()
                    .top(px(5.))
                    .right(px(6.))
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|d| d.bg(rgb(p.surface_card)))
                    .tooltip(portix_ui::tooltip(if shown { "Hide" } else { "Show" }.into()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shown = this.shown.map(|s| !s);
                        cx.notify();
                    }))
                    .child(gpui::img(icon).size(px(16.)))
            }))
            .children(self.hover.as_ref().map(|(name, value, at)| {
                // As Postman shows a variable: its value in a box, where it lives below.
                let scope = self.variables.as_ref().map_or("", |v| v.values.iter().find(|(k, ..)| k == name).map_or(v.scope.as_str(), |(.., s)| s.as_str()));
                let value_box = match (&self.editor, value) {
                    (Some((editor, _)), _) => div().flex().flex_col().child(editor.clone()),
                    (None, value) => {
                        let shown = match value {
                            Some(v) if v.is_empty() => div().text_color(rgb(p.muted)).child("Empty"),
                            Some(v) => div().text_color(rgb(p.text)).child(v.clone()),
                            None => div().text_color(rgb(p.muted)).child("No value"),
                        };
                        div().px_3().py_2().rounded(px(6.)).border_1().border_color(rgb(crate::ui::form_widgets::INPUT_BORDER)).bg(rgb(p.surface_dark)).overflow_hidden().child(shown)
                    }
                };
                let badge = (!scope.is_empty()).then(|| {
                    let letter: String = scope.chars().take(1).collect();
                    div().size(px(18.)).flex_none().rounded(px(4.)).bg(rgb(p.amber)).text_color(rgb(p.bg)).text_xs().font_weight(gpui::FontWeight::BOLD).flex().items_center().justify_center().child(letter)
                });
                let footer = match value {
                    Some(_) => div().flex().items_center().gap_2().text_color(rgb(p.muted)).children(badge).child(scope.to_owned()),
                    None if scope.is_empty() => div().text_color(rgb(p.danger)).child(format!("{name} is not set")),
                    None => div().text_color(rgb(p.danger)).child(format!("{name} is not in the {} variables", scope.to_lowercase())),
                };
                let card = div()
                    .id("variable-card")
                    .occlude()
                    // Enter saves, Escape closes without saving.
                    .key_context("FindBox")
                    .on_action(cx.listener(|this, _: &crate::app::actions::PathGo, window, cx| {
                        this.close_card(true, cx);
                        window.focus(&this.focus_handle);
                    }))
                    .on_action(cx.listener(|this, _: &crate::app::actions::FindClose, window, cx| {
                        this.editor = None;
                        this.close_card(false, cx);
                        window.focus(&this.focus_handle);
                    }))
                    .on_hover(cx.listener(|this, over: &bool, window, cx| {
                        this.over_card = *over;
                        if !*over {
                            this.close_soon(window, cx);
                        }
                    }))
                    .w(px(340.))
                    .p_3().flex().flex_col().gap_2().rounded(px(8.)).bg(rgb(p.surface_card)).border_1().border_color(rgb(p.border)).shadow_lg().text_sm().child(value_box).child(footer);
                deferred(anchored().position(*at + point(px(0.), px(18.))).snap_to_window_with_margin(px(8.)).child(card)).with_priority(1)
            }))
            .children(self.suggest_view(focused, p, cx))
    }
}

impl TextInput {
    /// The `{{name}}` list under the cursor: a scope badge and the name on each
    /// row, and the picked row's value under its name, as Postman shows it.
    fn suggest_view(&self, focused: bool, p: &ui::Palette, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let picked = self.suggest.filter(|_| focused)?;
        let (open, list) = self.suggested()?;
        if list.is_empty() {
            return None;
        }
        let (bounds, lines) = (self.last_bounds?, self.last_layout.as_ref()?);
        let (row, x) = place(lines, to_display(&self.content, self.hidden(), open));
        let at = point(bounds.left() + x, bounds.top() + px(LINE) * (row + 1) as f32);
        let rows = list.into_iter().enumerate().map(|(i, (name, value, scope))| {
            let letter: String = scope.chars().take(1).collect();
            let badge = div().size(px(18.)).flex_none().rounded(px(4.)).bg(rgb(p.amber)).text_color(rgb(p.bg)).text_xs().font_weight(gpui::FontWeight::BOLD).flex().items_center().justify_center().child(letter);
            let shown = if value.is_empty() { "(empty)".to_owned() } else { value.clone() };
            let name = name.clone();
            div()
                .id(("variable-suggestion", i))
                .px_2()
                .py_1()
                .rounded(px(6.))
                .flex()
                .flex_col()
                .when(i == picked, |d| d.bg(rgb(p.selected)))
                .hover(|d| d.bg(rgb(p.selected_soft)))
                .cursor_pointer()
                .child(div().flex().items_center().gap_2().child(badge).child(div().truncate().child(name.clone())))
                .when(i == picked, |d| d.child(div().pl(px(26.)).text_xs().text_color(rgb(p.muted)).truncate().child(shown)))
                // On the press, before the text box loses the focus.
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.put_variable(open, &name, window, cx);
                }))
        });
        let list = div()
            .id("variable-suggestions")
            .occlude()
            .track_scroll(&self.suggest_scroll)
            .overflow_y_scroll()
            .w(px(280.))
            .max_h(px(260.))
            .p_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(rgb(p.surface_card))
            .border_1()
            .border_color(rgb(p.border))
            .shadow_lg()
            .text_sm()
            .font_family(".SystemUIFont")
            .children(rows);
        Some(deferred(anchored().position(at + point(px(0.), px(4.))).snap_to_window_with_margin(px(8.)).child(list)).with_priority(2))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_move_by_column_and_stop_at_the_ends() {
        let text = "ab\ncdef\ng";
        assert_eq!((line_start(text, 5), line_end(text, 5)), (3, 7));
        assert_eq!(column_in(text, 8, 3), 9, "a short line stops at its end");
        assert_eq!(column_in(text, 3, 1), 4);
        assert_eq!(column_in("é\nx", 0, 1), 0, "never inside a char");
    }

    #[test]
    fn long_lines_break_after_a_space_or_mid_word() {
        // Every char 1 wide: a box 6 wide holds six.
        let x = |i: usize| i as f32;
        let none = (0, 0.);
        assert_eq!(wrap_points("hello world again", 6., none, x), vec![6, 12], "after the spaces");
        assert_eq!(wrap_points("abcdefghij", 4., none, x), vec![4, 8], "a word wider than the box is cut");
        assert_eq!(wrap_points("short", 6., none, x), Vec::<usize>::new());
        assert_eq!(wrap_points("éééé", 2., none, |i| (i / 2) as f32), vec![4], "on char boundaries");
        assert_eq!(wrap_points("abc", 0., none, x), vec![1, 2], "no room still moves on");
    }

    #[test]
    fn wrapped_rows_keep_the_lines_indent() {
        let x = |i: usize| i as f32;
        let text = "    {\"content\":\"abcdefghijkl\"}";
        assert_eq!(hang(text, 12., 2., x), (4, 6.), "a step past the indent");
        // Not after the indent's spaces; the later rows are 6 narrower.
        assert_eq!(wrap_points(text, 12., hang(text, 12., 2., x), x), vec![12, 18, 24]);
        assert_eq!(hang("        x", 12., 2., x), (0, 0.), "too deep an indent leaves the room alone");
        assert_eq!(wrap_points("ab: cdefghijklmnop", 8., (0, 0.), x), vec![8, 16], "a word longer than a row is cut where the row ends");
        assert_eq!(wrap_points("abcd    efgh", 6., (0, 0.), x), vec![8], "the spaces stay on the row they end");
    }

    #[test]
    fn only_the_first_row_of_a_line_gets_its_number() {
        // "ab cd" wrapped after "ab ", then "e".
        assert_eq!(numbers("ab cd\ne", &[0, 3, 6]), vec![Some(1), None, Some(2)]);
        assert_eq!(numbers("", &[0]), vec![Some(1)]);
        // A word broken mid-way and an empty line: only logical lines get a number.
        assert_eq!(numbers("abcdef\n\ng", &[0, 3, 7, 8]), vec![Some(1), None, Some(2), Some(3)]);
    }

    #[test]
    fn typing_after_braces_suggests_the_names_it_matches_starts_first() {
        assert_eq!(typing_variable("a {{ba", 6), Some((4, "ba")));
        assert_eq!(typing_variable("{{}}", 2), Some((2, "")));
        assert_eq!(typing_variable("{{a}} b", 7), None);
        assert_eq!(typing_variable("{{a b", 5), None);
        let vars = Variables { values: ["customerId", "base_url", "url_base", "token", "$guid"].map(|k| (k.to_owned(), String::new(), "Dev".to_owned())).to_vec(), scope: String::new() };
        let names = |t: &str| suggestions(&vars, t).into_iter().map(|(k, ..)| k.as_str()).collect::<Vec<_>>();
        assert_eq!(names("BA"), ["base_url", "url_base"]);
        assert_eq!(names(""), ["base_url", "customerId", "token", "url_base", "$guid"]);
    }

    #[test]
    fn variables_are_found_between_braces() {
        let names = |t| variable_spans(t).into_iter().map(|(r, n)| (r, n.to_owned())).collect::<Vec<_>>();
        assert_eq!(names("{{base}}/u?id={{ id }}"), [(0..8, "base".to_owned()), (14..22, "id".to_owned())]);
        assert_eq!(names("{{a {{b}}"), [(4..9, "b".to_owned())]);
        assert!(names("{{open").is_empty() && names("{\"a\":1}").is_empty());
    }

    /// `text` with `|` as the cursor, after typing `typed`.
    fn typed(text: &str, typed: &str) -> Option<String> {
        let at = text.find('|').unwrap();
        let plain = text.replacen('|', "", 1);
        let (range, new, sel) = auto_pair(&plain, at..at, typed)?;
        let mut out = plain.clone();
        out.replace_range(range, &new);
        out.insert(sel.end, '|');
        Some(out)
    }

    #[test]
    fn brackets_and_quotes_come_in_pairs() {
        assert_eq!(typed("a |", "{").as_deref(), Some("a {|}"));
        assert_eq!(typed("|", "(").as_deref(), Some("(|)"));
        assert_eq!(typed("x = |;", "\"").as_deref(), Some("x = \"|\";"));
        assert_eq!(typed("{|}", "}").as_deref(), Some("{}|"), "a closer steps over its twin");
        assert_eq!(typed("\"|\"", "\"").as_deref(), Some("\"\"|"));
        assert_eq!(typed("{|}", "{").as_deref(), Some("{{|}}"), "braces for a variable");
        assert_eq!(typed("|word", "("), None, "not before a word");
        assert_eq!(typed("don|", "'"), None, "not after a word");
        assert_eq!(typed("\\|", "\""), None, "not after a backslash");
        assert_eq!(typed("|", "a"), None);
        assert_eq!(typed("|", "ab"), None, "a paste or IME text is not paired");
        assert_eq!(typed("é|", "("), Some("é(|)".into()));
    }

    #[test]
    fn a_selection_is_wrapped_and_stays_selected() {
        let (range, new, sel) = auto_pair("say hi", 4..6, "\"").unwrap();
        let mut out = "say hi".to_owned();
        out.replace_range(range, &new);
        assert_eq!((out.as_str(), &out[sel]), ("say \"hi\"", "hi"));
    }

    #[test]
    fn an_empty_pair_goes_at_once_and_enter_opens_a_block() {
        assert_eq!(pair_backspace("a{}b", 2), Some(1..3));
        assert_eq!(pair_backspace("a{x}", 2), None);
        assert_eq!(pair_backspace("", 0), None);
        let text = "  \"a\": {}";
        let at = text.len() - 1;
        let (block, caret) = pair_newline(text, at);
        assert_eq!(block, "\n    \n  ");
        assert_eq!(&block[..caret], "\n    ");
        let (block, caret) = pair_newline("\t\t{}", 3);
        assert_eq!((block.as_str(), &block[..caret]), ("\n\t\t  \n\t\t", "\n\t\t  "), "tabs kept");
        assert_eq!(pair_newline("()", 1), ("\n".into(), 1));
        assert_eq!(pair_newline("    {\"content\":1}", 5), ("\n      ".into(), 7), "after an opener the rest moves in a step");
        assert_eq!(pair_newline("    \"a\": 1,", 11), ("\n    ".into(), 5), "the line's indent carries on");
    }

    /// Applies an edit to `text`, marking the selection after with `[` `]` (or `|`).
    fn apply((range, new, sel): (Range<usize>, String, Range<usize>), text: &str) -> String {
        let mut out = text.to_owned();
        out.replace_range(range, &new);
        if sel.is_empty() { out.insert(sel.start, '|'); } else { out.insert(sel.end, ']'); out.insert(sel.start, '['); }
        out
    }

    #[test]
    fn tab_indents_and_shift_tab_outdents() {
        assert_eq!(apply(indent("a{b", 2..2), "a{b"), "a{  |b");
        assert_eq!(apply(indent("abc", 1..2), "abc"), "a  |c", "a selection on one line is replaced");
        // From the é through the z, an empty line between.
        let text = "w\nxé\n\nz\n";
        assert_eq!(apply(indent(text, 3..8), text), "w\n[  xé\n\n  z]\n");
        assert_eq!(apply(indent(text, 2..7), text), "w\n[  xé\n]\nz\n", "ending at a line's start leaves that line be");
        let text = "    a\n b\n\tc\nd";
        assert_eq!(apply(outdent(text, 2..2).unwrap(), text), "|  a\n b\n\tc\nd");
        assert_eq!(apply(outdent(text, 5..5).unwrap(), text), "  a|\n b\n\tc\nd");
        assert_eq!(apply(outdent(text, 0..text.len()).unwrap(), text), "[  a\nb\nc\nd]", "fewer than 2 spaces and a tab");
        assert_eq!(outdent("ab\né", 5..5), None);
        assert_eq!(apply(outdent("  éé", 6..6).unwrap(), "  éé"), "éé|");
    }

    #[test]
    fn cmd_slash_comments_lines_and_back() {
        assert_eq!(apply(toggle_comment("a = 1", 2..2).unwrap(), "a = 1"), "// a |= 1");
        assert_eq!(apply(toggle_comment("// a = 1", 5..5).unwrap(), "// a = 1"), "a |= 1");
        assert_eq!(apply(toggle_comment("  //a", 5..5).unwrap(), "  //a"), "  a|", "no space after the slashes");
        // Mixed: one line is commented already, so all are, at the smallest indent; the empty line is left.
        let text = "{\n    \"a\": 1,\n\n  // b\n}";
        let sel = 2..text.len() - 2;
        assert_eq!(apply(toggle_comment(text, sel).unwrap(), text), "{\n[  //   \"a\": 1,\n\n  // // b]\n}");
        let text = "  // x\n\n  //  é";
        assert_eq!(apply(toggle_comment(text, 0..text.len()).unwrap(), text), "[  x\n\n   é]");
        assert_eq!(apply(toggle_comment("ab\ncd", 1..3).unwrap(), "ab\ncd"), "// a[b\n]cd", "a selection ending at a line start leaves that line");
        assert_eq!(toggle_comment("a\n\nb", 2..2), None, "an empty line alone");
        assert_eq!(apply(toggle_comment("éé", 2..2).unwrap(), "éé"), "// é|é");
    }

    #[test]
    fn comments_take_the_muted_colour_but_not_in_strings() {
        let p = ui::DARK;
        let text = "{\"u\": \"http://x\", // note\n/* a\nb */ 1}";
        let colour = |part: &str| code_tokens(text, &p).into_iter().find(|(r, _)| &text[r.clone()] == part).map(|(_, c)| c);
        assert_eq!(colour("\"http://x\""), Some(p.cyan));
        assert_eq!(colour("// note"), Some(p.muted));
        assert_eq!(colour("/* a\nb */"), Some(p.muted));
        assert_eq!(colour("1"), Some(p.amber));
        assert_eq!(colour("// open"), None);
        assert!(code_tokens("a /* open", &p).iter().any(|(r, c)| *r == (2..9) && *c == p.muted), "an open block runs to the end");
    }

    #[test]
    fn brackets_pair_across_lines_outside_strings_and_comments() {
        let text = "{\n  \"a\": [\n    1, \"}\", '[' // ]\n  ],\n  \"b\": [2]\n  /* { */\n}";
        assert_eq!(bracket_pairs(text), vec![(1, 3, 2), (0, 6, 0)]);
        assert_eq!(bracket_pairs("{}\n[1]"), vec![], "on one line: no guide");
        assert_eq!(bracket_pairs("\t{\n\t}"), vec![(0, 1, 1)]);
        assert_eq!(bracket_pairs("{ \"don't\n}"), vec![(0, 1, 0)], "a stray quote stops at the line's end");
        assert_eq!(bracket_pairs("é {\n\"\\\"{\"\n}"), vec![(0, 2, 0)], "an escaped quote stays in its string");
        assert_eq!(bracket_pairs("{\n]\n}"), vec![(0, 2, 0)], "a closer that does not match is passed over");
    }

    #[test]
    fn rows_inside_a_block_comment_are_known_from_the_rows_above() {
        let rows = ["a /* one", "two", "three */ b", "\"/*\" c", "x /* y */ z /* w", "v */", "// /*", "e"];
        assert_eq!(block_comment_rows(rows.into_iter()), vec![None, Some(3), Some(8), None, None, Some(4), None, None]);
        assert_eq!(block_comment_rows(["/* a */ /* b", "c */ /* d", "é */"].into_iter()), vec![None, Some(4), Some(5)]);
    }

    #[test]
    fn display_text_masks() {
        assert_eq!(display_text("abc", true), "•••");
        assert_eq!(display_text("abc", false), "abc");
    }

    #[test]
    fn masked_offsets_map_per_char() {
        let s = "aé€b"; // 1, 2, 3 and 1 bytes
        let offsets = [0, 1, 3, 6, 7];
        for (n, &offset) in offsets.iter().enumerate() {
            assert_eq!(to_display(s, true, offset), n * BULLET.len_utf8());
            assert_eq!(from_display(s, true, n * BULLET.len_utf8()), offset);
            assert_eq!(to_display(s, false, offset), offset);
        }
    }

    #[test]
    fn splice_grows_and_wipe_empties() {
        let mut s = String::with_capacity(2);
        splice(&mut s, 0..0, "ab");
        splice(&mut s, 1..1, "XYZ");
        assert_eq!(s, "aXYZb");
        splice(&mut s, 0..5, "");
        assert_eq!(s, "");
    }

    #[test]
    fn set_text_replaces_content() {
        let mut c = String::from("old value");
        replace(&mut c, "new");
        assert_eq!(c, "new");
    }

    #[test]
    fn wipe_zeroes_full_capacity() {
        let mut t = String::with_capacity(32);
        t.push_str("secret-secret");
        t.truncate(6); // stale bytes now sit in spare capacity
        let cap = t.capacity();
        wipe(&mut t);
        assert!(t.is_empty());
        assert_eq!(t.capacity(), cap);
        // SAFETY: wipe wrote every byte up to capacity, so all are initialized.
        let bytes = unsafe { std::slice::from_raw_parts(t.as_ptr(), cap) };
        assert!(bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn marked_selection_stays_in_bounds() {
        // Content "ab|xyz|c" with "xyz" marked at 2..5; IME replaces it with "é" and
        // asks for the caret after it (UTF-16 1..1, relative to the new text).
        let mut content = String::from("abxyzc");
        let range = 2..5;
        splice(&mut content, range.clone(), "é");
        let sel = marked_selection(&range, "é", Some(1..1));
        assert_eq!(sel, 4..4);
        assert!(sel.end <= content.len());
        assert_eq!(marked_selection(&range, "é", None), 4..4);
        // An out-of-range request is clamped to the new text.
        assert_eq!(marked_selection(&range, "é", Some(0..9)), 2..4);
    }

    #[test]
    fn to_display_never_panics() {
        let s = "aé";
        assert_eq!(to_display(s, true, 99), 2 * BULLET.len_utf8());
        assert_eq!(to_display(s, true, 2), BULLET.len_utf8()); // inside 'é'
        assert_eq!(to_display(s, false, 99), s.len());
    }
}

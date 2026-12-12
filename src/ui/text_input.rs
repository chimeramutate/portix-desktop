//! A text input, one line or several (`multiline`), adapted from portix-gpui `examples/input.rs`
//! (Apache-2.0, from Zed's gpui). Changes: a `masked` mode for secrets
//! (renders bullets, no copy or cut, content wiped on clear and drop),
//! char boundaries in place of grapheme clusters (no unicode-segmentation
//! dependency), no placeholder, and Portix palette colors.

use std::ops::Range;

use portix_ui::{self as ui, gpui};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, LayoutId, MouseButton, MouseDownEvent,
    ContentMask, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine, Style, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, rgb, size, Edges, Position,
};

actions!(
    text_input,
    [Backspace, Delete, Left, Right, SelectLeft, SelectRight, SelectAll, Home, End, ShowCharacterPalette, Paste, Cut, Copy, Newline, LineUp, LineDown]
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
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// Each line as drawn, with the offset it starts at in the display text.
    last_layout: Option<Vec<(usize, ShapedLine)>>,
    last_bounds: Option<Bounds<Pixels>>,
    multiline: bool,
    is_selecting: bool,
    /// The characters typing or pasting may add; the rest are dropped.
    allow: fn(char) -> bool,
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
fn place(lines: &[(usize, ShapedLine)], offset: usize) -> (usize, Pixels) {
    let row = lines.iter().rposition(|(start, _)| *start <= offset).unwrap_or(0);
    lines.get(row).map_or((0, px(0.)), |(start, line)| (row, line.x_for_index(offset - start)))
}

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
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            allow: |c| !c.is_control(),
            multiline: false,
        }
    }

    /// Several lines: Enter starts a new one, and the box grows to [`MAX_LINES`].
    pub fn multiline(mut self, on: bool) -> Self {
        self.multiline = on && !self.masked;
        self
    }

    /// Only `allow`ed characters go in, control characters never.
    pub fn allow_only(&mut self, allow: fn(char) -> bool) {
        self.allow = allow;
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
        self.selected_range = text.len()..text.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.last_bounds = None;
        self.is_selecting = false;
    }

    /// Selects the whole content, so typing replaces it.
    pub fn select_everything(&mut self) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
    }

    pub fn clear(&mut self) {
        wipe(&mut self.content);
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
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn line_up(&mut self, _: &LineUp, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.cursor_offset();
        let start = line_start(&self.content, at);
        if start == 0 {
            return self.move_to(0, cx);
        }
        let above = line_start(&self.content, start - 1);
        self.move_to(column_in(&self.content, above, at - start), cx);
    }

    fn line_down(&mut self, _: &LineDown, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.cursor_offset();
        let end = line_end(&self.content, at);
        if end == self.content.len() {
            return self.move_to(end, cx);
        }
        self.move_to(column_in(&self.content, end + 1, at - line_start(&self.content, at)), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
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

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn show_character_palette(&mut self, _: &ShowCharacterPalette, window: &mut Window, _: &mut Context<Self>) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n");
            self.replace_text_in_range(None, &if self.multiline { text } else { text.replace('\n', " ") }, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        cx.notify()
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
        let Some((start, line)) = lines.get(row) else { return self.content.len() };
        from_display(&self.content, self.masked, start + line.closest_index_for_x(position.x - bounds.left()))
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
        Some(display_text(&self.content[range], self.masked))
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
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let allow = self.allow;
        // A copy of what is typed, wiped like the content: it may be a password.
        let multiline = self.multiline;
        let mut new_text: String = new_text.chars().filter(|&c| (c == '\n' && multiline) || (!c.is_control() && allow(c))).collect();
        splice(&mut self.content, range.clone(), &new_text);
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        wipe(&mut new_text);
        self.marked_range.take();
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
        let (row, x) = place(lines, to_display(&self.content, self.masked, range.start));
        let top = bounds.top() + px(LINE) * row as f32;
        let (_, end) = place(lines, to_display(&self.content, self.masked, range.end));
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
        let (start, line) = lines.get((local.y / px(LINE)) as usize)?;
        let ix = line.index_for_x(local.x)?;
        Some(self.offset_to_utf16(from_display(&self.content, self.masked, start + ix)))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Option<Vec<(usize, ShapedLine)>>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
    /// Where the text starts: left of the box once it is wider than the box.
    origin: Point<Pixels>,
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
            inset: Edges { top: px(5.).into(), left: px(8.).into(), right: px(8.).into(), bottom: px(5.).into() },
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
        let (content, masked) = (input.content.as_str(), input.masked);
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
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        // Each line shaped on its own, with the runs that fall in it.
        let mut lines = Vec::new();
        let mut start = 0;
        for text in shown.split('\n') {
            let end = start + text.len();
            let mut at_run = 0;
            let mut line_runs = Vec::new();
            for r in &runs {
                let (a, b) = (at_run.max(start), (at_run + r.len).min(end));
                if a < b {
                    line_runs.push(TextRun { len: b - a, ..r.clone() });
                }
                at_run += r.len;
            }
            lines.push((start, window.text_system().shape_line(text.to_owned().into(), font_size, &line_runs, None)));
            start = end + 1;
        }

        // Text wider or taller than the box slides just enough to keep the cursor in view.
        let (row, x) = place(&lines, cursor);
        let scroll_x = (x + px(2.) - bounds.size.width).max(px(0.));
        let scroll_y = (px(LINE) * (row + 1) as f32 - bounds.size.height).max(px(0.));
        let (left, top) = (bounds.left() - scroll_x, bounds.top() - scroll_y);
        let (selection, cursor) = if selected_range.is_empty() {
            let quad = fill(Bounds::new(point(left + x, top + px(LINE) * row as f32), size(px(2.), px(LINE))), rgb(p.accent));
            (Vec::new(), Some(quad))
        } else {
            // A band per line the selection crosses; a line break it takes shows as a little more.
            let quads = lines
                .iter()
                .enumerate()
                .filter_map(|(i, (start, line))| {
                    let end = start + line.len();
                    let (a, b) = (selected_range.start.max(*start), selected_range.end.min(end));
                    (a <= b && selected_range.start <= end && selected_range.end >= *start).then(|| {
                        let more = if selected_range.end > end { px(6.) } else { px(0.) };
                        let y = top + px(LINE) * i as f32;
                        fill(Bounds::from_corners(point(left + line.x_for_index(a - start), y), point(left + line.x_for_index(b - start) + more, y + px(LINE))), ui::alpha(p.accent, 0.3))
                    })
                })
                .collect();
            (quads, None)
        };
        PrepaintState { lines: Some(lines), cursor, selection, origin: point(left, top) }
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
        // Clipped to the box, so long text never draws over its neighbours.
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for selection in prepaint.selection.drain(..) {
                window.paint_quad(selection)
            }
            // Painting only fails when the text system does; the next frame retries.
            for (i, (_, line)) in lines.iter().enumerate() {
                let _ = line.paint(point(origin.x, origin.y + px(LINE) * i as f32), px(LINE), window, cx);
            }
            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
        // Mouse hits and IME bounds measure from where the text starts.
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(lines);
            input.last_bounds = Some(Bounds::from_corners(origin, bounds.bottom_right()));
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(window);
        let focused = self.focus_handle.is_focused(window);
        div()
            .key_context(if self.multiline { "TextInput Multiline" } else { "TextInput" })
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
            .on_action(cx.listener(Self::line_up))
            .on_action(cx.listener(Self::line_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .relative()
            // 32 tall, like a button beside it; the text sits 5 from the top.
            .h(px(if self.multiline { LINE * self.content.split('\n').count().clamp(MIN_LINES, MAX_LINES) as f32 + 12. } else { 32. }))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(if focused { p.accent } else { crate::ui::form_widgets::INPUT_BORDER }))
            .bg(rgb(p.surface_dark))
            .text_sm()
            .line_height(px(20.))
            .text_color(rgb(p.text))
            .child(TextElement { input: cx.entity() })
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

//! An extension's view on screen: its UI tree drawn in Portix's style, and
//! each click sent back to the extension, which then draws again. The code
//! runs on the extension's own thread (`infra::extension_host`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use portix_extension::ui::{Card, Field, HotbarItem, LogLine, NavGroup, Node, Pair, Pick, Row as ExtRow, Status, Step, StepState, Tab as ExtTab, TextStyle, TreeItem};
use portix_ui::{Palette, gpui};
use gpui::{AnyElement, ClickEvent, CursorStyle, DragMoveEvent, Context, Div, Entity, FocusHandle, Focusable, FontWeight, HighlightStyle, ListAlignment, ListState, PathPromptOptions, StyledText, div, list, prelude::*, px, rgb, rgba, uniform_list};

use super::find;
use super::root;
use crate::app::actions::{FindClose, FindNext, FindPrev, PathGo};
use crate::infra::extension_host::{Runner, ssh_exec};
use crate::infra::extensions;
use crate::ui::form_widgets::{button, field, floating_dropdown_search, icon_button, matching_options};
use crate::ui::icons::Glyph;
use crate::infra::runtime::runtime;
use crate::ui::text_input::TextInput;
use crate::workspace::{View, Workspace};

/// A text box a page asks for: its form, its name, secret or not, the text
/// it starts with, and (multiline, wrap, code, bare, reveal, most lines).
/// A text box a page shows: form, name, secret, value, and (multiline, wrap, code, bare, reveal, lines, fill).
type Wanted = (String, String, bool, String, (bool, bool, bool, bool, bool, usize, bool));

/// What a click on a row of `pairs` changes.
#[derive(Clone, Copy)]
enum RowChange {
    On(usize),
    Remove(usize),
    Secret(usize),
}

/// (extension id, view id).
pub type Key = (String, String);

mod primitives;
mod time_range;
mod web;

#[derive(Default)]
pub struct Page {
    /// The last tree drawn, or why there is none.
    pub tree: Option<Result<Node, String>>,
    /// Calls on their way: a choice made while one runs sends another.
    calls: u32,
    /// Those of them the user made, not a live log's tick: the page shows it is loading
    /// once they have taken `BUSY_AFTER`, so a quick answer shows nothing.
    loud: u32,
    loud_since: Option<Instant>,
    /// The choice being sent: its select shows it at once, not when the answer comes.
    sending: Option<(String, String)>,
    /// Goes up with each new tree, so what was made from the last one is known stale.
    drawn: u64,
    /// Each box's place among the tree's boxes, by its address: its id holds
    /// across a new tree of the same shape, so a click begun before one lands.
    pub(super) boxes: HashMap<usize, usize>,
}

/// A log's rows and find matches, made once per tree and search, not on
/// every frame: a log holds up to 10,000 lines.
struct LogRows {
    made_from: (u64, String, bool),
    rows: Rc<Vec<LogLine>>,
    total: usize,
    matches: Rc<Vec<(usize, std::ops::Range<usize>)>>,
    /// In code, each row's bracket guides: the line that opens them and its indent.
    guides: Rc<Vec<Vec<(usize, usize)>>>,
    /// In code, where each row that starts inside a `/* … */` leaves it.
    comments: Rc<Vec<Option<usize>>>,
}

/// The element id a log's find bar has in `Pages::searches`.
const LOG: &str = "\u{0}log";

/// How often a live log asks for new lines.
const FOLLOW_EVERY: Duration = Duration::from_secs(2);
/// How long a call runs before the page says it is loading.
const BUSY_AFTER: Duration = Duration::from_millis(400);
/// How long a copying box says "Copied".
const COPIED_FOR: Duration = Duration::from_millis(1500);

/// A code viewer row's bracket guides, under its text: a 1 px line at each
/// opening line's indent, the row's full height, wrapped rows and all.
fn guide_lines(rows: &Rc<Vec<LogLine>>, guides: Option<&Vec<(usize, usize)>>, p: &'static Palette) -> Option<impl IntoElement> {
    let indents: Vec<String> = guides.filter(|g| !g.is_empty())?.iter().filter_map(|&(o, ind)| rows.get(o).and_then(|l| l.text.get(..ind)).map(str::to_owned)).collect();
    let canvas = gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        for indent in &indents {
            let run = gpui::TextRun { len: indent.len(), font: style.font(), color: style.color, background_color: None, underline: None, strikethrough: None };
            let x = window.text_system().shape_line(indent.clone().into(), size, &[run], None).width;
            let at = gpui::point(bounds.left() + x, bounds.top());
            window.paint_quad(gpui::fill(gpui::Bounds::new(at, gpui::size(px(1.), bounds.size.height)), portix_ui::alpha(p.text, 0.12)));
        }
    });
    Some(canvas.absolute().top_0().left_0().size_full())
}

/// The shared code tokens as highlights for a viewer line.
fn code_highlights(text: &str, p: &Palette) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    crate::ui::text_input::code_tokens(text, p).into_iter().map(|(r, c)| (r, HighlightStyle { color: Some(rgb(c).into()), ..Default::default() })).collect()
}

impl Page {
    fn busy(&self) -> bool {
        self.loud > 0 && self.loud_since.is_some_and(|t| t.elapsed() >= BUSY_AFTER)
    }

    /// When the call it shows as loading began, while it does.
    fn busy_since(&self) -> Option<Instant> {
        self.loud_since.filter(|_| self.busy())
    }

    /// A call went out; `sending` is the user's event, none for a redraw.
    fn started(&mut self, sending: Option<(String, String)>, quiet: bool) {
        self.calls += 1;
        if !quiet && self.loud == 0 {
            self.loud_since = Some(Instant::now());
        }
        self.loud += u32::from(!quiet);
        if sending.is_some() {
            self.sending = sending;
        }
    }

    fn ended(&mut self, quiet: bool) {
        self.calls = self.calls.saturating_sub(1);
        self.loud = self.loud.saturating_sub(u32::from(!quiet));
        // An earlier call ended: the later choice still shows until its answer.
        if self.loud == 0 {
            self.sending = None;
            self.loud_since = None;
        }
    }

}

/// An extension's code, made ready on its own thread.
fn start_runner(ext: &str, capabilities: Vec<portix_extension::manifest::Capability>) -> Runner {
    Runner::start(ext, root().join(ext).join("extension.wasm"), capabilities, extensions::data_file(&root(), ext), crate::infra::ssh::backend::home().unwrap_or_default().join(".portix/profiles.json"))
}

/// A place in a log: (line, byte in its message).
type LogAt = (usize, usize);

/// Where a log is scrolled to.
struct LogScroll {
    /// Lines wrap, so each has its own height; the list keeps to the bottom
    /// like a chat, so new lines show while you are at the end.
    handle: ListState,
    /// Lines it had when last drawn, and its first line: more lines after
    /// the same first are added; anything else is a new log.
    /// Each line's text length when last drawn: a line whose text changed
    /// (shown whole, or folded again) is measured again.
    lens: RefCell<Vec<usize>>,
    first: RefCell<String>,
    /// The match last scrolled to, as "index:query".
    target: RefCell<String>,
    /// A match to bring into view once its line is laid out: (line, byte).
    /// A long line wraps, and only then is it known how far down the match is.
    aim: Rc<Cell<Option<LogAt>>>,
}

/// What an edit in a live form or a `pairs` editor sends.
#[derive(Clone)]
enum Live {
    Form { event: String, names: Vec<String> },
    /// Whether each row is on; there is one more row, empty, to add one.
    Pairs { event: String, ons: Vec<bool>, secrets: Vec<Option<bool>> },
    /// A primitive `input`: its text alone is the value.
    Text { event: String },
}

#[derive(Default)]
pub struct Pages {
    runners: HashMap<String, Runner>,
    /// The extensions whose console is open under their page.
    console_open: HashSet<String>,
    /// Console lines opened to their whole text: (extension, line id).
    console_opened: HashSet<(String, u64)>,
    console_scroll: gpui::ScrollHandle,
    /// The console's height, as its top edge was dragged; 0 until then.
    console_height: f32,
    /// The newest console line shown, so a new one is scrolled into view.
    console_seen: Cell<Option<u64>>,
    pub pages: HashMap<Key, Page>,
    /// The view on screen when `View::ExtensionView` shows.
    pub current: Option<Key>,
    /// The select whose list is open: (view, element id).
    open_select: Option<(Key, String)>,
    /// The nav item clicked, shown chosen while the extension loads it.
    nav_pending: HashMap<Key, String>,
    /// Nav groups folded by a click on their label: (view, label).
    nav_closed: HashSet<(Key, String)>,
    /// The menu a right click on a tree line opened: (view, tree id, item id, actions, where).
    tree_menu: Option<TreeMenu>,
    /// Tree branches the user opened or closed, against the extension's `open`.
    tree_flipped: HashSet<(Key, String)>,
    /// Each view's `panes` split: the left pane's share of the width.
    pane_ratio: HashMap<Key, f32>,
    /// The same, for panes stacked with `below`: the top pane's share of the height.
    pane_ratio_below: HashMap<Key, f32>,
    /// Each tab strip's scroll and the tab it last brought into view, by view and tabs id.
    tab_scroll: RefCell<HashMap<(Key, String), TabScroll>>,
    /// Each `aside` panel's width, by view and aside id.
    aside_width: HashMap<(Key, String), f32>,
    /// A `split` column's width, once its line was dragged.
    split_width: HashMap<Key, f32>,
    /// A `panes` grip being dragged: its view, and where it would go (true for below) once known.
    docking: Option<(Key, Option<bool>)>,
    /// A hotbar tile's right-click menu: (view, hotbar id, tile id, where).
    hotbar_menu: Option<(Key, String, String, gpui::Point<gpui::Pixels>)>,
    /// Each copy table's width in the last frame, by view and table id.
    table_width: Rc<RefCell<HashMap<(Key, String), f32>>>,
    /// The cell of a copy table copied last: (view, table, row, column).
    copied_cell: Option<(Key, String, usize, usize)>,
    /// The text a box copied last, with its view and when: its box says "Copied" for a moment.
    copied_box: Option<(Key, String, Instant)>,
    /// The search box of the open select's list, when it is long.
    select_search: Option<Entity<TextInput>>,
    /// The tab finder whose list is open: (view, tabs id), with its search box.
    tab_find: Option<(Key, String, Entity<TextInput>)>,
    /// A form's text fields: (view, form id, field name).
    inputs: HashMap<(Key, String, String), Entity<TextInput>>,
    /// The `value` each field was last given, so only a new one replaces what was typed.
    given: HashMap<(Key, String, String), String>,
    /// Forms with `change` and `pairs` editors on screen, by (view, scoped id):
    /// what a change sends.
    live: HashMap<(Key, String), Live>,
    /// Bumped by each keystroke in a live form, so only the last one sends.
    live_typed: HashMap<(Key, String), u64>,
    /// Live forms typed in whose fields have not gone to the extension yet.
    live_pending: HashSet<(Key, String)>,
    /// Calls made so far, numbering each one's drawing.
    calls: u64,
    /// The call that last sent each live form's fields: a drawing from before it
    /// still has the old text and must not put it back over what was typed.
    live_sent: HashMap<(Key, String), u64>,
    /// Table search boxes and log find bars: (view, table id or `LOG`).
    searches: HashMap<(Key, String), Entity<TextInput>>,
    /// Which hotbar tile, tab and nav item each view shows: its fields and
    /// search boxes are kept apart by it, so text typed in one cluster or tab
    /// stays there.
    scope: HashMap<Key, String>,
    /// The match a view's log find bar is on.
    found: HashMap<Key, usize>,
    scrolls: HashMap<Key, LogScroll>,
    log_rows: RefCell<HashMap<Key, LogRows>>,
    /// Logs that show every line while a search is typed, not only the lines it keeps.
    all_lines: HashSet<Key>,
    /// What a view's log copied last, said beside its find bar.
    copied: HashMap<Key, String>,
    /// The scroll handles of primitive `scroll` parts.
    prim_scrolls: primitives::Scrolls,
    /// The primitive inputs on screen after the last update; one that comes back takes the focus again.
    prim_shown: HashSet<(Key, String, String)>,
    /// Views whose log has its find bar open.
    find_open: HashSet<Key>,
    /// Where each box with a find key was last drawn: its page, its find event and the id of the first input in it.
    // ponytail: a box no longer drawn keeps its place here; clear by frame if pages ever drop such boxes.
    find_boxes: Rc<RefCell<Vec<primitives::FindBox>>>,
    /// What is picked in a log, from where the mouse was pressed to where it
    /// is, each as (line, byte in its message), and the view whose log is
    /// being dragged across.
    picked: HashMap<Key, (LogAt, LogAt)>,
    /// How many lines a log had when older ones were last asked for because
    /// it did not fill its box: asked again only once that changes.
    older_asked: RefCell<HashMap<Key, usize>>,
    dragging: Option<Key>,
    /// The time field whose picker is open.
    /// The time range whose quick ranges are open: (view, id).
    range_panel: Option<(Key, String)>,
    /// The absolute range being picked.
    range_dialog: Option<time_range::RangeDialog>,
    /// A log line to copy once the extension sends it whole: (view, its event).
    pending_copy: Option<(Key, String)>,
    /// Whether the tick that keeps live logs fresh runs.
    ticking: bool,
    /// A server's key an extension stopped at, for the user to trust or not.
    host_key: Option<ssh_exec::PendingKey>,
    /// Web pages' native views, by view.
    web: web::Webs,
}

/// Calls `f` on `node` and every node inside it.
fn each<'a>(node: &'a Node, f: &mut impl FnMut(&'a Node)) {
    f(node);
    match node {
        Node::Column { children } | Node::Row { children } | Node::Box { children, .. } | Node::Scroll { children, .. } | Node::Dialog { children, .. } => children.iter().for_each(|c| each(c, f)),
        Node::Split { side: a, main: b, .. } | Node::Panes { left: a, right: b, .. } | Node::Aside { main: a, side: b, .. } => a.iter().chain(b).for_each(|c| each(c, f)),
        Node::Hotbar { main, .. } => each(main, f),
        _ => {}
    }
}

/// The sizes a view draws its built-in nodes at.
struct Sizes {
    text: f32,
    small: f32,
    control: f32,
    row: f32,
}

/// Whether a tab's label holds what was typed in the tab finder, in any case; nothing typed keeps all.
fn tab_matches(label: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || label.to_lowercase().contains(&q)
}

/// What a tab shows before its label: its icon, for what kind of thing it holds,
/// and its tag, such as an HTTP method styled as the tree's; each in its own colour or `plain`.
fn tab_marks(t: &ExtTab, plain: u32, p: &Palette) -> Vec<AnyElement> {
    let tint = |c: Option<portix_extension::ui::Token>| c.map_or(plain, |c| primitives::color(p, c));
    let icon = Glyph::named(&t.icon).map(|g| gpui::img(crate::ui::icons::glyph(g, tint(t.icon_color))).size(px(14.)).flex_none().into_any_element());
    let tag = (!t.tag.is_empty()).then(|| div().flex_none().font_family(crate::ui::MONO).text_size(px(TREE_TAG)).font_weight(FontWeight::BOLD).text_color(rgb(tint(t.tag_color))).child(t.tag.clone()).into_any_element());
    icon.into_iter().chain(tag).collect()
}

/// Main's sizes, or the smaller ones of a compact view.
fn sizes(compact: bool) -> Sizes {
    if compact {
        Sizes { text: 13., small: 12., control: 28., row: 28. }
    } else {
        Sizes { text: 14., small: 12., control: 32., row: 28. }
    }
}

/// A button, 28 tall in 13 px text when the view is compact; otherwise as it came.
fn fit(b: gpui::Stateful<Div>, compact: bool, z: &Sizes) -> gpui::Stateful<Div> {
    b.when(compact, |b| b.h(px(z.control)).text_size(px(z.text)))
}

/// The tile, tab and nav item `tree` has chosen, as one string.
fn scope_of(tree: &Node) -> String {
    let mut scope = String::new();
    each(tree, &mut |n| match n {
        Node::Hotbar { id, selected, .. } | Node::Tabs { id, selected, .. } | Node::Nav { id, selected, .. } | Node::Tree { id, selected, .. } => {
            scope.push_str(&format!("{id}={}\u{1f}", selected.as_deref().unwrap_or("")));
        }
        _ => {}
    });
    scope
}

/// The left pane's width in a `panes` row `width` wide, at `ratio` of it:
/// each pane keeps 280 px at least, or half when there is no room for both.
fn pane_split(ratio: f32, width: f32) -> f32 {
    pane_split_min(ratio, width, 280.)
}

/// `pane_split` with each side at least `min`: stacked panes are short, so they keep less.
fn pane_split_min(ratio: f32, width: f32, min: f32) -> f32 {
    if width < 2. * min {
        return width / 2.;
    }
    (ratio * width).clamp(min, width - min)
}

/// Bytes an extension gave in base64.
fn b64(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text.trim()).ok()
}

/// An image from base64, kept for the next frames: decoding is not redone on every draw.
fn image_of(data: &str) -> Option<Arc<gpui::Image>> {
    use std::hash::{Hash, Hasher};
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<u64, Arc<gpui::Image>>>> = std::sync::OnceLock::new();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    let id = h.finish();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(img) = cache.get(&id) {
        return Some(img.clone());
    }
    let bytes = b64(data)?;
    let format = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => gpui::ImageFormat::Png,
        [0xFF, 0xD8, ..] => gpui::ImageFormat::Jpeg,
        [b'G', b'I', b'F', ..] => gpui::ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => gpui::ImageFormat::Webp,
        [b'B', b'M', ..] => gpui::ImageFormat::Bmp,
        b if String::from_utf8_lossy(&b[..b.len().min(512)]).contains("<svg") => gpui::ImageFormat::Svg,
        _ => return None,
    };
    // ponytail: a few images at once; a response pane shows one.
    if cache.len() >= 8 {
        cache.clear();
    }
    let img = Arc::new(gpui::Image::from_bytes(format, bytes));
    cache.insert(id, img.clone());
    Some(img)
}

/// What a tree's menu sends when `action` is picked on `item`.
fn tree_menu_value(item: &str, action: &str) -> String {
    serde_json::json!({ "item": item, "action": action }).to_string()
}

/// A tree menu's action: its label, its icon, and whether it first asks for a folder.
type MenuAction = (String, Option<Glyph>, bool);

/// A tree's branch and picked line are a touch heavier than the rest; IBM
/// Plex Sans, Linux's UI font, draws Medium near bold, so there they stay regular.
const TREE_MEDIUM: FontWeight = if cfg!(target_os = "linux") { FontWeight::NORMAL } else { FontWeight::MEDIUM };
/// A tree's tags (GET, e.g.) in mono: IBM Plex Mono at 10 reads smaller than Menlo, so 11 on Linux.
const TREE_TAG: f32 = if cfg!(target_os = "linux") { 11. } else { 10. };

/// An open tree menu: page, tree id, item id, its actions, and where it opens.
type TreeMenu = (Key, String, String, Vec<MenuAction>, gpui::Point<gpui::Pixels>);

/// The divider of a view's `panes`, while it is dragged.
#[derive(Clone)]
struct DraggedPane(Key);

/// The console's top edge, while it is dragged to set its height.
#[derive(Clone)]
struct DraggedConsole;

impl Render for DraggedConsole {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A tab strip's scroll, and the tab it last brought into view.
type TabScroll = (gpui::ScrollHandle, Option<String>);

/// An `aside` panel's edge, while it is dragged: its view and aside id.
#[derive(Clone)]
struct DraggedAside(Key, String);

impl Render for DraggedAside {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A `split`'s line, while it is dragged.
#[derive(Clone)]
struct DraggedSplit(Key);

impl Render for DraggedSplit {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A `split` column's width with its line dragged to `at` px from the row's
/// left, in a row `width` wide: 180 px at least, and 360 px left for the page.
fn split_width(at: f32, width: f32) -> f32 {
    at.min(width - 360.).max(180.)
}

/// The width of an `aside` panel whose edge is `at` px from the right of a
/// row `width` wide: 260 px at least, and 320 px left for the page.
fn aside_width(at: f32, width: f32) -> f32 {
    at.min(width - 320.).max(260.)
}

/// A `panes` second pane's grip, while it is dragged to the right or the bottom.
#[derive(Clone)]
struct DraggedDock(Key);

impl Render for DraggedDock {
    fn render(&mut self, window: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = portix_ui::palette(window);
        div().px_2().py_1().rounded(px(6.)).bg(rgb(p.surface_card)).border_1().border_color(rgb(p.accent)).text_xs().text_color(rgb(p.text)).child("Move here")
    }
}

/// What a log's scrollbar drags: its own kind, so a pane divider around it does not move.
struct DraggedBar(Key);

impl Render for DraggedBar {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Render for DraggedPane {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Whether `nodes` hold a log or viewer or panes, which need the height they get. A filling form is not one: it scrolls its column when it does not fit.
fn fills(nodes: &[Node]) -> bool {
    let mut found = false;
    nodes.iter().for_each(|n| each(n, &mut |c| found |= matches!(c, Node::Log { .. } | Node::Viewer { .. } | Node::Panes { .. } | Node::Aside { .. } | Node::Web { height: None, .. })));
    found
}

impl Pages {
    /// A form or search box id within what `key` shows now.
    fn scoped(&self, key: &Key, id: &str) -> String {
        format!("{}{id}", self.scope.get(key).map_or("", String::as_str))
    }

    fn search(&self, key: &Key, id: &str) -> Option<&Entity<TextInput>> {
        self.searches.get(&(key.clone(), self.scoped(key, id)))
    }
}

/// A tree's log: the text find searches, one line per log line, and the
/// event that keeps it live.
fn log_of(tree: &Node) -> Option<(String, Option<&str>)> {
    let mut found = None;
    each(tree, &mut |n| {
        match n {
            Node::Log { text, lines, follow, .. } => drop(found.get_or_insert((log_text(text, lines), follow.as_deref()))),
            Node::Viewer { text, .. } => drop(found.get_or_insert((log_text(text, &[]), None))),
            _ => {}
        }
    });
    found
}

/// The event to send every few seconds: a live log's, else a `Refresh`'s.
fn tick_of(tree: &Node) -> Option<String> {
    let mut found = None;
    each(tree, &mut |n| match n {
        Node::Log { follow: Some(event), .. } => drop(found.insert(event.clone())),
        Node::Refresh { event } => drop(found.get_or_insert_with(|| event.clone())),
        _ => {}
    });
    found
}

/// A tree line being dragged onto another; the pointer carries its label.
#[derive(Clone)]
struct DraggedTreeItem {
    key: Key,
    tree: String,
    item: String,
    label: String,
}

impl Render for DraggedTreeItem {
    fn render(&mut self, window: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = portix_ui::palette(window);
        div().px_2().py_1().rounded(px(6.)).bg(rgb(p.surface_card)).border_1().border_color(rgb(p.border)).text_sm().text_color(rgb(p.text)).child(self.label.clone())
    }
}

/// A hotbar tile being dragged to another place.
#[derive(Clone)]
struct DraggedTile {
    key: Key,
    bar: String,
    tile: String,
}

impl DraggedTile {
    fn preview() -> NoDragPreview {
        NoDragPreview
    }
}

/// The drag draws nothing under the pointer; the target tile lights up.
struct NoDragPreview;

impl Render for NoDragPreview {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// What find searches in a log: the text, or each line's message.
fn log_text(text: &str, lines: &[LogLine]) -> String {
    if lines.is_empty() { text_rows(text).join("\n") } else { lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n") }
}

/// Plain log text as shown: a row per line, a very long line cut into rows
/// of `CHUNK` bytes so each stays quick to lay out. Copy all copies the text.
const CHUNK: usize = 2000;
fn text_rows(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for mut line in text.lines() {
        while line.len() > CHUNK {
            let mut at = CHUNK;
            while !line.is_char_boundary(at) {
                at -= 1;
            }
            let (row, rest) = line.split_at(at);
            out.push(row);
            line = rest;
        }
        out.push(line);
    }
    out
}

/// Characters of a line sent whole that are drawn: more is slow to lay out.
const SHOWN: usize = 50_000;

/// `950`, `3.5k`, `12k`, `1.2M`: a count of characters, short.
fn size(chars: usize) -> String {
    match chars {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 10_000 => format!("{}k", n / 1000),
        n if n >= 1000 => format!("{:.1}k", n as f64 / 1e3),
        n => n.to_string(),
    }
}

/// Under a line the extension cut short: how much more there is, Show more
/// or less, and Copy line, which copies all of it. Presses here are not
/// the row's: they neither pick nor copy the row.
fn long_line_bar(p: &'static Palette, line: &LogLine, this: gpui::WeakEntity<Workspace>, key: Key) -> Div {
    let shown = line.text.chars().count();
    let said = match (line.expanded, line.total_lines) {
        (true, 0) => format!("{} chars", size(line.total)),
        (true, n) => format!("{n} lines, {} chars", size(line.total)),
        (false, 0) => format!("+{} more of {} chars", size(line.total.saturating_sub(shown)), size(line.total)),
        (false, n) => format!("+{} more lines", n - 1),
    };
    type Act = Rc<dyn Fn(&mut Workspace, &mut Context<Workspace>)>;
    let link = |label: &'static str, act: Act| {
        let this = this.clone();
        div()
            .px_1()
            .rounded(px(4.))
            .text_color(rgb(p.accent))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(p.selected_soft)))
            .child(label)
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx: &mut gpui::App| {
                cx.stop_propagation();
                let act = act.clone();
                let _ = this.update(cx, |this, cx| act(this, cx));
            })
    };
    let (open, expanded, text) = (line.open.clone(), line.expanded, line.text.clone());
    let (k1, o1, k2, o2) = (key.clone(), open.clone(), key, open);
    div()
        .mt_1()
        .flex()
        .items_center()
        .gap_2()
        .font_family(".SystemUIFont")
        .text_xs()
        .child(div().text_color(rgb(p.muted)).child(said))
        .child(link(
            if expanded { "Show less" } else { "Show more" },
            Rc::new(move |this, cx| this.extension_call(k1.clone(), Some((o1.clone(), if expanded { "less" } else { "more" }.into())), cx)),
        ))
        .child(link(
            "Copy line",
            Rc::new(move |this, cx| {
                if expanded {
                    let said = format!("Copied the line, {} characters", text.chars().count());
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                    this.extensions.pages.copied.insert(k2.clone(), said);
                    cx.notify();
                } else {
                    // The extension sends it whole; it is copied when it arrives.
                    this.extension_call(k2.clone(), Some((o2.clone(), "copy".into())), cx);
                    this.extensions.pages.pending_copy = Some((k2.clone(), o2.clone()));
                }
            }),
        ))
}

/// A log line's time: an RFC 3339 one in local time with its day,
/// `Tue 01 Dec 2026 10:23:48.813`; anything else as it is.
fn local_time(time: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(time).map_or_else(|_| time.to_owned(), |t| t.with_timezone(&chrono::Local).format("%a %d %b %Y %H:%M:%S%.3f").to_string())
}

/// A log line as copied: time, level, source and message, one column each
/// with a tab between, so they stay apart and paste into a spreadsheet's
/// columns. A line with only a message copies as that.
fn copy_line(l: &LogLine) -> String {
    if l.time.is_empty() && l.level.is_empty() && l.source.is_empty() {
        return l.text.clone();
    }
    [local_time(&l.time), l.level.clone(), l.source.clone(), l.text.clone()].join("\t")
}

/// What a log pick copies, and how to say it: some text of one line, the
/// whole line for a click, or whole lines with their columns.
fn picked_text(lines: &[LogLine], a: LogAt, b: LogAt) -> (String, String) {
    let last = lines.len().saturating_sub(1);
    if a.0 == b.0 && a.1 != b.1 {
        let text = lines.get(a.0).and_then(|l| l.text.get(a.1.min(b.1)..a.1.max(b.1))).unwrap_or_default().to_owned();
        let said = format!("Copied {} characters", text.chars().count());
        return (text, said);
    }
    let range = a.0.min(b.0).min(last)..=a.0.max(b.0).min(last);
    let rows = lines.get(range).unwrap_or_default();
    let picked: Vec<String> = rows.iter().map(copy_line).collect();
    let mut said = if picked.len() == 1 { "Copied the line".to_owned() } else { format!("Copied {} lines", picked.len()) };
    // The list holds only the start of a cut line: say so, and where the rest is.
    match rows.iter().filter(|l| !l.open.is_empty() && !l.expanded).count() {
        0 => {}
        1 if picked.len() == 1 => said.push_str(", cut short: Copy line under it copies all of it"),
        n => said.push_str(&format!(", {n} cut short: Copy line under one copies all of it")),
    }
    (picked.join("\n"), said)
}

/// A shown time as time first, then its day: `Fri 04 Dec 2026 03:14:00.001`
/// gives `03:14:00.001` and `Fri 04 Dec 2026`. Other text stays one line.
fn stamp_lines(time: &str) -> impl Iterator<Item = &str> {
    let (day, clock) = match time.rsplit_once(' ') {
        Some((d, c)) if c.contains(':') => (Some(d), c),
        _ => (None, time),
    };
    std::iter::once(clock).chain(day)
}

/// One half of the find steps: an arrow, 32 px square, a line between the two.
fn step(p: &'static Palette, id: String, arrow: &'static str, second: bool) -> gpui::Stateful<Div> {
    let card = p.surface_card;
    div()
        .id(gpui::SharedString::from(id))
        .tab_index(0)
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_sm()
        .text_color(rgb(p.text))
        .when(second, |d| d.border_l_1().border_color(rgb(p.border)))
        .hover(move |h| h.bg(rgb(card)))
        .child(arrow)
}

/// Width for a column of `chars` characters of small text, within bounds.
/// A log line's source as it is drawn: `pod/container` as two lines, anything else as one.
fn source_parts(s: &str) -> impl Iterator<Item = &str> {
    let (a, b) = s.split_once('/').map_or((s, None), |(a, b)| (a, Some(b)));
    std::iter::once(a).chain(b).filter(|p| !p.is_empty())
}

/// `s` in at most `n` characters, its middle cut out: a pod's name differs at its end.
fn middle_cut(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n || n < 3 {
        return s.to_owned();
    }
    let head = (n - 1) / 2;
    let tail = n - 1 - head;
    s.chars().take(head).chain(std::iter::once('\u{2026}')).chain(s.chars().skip(count - tail)).collect()
}

/// The most characters a tab's label shows before it ends in "…".
const TAB_CHARS: usize = 32;

/// `s` in at most `n` characters, cut at its end with "…".
fn end_cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n || n < 2 {
        return s.to_owned();
    }
    s.chars().take(n - 1).collect::<String>().trim_end().chars().chain(std::iter::once('\u{2026}')).collect()
}

fn chars_width(chars: usize, min: f32, max: f32) -> f32 {
    (chars as f32 * 7.2 + 8.).clamp(min, max)
}

impl Pages {
    /// Stops an extension that was switched off, removed or updated.
    pub fn stop(&mut self, id: &str) {
        self.runners.remove(id);
        self.tab_find.take_if(|(k, ..)| k.0 == id);
        self.pages.retain(|(ext, _), _| ext != id);
        self.inputs.retain(|((ext, _), ..), _| ext != id);
        // With the boxes gone, so is what they were given: a box made again
        // takes its value, rather than staying empty and sending that.
        self.given.retain(|((ext, _), ..), _| ext != id);
        self.live.retain(|((ext, _), _), _| ext != id);
        self.live_typed.retain(|((ext, _), _), _| ext != id);
        self.live_pending.retain(|((ext, _), _)| ext != id);
        self.live_sent.retain(|((ext, _), _), _| ext != id);
        self.searches.retain(|((ext, _), _), _| ext != id);
        self.scope.retain(|(ext, _), _| ext != id);
        self.found.retain(|(ext, _), _| ext != id);
        self.scrolls.retain(|(ext, _), _| ext != id);
        if self.current.as_ref().is_some_and(|(ext, _)| ext == id) {
            self.current = None;
        }
    }
}

fn status_color(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.green,
        Status::Warning => p.amber,
        Status::Error => p.danger,
        Status::Neutral => p.muted,
    }
}

impl Workspace {
    /// Makes the code of every switched-on extension with views ready, running
    /// none of it, so a view opens at once when first clicked.
    pub(crate) fn warm_extensions(&mut self) {
        for i in self.extensions.installed.iter().filter(|i| i.enabled && !i.manifest.views.is_empty()) {
            let id = &i.manifest.id;
            if !self.extensions.pages.runners.contains_key(id) {
                let r = start_runner(id, i.manifest.capabilities.clone());
                r.warm();
                self.extensions.pages.runners.insert(id.clone(), r);
            }
        }
    }

    /// Opens an extension's view, starting its code the first time.
    pub(crate) fn show_extension_view(&mut self, key: Key, cx: &mut Context<Self>) {
        self.view = View::ExtensionView;
        self.extensions.pages.current = Some(key.clone());
        if !self.extensions.pages.pages.contains_key(&key) {
            self.extension_call(key, None, cx);
        }
        if !self.extensions.pages.ticking {
            self.extensions.pages.ticking = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(FOLLOW_EVERY).await;
                    if this.update(cx, |this, cx| this.follow_log(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// Sends the live log's event of the view on screen, unless a call is running.
    fn follow_log(&mut self, cx: &mut Context<Self>) {
        if self.view != View::ExtensionView {
            return;
        }
        let Some(key) = self.extensions.pages.current.clone() else { return };
        let Some(page) = self.extensions.pages.pages.get(&key).filter(|p| p.calls == 0) else { return };
        let Some(Ok(tree)) = &page.tree else { return };
        if let Some(event) = tick_of(tree) {
            self.call(key, Some((event, String::new())), true, cx);
        }
    }

    /// Sends `event` (when given) and draws the view again, off the UI thread.
    fn extension_call(&mut self, key: Key, event: Option<(String, String)>, cx: &mut Context<Self>) {
        self.call(key, event, false, cx);
    }

    fn call(&mut self, key: Key, event: Option<(String, String)>, quiet: bool, cx: &mut Context<Self>) -> u64 {
        if !quiet {
            self.extensions.pages.copied_cell = None;
            self.extensions.pages.copied.remove(&key);
            self.extensions.pages.picked.remove(&key);
        }
        let (ext, view) = key.clone();
        let Some(installed) = self.extensions.installed.iter().find(|i| i.manifest.id == ext && i.enabled) else { return 0 };
        let capabilities = installed.manifest.capabilities.clone();
        let pages = &mut self.extensions.pages;
        pages.calls += 1;
        let seq = pages.calls;
        let runner = pages.runners.entry(ext.clone()).or_insert_with(|| start_runner(&ext, capabilities));
        let sending = event.clone().filter(|_| !quiet);
        let sent = event.map(|(id, value)| runner.event(&view, &id, &value));
        let drawn_after = runner.render(&view);
        pages.pages.entry(key.clone()).or_default().started(sending, quiet);
        if !quiet {
            cx.notify();
            // Still running then: the page says so.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BUSY_AFTER).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let failed = match sent {
                Some(rx) => rx.await.unwrap_or_else(|_| Err("The extension stopped.".into())).err(),
                None => None,
            };
            let tree = drawn_after.await.unwrap_or_else(|_| Err("The extension stopped.".into())).and_then(|json| Node::parse(&json));
            let _ = this.update(cx, |this, cx| {
                // A text field is made once and kept, so what the user typed stays across redraws.
                let (mut wanted, mut boxes, mut live) = (Vec::new(), Vec::new(), Vec::new());
                // A log that follows starts at its end; any other at its start.
                // A viewer reads from its top; a log keeps its newest lines at the bottom.
                let mut reads_down = false;
                if let Ok(t) = &tree {
                    this.extensions.pages.scope.insert(key.clone(), scope_of(t));
                    each(t, &mut |n| match n {
                        Node::Form { id, fields, change, .. } => {
                            wanted.extend(fields.iter().map(|f| (id.clone(), f.name.clone(), f.secret, f.value.clone(), (f.multiline, f.wrap, f.code, false, f.reveal, 0, f.fill))));
                            if let Some(event) = change {
                                live.push((id.clone(), Live::Form { event: event.clone(), names: fields.iter().map(|f| f.name.clone()).collect() }));
                            }
                        }
                        Node::Pairs { id, rows, .. } => {
                            for (i, r) in rows.iter().chain([&Pair { key: String::new(), value: String::new(), on: true, secret: None }]).enumerate() {
                                let secret = r.secret == Some(true);
                                wanted.push((id.clone(), format!("{i}:k"), false, r.key.clone(), (false, false, false, false, false, 0, false)));
                                wanted.push((id.clone(), format!("{i}:v"), secret, r.value.clone(), (false, false, false, false, secret, 0, false)));
                            }
                            live.push((id.clone(), Live::Pairs { event: id.clone(), ons: rows.iter().map(|r| r.on).collect(), secrets: rows.iter().map(|r| r.secret).collect() }));
                        }
                        Node::Table { id, search: Some(_), .. } | Node::Cards { id, search: Some(_), .. } => boxes.push(id.clone()),
                        Node::Log { .. } => boxes.push(LOG.to_owned()),
                        Node::Viewer { .. } => {
                            reads_down = true;
                            boxes.push(LOG.to_owned());
                        }
                        _ => {}
                    });
                }
                // Primitive inputs and scrolls, made once and kept like a form's.
                let mut prim_scrolls = Vec::new();
                let first_input = wanted.len();
                if let Ok(t) = &tree {
                    Self::primitive_parts(t, &mut wanted, &mut live, &mut prim_scrolls);
                }
                for id in prim_scrolls {
                    this.extensions.pages.prim_scrolls.entry((key.clone(), id)).or_default();
                }
                // A primitive input that was not on screen takes the focus with its text selected, as a find field opened with Cmd+F or a rename should; a bare one, always there, does not.
                let now: Vec<_> = wanted[first_input..].iter().map(|(form, name, _, value, flags)| ((key.clone(), this.extensions.pages.scoped(&key, form), name.clone()), value.clone(), flags.3)).collect();
                let fresh: Vec<_> = now.iter().filter(|(k, _, bare)| !bare && !this.extensions.pages.prim_shown.contains(k)).map(|(k, v, _)| (k.clone(), v.clone())).collect();
                this.extensions.pages.prim_shown.retain(|(k, ..)| *k != key);
                this.extensions.pages.prim_shown.extend(now.into_iter().map(|(k, ..)| k));
                // Copy line on a cut line: the extension has sent it whole now.
                if let (Ok(t), Some((at, open))) = (&tree, this.extensions.pages.pending_copy.clone())
                    && at == key
                {
                    let mut whole = None;
                    each(t, &mut |n| {
                        if let Node::Log { lines, .. } = n {
                            whole = whole.take().or_else(|| lines.iter().find(|l| l.open == open && l.expanded).map(|l| l.text.clone()));
                        }
                    });
                    if let Some(text) = whole {
                        let said = format!("Copied the line, {} characters", text.chars().count());
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        this.extensions.pages.copied.insert(key.clone(), said);
                        this.extensions.pages.pending_copy = None;
                    }
                }
                for (form, l) in live {
                    let sid = this.extensions.pages.scoped(&key, &form);
                    this.extensions.pages.live.insert((key.clone(), sid), l);
                }
                // `variables` nodes: the page's text boxes mark `{{name}}` against
                // them, a later node's value over an earlier one's of the same name.
                let (mut variables, mut variable_change) = (None::<(Vec<(String, String, String)>, String)>, None);
                if let Ok(t) = &tree {
                    each(t, &mut |n| {
                        if let Node::Variables { values, scope, change } = n {
                            // A name with no value is said to be missing from the first.
                            let all = &mut variables.get_or_insert_with(|| (Vec::new(), scope.clone())).0;
                            for v in values.iter().filter(|v| v.on) {
                                all.retain(|(k, ..)| *k != v.key);
                                all.push((v.key.clone(), v.value.clone(), scope.clone()));
                            }
                            variable_change = change.clone().or(variable_change.take());
                        }
                    });
                }
                // An edited value goes to the extension as `{"key", "value"}`.
                let edit_variable = variable_change.map(|event| {
                    let (page, at) = (cx.entity().downgrade(), key.clone());
                    Rc::new(move |name: String, value: String, cx: &mut gpui::App| {
                        let value = serde_json::json!({ "key": name, "value": value }).to_string();
                        let _ = page.update(cx, |this, cx| this.extension_call(at.clone(), Some((event.clone(), value)), cx));
                    }) as crate::ui::text_input::EditVariable
                });
                let compact = this.compact(&key);
                for (form, name, secret, value, (multiline, wrap, code, bare, reveal, lines, fill)) in wanted {
                    let k = (key.clone(), this.extensions.pages.scoped(&key, &form), name);
                    if !this.extensions.pages.inputs.contains_key(&k) {
                        let input = cx.new(|cx| TextInput::new(secret, cx).multiline(multiline).wrap(wrap).code(code).max_lines(lines).fill(fill).bare(bare).revealable(reveal));
                        // Typing in a live form sends its fields once the typing stops.
                        let (at, field, mut last) = ((k.0.clone(), k.1.clone()), k.2.clone(), value.clone());
                        cx.observe(&input, move |this, input, cx| {
                            let text = input.read(cx).text();
                            if text != last {
                                let was_empty = last.is_empty();
                                last = text;
                                this.live_edit(at.clone(), &field, was_empty, cx);
                            }
                        })
                        .detach();
                        this.extensions.pages.inputs.insert(k.clone(), input);
                    }
                    let pages = &mut this.extensions.pages;
                    let input = pages.inputs[&k].clone();
                    input.update(cx, |i, cx| {
                        i.dense = compact && !bare && !multiline;
                        i.set_masked(secret, reveal, cx);
                        i.set_variables(variables.clone().map(|(values, scope)| crate::ui::text_input::Variables { values, scope }), cx);
                        i.on_edit_variable(edit_variable.clone());
                    });
                    // A new value replaces the text; the same text, sent back after a change, leaves the cursor be.
                    let stale = pages.live_sent.get(&(k.0.clone(), k.1.clone())).is_some_and(|&sent| seq < sent);
                    if !stale && pages.given.get(&k) != Some(&value) {
                        if input.read(cx).text() != value {
                            input.update(cx, |i, _| {
                                i.set_text(&value);
                                // Code given anew reads from its first line, as a file opened does.
                                if multiline && code {
                                    i.move_to_start();
                                }
                            });
                        }
                        pages.given.insert(k, value);
                    }
                }
                for (k, value) in &fresh {
                    if let Some(input) = this.extensions.pages.inputs.get(k) {
                        input.update(cx, |i, _| {
                            i.set_text(value);
                            i.select_everything();
                        });
                    }
                }
                if let Some(handle) = fresh.first().and_then(|(k, _)| this.extensions.pages.inputs.get(k)).map(|i| i.read(cx).focus_handle(cx)) {
                    cx.defer(move |cx| {
                        if let Some(w) = cx.active_window() {
                            let _ = w.update(cx, |_, window, _| window.focus(&handle));
                        }
                    });
                }
                for b in boxes {
                    let k = (key.clone(), this.extensions.pages.scoped(&key, &b));
                    if !this.extensions.pages.searches.contains_key(&k) {
                        let input = cx.new(|cx| TextInput::new(false, cx));
                        // Typing redraws the rows or matches here, and starts at the first match.
                        // Only a change of text: focus and the cursor notify as well.
                        let (view, mut last) = (key.clone(), String::new());
                        cx.observe(&input, move |this, input, cx| {
                            let text = input.read(cx).text();
                            if text != last {
                                last = text;
                                this.extensions.pages.found.remove(&view);
                            }
                            cx.notify();
                        })
                        .detach();
                        if b == LOG {
                            this.extensions.pages.scrolls.entry(key.clone()).or_insert_with(|| LogScroll { handle: ListState::new(0, if reads_down { ListAlignment::Top } else { ListAlignment::Bottom }, px(600.)), lens: RefCell::default(), first: RefCell::default(), target: RefCell::default(), aim: Rc::default() });
                        }
                        this.extensions.pages.searches.insert(k, input);
                    }
                }
                this.extensions.pages.nav_pending.remove(&key);
                // Steps that go on: the next one runs while these show.
                let mut next = None;
                if let (Ok(t), None) = (&tree, &failed) {
                    each(t, &mut |n| {
                        if let Node::Steps { next: Some(e), .. } = n {
                            next.get_or_insert_with(|| e.clone());
                        }
                    });
                }
                let again = key.clone();
                let page = this.extensions.pages.pages.entry(key).or_default();
                page.ended(quiet);
                if let Some(k) = ssh_exec::take_pending() {
                    this.extensions.pages.host_key = Some(k);
                }
                page.drawn += 1;
                page.tree = Some(match failed {
                    Some(e) => Err(e),
                    None => tree,
                });
                page.boxes.clear();
                if let Some(Ok(t)) = &page.tree {
                    each(t, &mut |n| {
                        if matches!(n, Node::Box { .. }) {
                            let at = page.boxes.len();
                            page.boxes.insert(n as *const Node as usize, at);
                        }
                    });
                }
                cx.notify();
                if let Some(e) = next {
                    this.call(again, Some((e, String::new())), true, cx);
                }
            });
        })
        .detach();
        seq
    }

    /// Whether the view is drawn at the smaller sizes, by its manifest.
    fn compact(&self, key: &Key) -> bool {
        self.extensions.installed.iter().find(|i| i.manifest.id == key.0).and_then(|i| i.manifest.views.iter().find(|v| v.id == key.1)).is_some_and(|v| v.compact)
    }

    /// Whether the view asked for the Console bar at its foot.
    fn has_console(&self, key: &Key) -> bool {
        self.extensions
            .installed
            .iter()
            .find(|i| i.manifest.id == key.0)
            .and_then(|i| i.manifest.views.iter().find(|v| v.id == key.1))
            .is_some_and(|v| v.console)
    }

    /// Places the web pages' native views after the frame is drawn; drawn last.
    /// `covered`: something of the window's own is open over everything.
    pub(crate) fn web_sync(&self, covered: bool) -> impl IntoElement + use<> {
        let pages = &self.extensions.pages;
        pages.web.retain(|k| pages.pages.get(k).and_then(|p| p.tree.as_ref()).is_some_and(|t| t.as_ref().is_ok_and(|t| {
            let mut web = false;
            each(t, &mut |n| web |= matches!(n, Node::Web { .. }));
            web
        })));
        // ponytail: a native view cannot sit under GPUI's drawing, so menus, dialogs and floating boxes hide it; toasts and tooltips go under it.
        let dialog = pages.current.as_ref().and_then(|k| pages.pages.get(k)).and_then(|p| p.tree.as_ref()).is_some_and(|t| t.as_ref().is_ok_and(|t| {
            let mut found = false;
            each(t, &mut |n| found |= matches!(n, Node::Dialog { .. } | Node::Confirm { .. }) || matches!(n, Node::Box { style, .. } if style.float));
            found
        }));
        let open = pages.open_select.is_some() || pages.tree_menu.is_some() || pages.hotbar_menu.is_some() || pages.tab_find.is_some() || pages.range_panel.is_some() || pages.range_dialog.is_some() || pages.host_key.is_some();
        pages.web.sync(covered || dialog || open)
    }

    pub(crate) fn extension_page_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(key) = self.extensions.pages.current.clone() else { return div().into_any_element() };
        let label = self
            .extensions
            .installed
            .iter()
            .find(|i| i.manifest.id == key.0)
            .and_then(|i| i.manifest.views.iter().find(|v| v.id == key.1))
            .map_or_else(|| key.1.clone(), |v| v.label.clone());
        let c = self.compact(&key);
        let z = sizes(c);
        let page = self.extensions.pages.pages.get(&key);
        let busy = page.is_some_and(Page::busy);
        let tree = page.and_then(|p| p.tree.as_ref());
        // A split fills the page, each side scrolling on its own; anything else scrolls as one.
        if let Some(Ok(Node::Split { side, main, toggle, icon })) = tree {
            return self.header(&label, p, cx).when(c, |d| d.text_size(px(z.text))).relative().size_full().flex().flex_col().children(self.range_dialog_view(p, cx)).child(div().flex_1().min_h_0().flex().px_5().pb_5().child(self.split(&key, side, main, (toggle.as_deref(), icon.as_deref().and_then(Glyph::named)), p, cx).size_full())).when(self.has_console(&key), |d| d.children(self.console_view(&key.0, p, cx)).children(self.status_bar(&key.0, p, cx))).children(self.confirm_view(&key, p, cx)).into_any_element();
        }
        // A hotbar runs down the page's left; beside it, its view laid out as above.
        if let Some(Ok(Node::Hotbar { id, items, selected, add, main })) = tree {
            let beside = match main.as_ref() {
                Node::Split { side, main, toggle, icon } => self.split(&key, side, main, (toggle.as_deref(), icon.as_deref().and_then(Glyph::named)), p, cx).flex_1().min_w_0().h_full().into_any_element(),
                other if connecting(other) => self.centred(&key, other, p, cx).flex_1().min_w_0().h_full().into_any_element(),
                other => div().id("ext-view").flex_1().min_w_0().h_full().overflow_y_scroll().flex().flex_col().gap_4().child(self.ext_node(&key, other, p, cx)).into_any_element(),
            };
            let row = div().flex_1().min_h_0().flex().gap_5().pl_2().pr_5().pb_5().child(self.hotbar(&key, id, items, selected.as_deref(), *add, p, cx)).child(beside);
            return self.header(&label, p, cx).when(c, |d| d.text_size(px(z.text))).relative().size_full().flex().flex_col().children(self.range_dialog_view(p, cx)).child(row).when(self.has_console(&key), |d| d.children(self.console_view(&key.0, p, cx)).children(self.status_bar(&key.0, p, cx))).children(self.confirm_view(&key, p, cx)).into_any_element();
        }
        let body = match tree {
            Some(Ok(tree)) if connecting(tree) => self.centred(&key, tree, p, cx).flex_1().into_any_element(),
            Some(Ok(tree)) => self.ext_node(&key, tree, p, cx),
            Some(Err(e)) => {
                let retry = key.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("The extension could not draw this view"))
                    .child(div().text_sm().text_color(rgb(p.muted)).child(e.clone()))
                    .child(div().child(button(p, "ext-retry", "Try again", false).on_click(cx.listener(move |this, _, _, cx| this.extension_call(retry.clone(), None, cx)))))
                    .into_any_element()
            }
            // Code made ready at launch answers at once; only a slow start says so.
            None => div().text_sm().text_color(rgb(p.muted)).when(busy, |d| d.child(format!("Starting {label}\u{2026}"))).into_any_element(),
        };
        self.header(&label, p, cx).when(c, |d| d.text_size(px(z.text))).relative().size_full().flex().flex_col().children(self.range_dialog_view(p, cx)).child(div().id("ext-view").flex_1().min_h_0().overflow_y_scroll().p_5().pt_0().flex().flex_col().gap_4().child(body)).when(self.has_console(&key), |d| d.children(self.console_view(&key.0, p, cx)).children(self.status_bar(&key.0, p, cx))).children(self.confirm_view(&key, p, cx)).into_any_element()
    }

    /// The page's question, if it asks one, in a dialog over the whole page.
    fn confirm_view(&self, key: &Key, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Ok(tree)) = self.extensions.pages.pages.get(key).and_then(|p| p.tree.as_ref()) else { return None };
        // A dialog: its nodes in Portix's own dialog card, Close or Escape sending its id.
        let mut dialog = None;
        each(tree, &mut |n| {
            if let Node::Dialog { id, title, children, width } = n {
                dialog.get_or_insert((id.clone(), title.clone(), children, *width));
            }
        });
        if let Some((id, title, children, width)) = dialog {
            let shut = |k: Key, id: String| cx.listener(move |this: &mut Workspace, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((id.clone(), String::new())), cx));
            let close = button(p, "ext-dialog-close", "Close", false).on_click(shut(key.clone(), id.clone()));
            let body: Vec<AnyElement> = children.iter().map(|c| self.ext_node(key, c, p, cx)).collect();
            let (k, id) = (key.clone(), id.clone());
            let card = crate::ui::dialogs::overlay_wide(p, width.unwrap_or(640.).clamp(240., 1200.), title, body, [close]);
            return Some(
                div()
                    .absolute()
                    .inset_0()
                    .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| {
                        if e.keystroke.key == "escape" {
                            this.extension_call(k.clone(), Some((id.clone(), String::new())), cx);
                        }
                    }))
                    .child(card)
                    .into_any_element(),
            );
        }
        let mut found = None;
        each(tree, &mut |n| {
            if let Node::Confirm { id, title, text, confirm } = n {
                found.get_or_insert_with(|| (id.clone(), title.clone(), text.clone(), confirm.clone()));
            }
        });
        let (id, title, text, confirm) = found?;
        let send = |value: &'static str| {
            let (k, id) = (key.clone(), id.clone());
            cx.listener(move |this, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((id.clone(), value.into())), cx))
        };
        let buttons = [button(p, "ext-confirm-no", "Cancel", false).on_click(send("")), button(p, "ext-confirm-yes", &confirm, true).on_click(send("yes"))];
        let body = [div().text_sm().text_color(rgb(p.muted)).child(text).into_any_element()];
        Some(crate::ui::dialogs::overlay(p, title, body, buttons).into_any_element())
    }

    /// The page with the view's name on top; the body goes after it.
    /// A connection screen: a card in the middle of the space it is given.
    fn centred(&self, key: &Key, n: &Node, p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let card = div().w_full().max_w(px(780.)).p_6().rounded(px(8.)).border_1().border_color(rgb(p.border)).bg(rgb(p.surface)).child(self.ext_node(key, n, p, cx));
        div().id("ext-connect").overflow_y_scroll().flex().items_center().justify_center().p_4().child(card)
    }

    fn header(&self, label: &str, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        div().children(self.host_key_bar(p, cx)).child(
            div()
                .p_5()
                .pb_4()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(label.to_owned()))
                .child(div().flex_1()),
        )
    }

    /// A thin bar along the page's foot, as an editor's status bar: the console
    /// opens from here, just above it, and the bar says how many errors it holds.
    /// Always there once the extension runs, so the page never shifts when it logs.
    fn status_bar(&self, ext: &str, p: &'static Palette, cx: &mut Context<Self>) -> Option<Div> {
        let pages = &self.extensions.pages;
        let errors = pages.runners.get(ext)?.console.lock().unwrap().lines.iter().filter(|l| l.error).count();
        let open = pages.console_open.contains(ext);
        let ext_id = ext.to_owned();
        let toggle = div()
            .id("ext-console")
            .h_full()
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .text_xs()
            .text_color(rgb(if open { p.text } else { p.muted }))
            .hover(|h| h.bg(rgb(p.surface_card)).text_color(rgb(p.text)))
            .tooltip(portix_ui::tooltip(if open { "Hide the console".into() } else { "Show what the extension logged".into() }))
            .child("Console")
            .when(errors > 0, |d| d.child(div().px_1p5().rounded(px(8.)).bg(portix_ui::alpha(p.danger, 0.15)).text_color(rgb(p.danger)).child(if errors == 1 { "1 error".to_owned() } else { format!("{errors} errors") })))
            .child(gpui::img(crate::ui::icons::glyph(if open { Glyph::ArrowDropDown } else { Glyph::ArrowDropUp }, p.muted)).size(px(14.)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let open = &mut this.extensions.pages.console_open;
                if !open.remove(&ext_id) {
                    open.insert(ext_id.clone());
                }
                cx.notify();
            }));
        Some(div().flex_none().h(px(24.)).px_3().flex().items_center().justify_end().border_t_1().border_color(rgb(p.border)).bg(rgb(p.surface)).child(toggle))
    }

    /// The console under the page: what the extension logged and how its calls failed, oldest first.
    /// A line shows its time and first line; a click opens the rest under it. Its top edge drags its height.
    fn console_view(&self, ext: &str, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pages = &self.extensions.pages;
        if !pages.console_open.contains(ext) {
            return None;
        }
        let console = pages.runners.get(ext).map(|r| r.console.clone());
        let hide = ext.to_owned();
        let mut rows = Vec::new();
        let mut errors = 0;
        if let Some(console) = &console {
            let console = console.lock().unwrap();
            let newest = console.lines.back().map(|l| l.id);
            if newest != pages.console_seen.get() {
                pages.console_seen.set(newest);
                let scroll = pages.console_scroll.clone();
                cx.defer(move |_| scroll.scroll_to_bottom());
            }
            for line in &console.lines {
                errors += usize::from(line.error);
                let (first, rest) = line.text.split_once('\n').unwrap_or((&line.text, ""));
                let key = (ext.to_owned(), line.id);
                let opened = pages.console_opened.contains(&key);
                // Drawn, not typed: Linux's bundled font has no triangles, and a fallback's are the wrong size.
                let caret = (!rest.is_empty()).then(|| gpui::img(crate::ui::icons::glyph(if opened { Glyph::ArrowDropDown } else { Glyph::ArrowRight }, p.muted)).size(px(14.)));
                let color = if line.error { p.danger } else { p.text };
                let head = div()
                    .flex()
                    .gap_2()
                    .px_3()
                    .py(px(3.))
                    .child(div().flex_none().w(px(14.)).flex().items_center().children(caret))
                    .child(div().flex_none().text_color(rgb(p.muted)).child(line.at.format("%H:%M:%S").to_string()))
                    .child(div().min_w_0().text_color(rgb(color)).child(first.to_owned()));
                rows.push(
                    div()
                        .id(("ext-console-line", line.id as usize))
                        .flex_none()
                        .font_family(crate::ui::MONO)
                        .when(line.error, |d| d.bg(portix_ui::alpha(p.danger, 0.10)))
                        .when(!line.error, |d| d.hover(|h| h.bg(rgb(p.surface_card))))
                        .when(!rest.is_empty(), |d| {
                            d.cursor_pointer().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let opened = &mut this.extensions.pages.console_opened;
                                if !opened.remove(&key) {
                                    opened.insert(key.clone());
                                }
                                cx.notify();
                            }))
                        })
                        .child(head)
                        // The rest, under the first line's text, with a guide down its left.
                        .when(opened, |d| d.child(div().ml(px(98.)).mr_3().mb_1p5().pl_3().border_l_1().border_color(rgb(p.border)).text_color(rgb(p.muted)).child(rest.to_owned()))),
                );
            }
        }
        let empty = rows.is_empty();
        let clear = ext.to_owned();
        let tool = |id: &'static str, icon: Glyph, tip: &'static str| {
            div()
                .id(id)
                .size(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|h| h.bg(rgb(p.surface_card)))
                .tooltip(portix_ui::tooltip(tip.into()))
                .child(gpui::img(crate::ui::icons::glyph(icon, p.muted)).size(px(16.)))
        };
        let badge = (errors > 0).then(|| {
            div().px_1p5().rounded(px(9.)).bg(portix_ui::alpha(p.danger, 0.15)).text_xs().text_color(rgb(p.danger)).child(if errors == 1 { "1 error".to_owned() } else { format!("{errors} errors") })
        });
        Some(
            div()
                .id("ext-console-panel")
                .flex_none()
                .relative()
                .h(px(if pages.console_height > 0. { pages.console_height } else { 240. }))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface))
                .on_drag_move(cx.listener(|this, e: &DragMoveEvent<DraggedConsole>, _, cx| {
                    let height = f32::from(e.bounds.bottom() - e.event.position.y);
                    this.extensions.pages.console_height = height.clamp(120., 640.);
                    cx.notify();
                }))
                // The top edge: dragged, it sets the height.
                .child(div().id("ext-console-edge").absolute().top(px(-3.)).left_0().right_0().h(px(6.)).cursor(CursorStyle::ResizeUpDown).on_drag(DraggedConsole, |d, _, _, cx| cx.new(|_| d.clone())))
                .child(
                    div()
                        .flex_none()
                        .h(px(36.))
                        .pl_3()
                        .pr_1p5()
                        .flex()
                        .items_center()
                        .gap_2()
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Console"))
                        .children(badge)
                        .child(div().flex_1())
                        .child(tool("ext-console-clear", Glyph::Delete, "Clear").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(r) = this.extensions.pages.runners.get(&clear) {
                                r.console.lock().unwrap().lines.clear();
                            }
                            cx.notify();
                        })))
                        .child(tool("ext-console-close", Glyph::Close, "Hide").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.extensions.pages.console_open.remove(&hide);
                            cx.notify();
                        }))),
                )
                .child(
                    div()
                        .id("ext-console")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&pages.console_scroll)
                        .flex()
                        .flex_col()
                        .py_1()
                        .text_xs()
                        .when(empty, |d| d.child(div().px_3().py_2().text_color(rgb(p.muted)).child("Nothing logged yet. What the extension logs, and any error, shows here.")))
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    /// Asks to trust a server an extension connects to for the first time,
    /// as Portix asks for its own connections. The host is not shown: only
    /// the key, which the server's admin can confirm.
    fn host_key_bar(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<Div> {
        let key = self.extensions.pages.host_key.clone()?;
        let trust = key.clone();
        Some(
            div()
                .m_5()
                .mb_0()
                .p_3()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.amber))
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Trust this server?"))
                .child(div().text_sm().text_color(rgb(p.muted)).child("Portix has not connected to it before. Trust it only if its key matches the one the server's admin gives you."))
                .child(div().text_xs().font_family(crate::ui::MONO).child(key.fingerprint.clone()))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(p, "ext-trust-key", "Trust and continue", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.extensions.pages.host_key = None;
                            // The error names the host, which is not shown here.
                            if crate::infra::ssh::backend::ssh::trust_host_key(trust.host.clone(), trust.port, trust.fingerprint.clone()).is_err() {
                                this.toast("Could not trust the server".into(), "Its key changed while Portix was asking. Try again.".into(), None, cx);
                            }
                            cx.notify();
                        })))
                        .child(button(p, "ext-distrust-key", "Don't trust", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.extensions.pages.host_key = None;
                            cx.notify();
                        }))),
                ),
        )
    }

    /// What a select or time range shows: the choice on its way to the
    /// extension while it works, else what the extension last drew.
    fn shown<'a>(&'a self, key: &Key, id: &str, choices: &'a [String], selected: Option<&'a str>) -> Option<&'a str> {
        match self.extensions.pages.pages.get(key).and_then(|p| p.sending.as_ref()) {
            Some((i, v)) if i == id && choices.contains(v) => Some(v.as_str()),
            _ => selected,
        }
    }

    /// A keystroke in a live form or `pairs` editor: its fields go to the
    /// extension once no other key follows for a moment, but the first key
    /// in the empty `pairs` row goes at once, so the next empty row shows up.
    fn live_edit(&mut self, at: (Key, String), field: &str, was_empty: bool, cx: &mut Context<Self>) {
        let Some(live) = self.extensions.pages.live.get(&at) else { return };
        let adds = matches!(live, Live::Pairs { ons, .. } if was_empty && field.split(':').next().and_then(|i| i.parse().ok()) == Some(ons.len()));
        let typed = self.extensions.pages.live_typed.entry(at.clone()).or_default();
        *typed += 1;
        if adds {
            return self.live_send(&at, None, cx);
        }
        let this_one = *typed;
        self.extensions.pages.live_pending.insert(at.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(350)).await;
            let _ = this.update(cx, |this, cx| {
                if this.extensions.pages.live_typed.get(&at) == Some(&this_one) {
                    this.live_send(&at, None, cx);
                }
            });
        })
        .detach();
    }

    /// Sends at once what was typed in `key`'s live forms and not sent yet,
    /// so a keystroke's event that follows sees it.
    pub(super) fn live_flush(&mut self, key: &Key, cx: &mut Context<Self>) {
        let pending: Vec<_> = self.extensions.pages.live_pending.iter().filter(|(k, _)| k == key).cloned().collect();
        for at in pending {
            // Its timer finds a newer keystroke and sends nothing.
            *self.extensions.pages.live_typed.entry(at.clone()).or_default() += 1;
            self.live_send(&at, None, cx);
        }
    }

    /// Sends what a live form or `pairs` editor holds now; for `pairs`,
    /// `change` turns a row on or off (`Ok`) or removes it (`Err`) first.
    fn live_send(&mut self, at: &(Key, String), change: Option<RowChange>, cx: &mut Context<Self>) {
        self.extensions.pages.live_pending.remove(at);
        let Some(live) = self.extensions.pages.live.get(at).cloned() else { return };
        // What goes out now comes back drawn; it must not replace keys typed meanwhile.
        let pages = &mut self.extensions.pages;
        for (k, input) in pages.inputs.iter().filter(|(k, _)| k.0 == at.0 && k.1 == at.1) {
            pages.given.insert(k.clone(), input.read(cx).text());
        }
        let text = |name: &str| self.extensions.pages.inputs.get(&(at.0.clone(), at.1.clone(), name.to_owned())).map(|i| i.read(cx).text()).unwrap_or_default();
        let (event, value) = match live {
            Live::Form { event, names } => (event, serde_json::Value::Object(names.iter().map(|n| (n.clone(), text(n).into())).collect()).to_string()),
            Live::Text { event } => (event, text("")),
            Live::Pairs { event, ons, secrets } => {
                // A new row has a lock when the others do.
                let lockable = secrets.iter().any(Option::is_some).then_some(false);
                let mut rows: Vec<Pair> = (0..=ons.len())
                    .map(|i| Pair { key: text(&format!("{i}:k")), value: text(&format!("{i}:v")), on: ons.get(i).copied().unwrap_or(true), secret: secrets.get(i).copied().unwrap_or(lockable) })
                    .collect();
                if rows.last().is_some_and(|r| r.key.is_empty() && r.value.is_empty()) {
                    rows.pop();
                }
                match change {
                    Some(RowChange::On(i)) => {
                        if let Some(r) = rows.get_mut(i) {
                            r.on = !r.on;
                        }
                    }
                    Some(RowChange::Secret(i)) => {
                        if let Some(r) = rows.get_mut(i) {
                            r.secret = Some(r.secret != Some(true));
                        }
                    }
                    Some(RowChange::Remove(i)) if i < rows.len() => drop(rows.remove(i)),
                    _ => {}
                }
                (event, serde_json::to_string(&rows).unwrap_or_default())
            }
        };
        let seq = self.call(at.0.clone(), Some((event, value)), true, cx);
        self.extensions.pages.live_sent.insert(at.clone(), seq);
    }

    /// Key and value rows to edit, each with an on box and a ×, and an empty one to add a row.
    #[allow(clippy::too_many_arguments)]
    fn pairs(&self, key: &Key, id: &str, rows: &[Pair], key_label: &str, value_label: &str, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let at = (key.clone(), self.extensions.pages.scoped(key, id));
        let cell = |name: String| self.extensions.pages.inputs.get(&(at.0.clone(), at.1.clone(), name)).cloned();
        let head = |text: &str| div().flex_1().min_w_0().text_xs().text_color(rgb(p.muted)).child(text.to_owned());
        // Locks only when the extension asks for them, so other tables keep their look.
        let lockable = rows.iter().any(|r| r.secret.is_some());
        let mut list = div().w_full().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(20.)).flex_none())
                .child(head(if key_label.is_empty() { "Key" } else { key_label }))
                .child(head(if value_label.is_empty() { "Value" } else { value_label }))
                .when(lockable, |d| d.child(div().w(px(28.)).flex_none()))
                .child(div().w(px(28.)).flex_none()),
        );
        for i in 0..=rows.len() {
            let (Some(k), Some(v)) = (cell(format!("{i}:k")), cell(format!("{i}:v"))) else { continue };
            let row = rows.get(i);
            let toggle = row.map(|r| {
                let at = at.clone();
                crate::ui::form_widgets::checkbox(p, &format!("x-{}-{id}-on-{i}", key.1), "", r.on, {
                    let this = cx.entity();
                    move |_, cx| this.update(cx, |this, cx| this.live_send(&at, Some(RowChange::On(i)), cx))
                })
            });
            let remove = row.map(|_| {
                let at = at.clone();
                div()
                    .id(gpui::SharedString::from(format!("x-{}-{id}-rm-{i}", key.1)))
                    .tab_index(0)
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(rgb(p.muted))
                    .hover(|d| d.bg(rgb(p.surface_dark)).text_color(rgb(p.text)))
                    .focus(|d| d.bg(rgb(p.surface_dark)).text_color(rgb(p.text)))
                    .child("\u{00d7}")
                    .tooltip(portix_ui::tooltip("Remove".into()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.live_send(&at, Some(RowChange::Remove(i)), cx)))
            });
            let lock = row.filter(|r| r.secret.is_some()).map(|r| {
                let (at, secret) = (at.clone(), r.secret == Some(true));
                let color = if secret { p.accent } else { p.muted };
                div()
                    .id(gpui::SharedString::from(format!("x-{}-{id}-secret-{i}", key.1)))
                    .tab_index(0)
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(p.surface_dark)))
                    .focus(|d| d.bg(rgb(p.surface_dark)))
                    .child(gpui::img(crate::ui::icons::glyph(Glyph::Lock, color)).size(px(16.)))
                    .tooltip(portix_ui::tooltip(if secret { "Secret: kept in the keychain. Click to make it plain" } else { "Make secret: kept in the keychain, shown as dots" }.into()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.live_send(&at, Some(RowChange::Secret(i)), cx)))
            });
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(20.)).flex_none().children(toggle))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(k))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(v))
                    .when(lockable, |d| d.child(div().w(px(28.)).flex_none().children(lock)))
                    .child(div().w(px(28.)).flex_none().children(remove)),
            );
        }
        list.into_any_element()
    }

    /// Whether the page drew its split with a line to drag (`toggle`): it opted
    /// into that look, with scrollbars set off from the line and full names
    /// in the tooltips of cut tree rows. Other pages keep theirs.
    pub(super) fn refined(&self, key: &Key) -> bool {
        matches!(self.extensions.pages.pages.get(key).and_then(|p| p.tree.as_ref()), Some(Ok(Node::Split { toggle: Some(_), .. })))
    }

    fn split(&self, key: &Key, side: &[Node], main: &[Node], (toggle, icon): (Option<&str>, Option<Glyph>), p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let busy = self.extensions.pages.pages.get(key).and_then(Page::busy_since);
        let row = div().id(gpui::SharedString::from(format!("x-{}-split", key.1))).flex();
        let main_col = {
            // A log fills the column and scrolls itself; anything else
            // scrolls the column, so a long page reaches its end.
            let has_log = fills(main);
            let column = div().id(gpui::SharedString::from(format!("x-{}-main", key.1))).relative().flex_1().min_w_0().h_full().flex().flex_col().gap_3();
            let column = if has_log { column } else { column.overflow_y_scroll().pb_6() };
            column.children(main.iter().map(|c| self.ext_node(key, c, p, cx))).when_some(busy, |d, since| d.child(busy_time(p, since)))
        };
        let width = self.extensions.pages.split_width.get(key).copied().unwrap_or(240.);
        let side_col = div()
            .id(gpui::SharedString::from(format!("x-{}-side", key.1)))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .map(|d| if toggle.is_some() { d.w(px(width)) } else { d.w(px(248.)).pr_5().border_r_1().border_color(rgb(p.border)) })
            .children(side.iter().map(|c| self.ext_node(key, c, p, cx)));
        let Some(toggle) = toggle else {
            // With nothing in `side`, as when the extension hides its list, `main` takes the width.
            return row.gap_5().when(!side.is_empty(), |d| d.child(side_col)).child(main_col);
        };
        // The line is dragged: to size the column, to the left to shut it, and
        // shut, it stays at the left to drag it open again. It runs flush down
        // the column's right edge; the strip to its right is where it is caught.
        let open = !side.is_empty();
        let (k, t, group) = (key.clone(), toggle.to_owned(), gpui::SharedString::from(format!("x-{}-split-line", key.1)));
        let (border, muted) = (p.border, p.muted);
        let line = div()
            .id(gpui::SharedString::from(format!("x-{}-split-edge", key.1)))
            .group(group.clone())
            .flex_none()
            .w(px(9.))
            .h_full()
            .flex()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_drag(DraggedSplit(key.clone()), |d, _, _, cx| cx.new(|_| d.clone()))
            .child(div().w(px(1.)).h_full().bg(rgb(border)).group_hover(group, move |h| h.w(px(2.)).bg(rgb(muted))));
        let (kw, tw) = (key.clone(), toggle.to_owned());
        row.on_drop(cx.listener(move |this, d: &DraggedSplit, _, cx| {
            // Let go open, the extension hears the width, to lay its column out for it.
            // Shut, nothing: an older extension takes any value but `shut` as open.
            let shown = matches!(this.extensions.pages.pages.get(&kw).and_then(|p| p.tree.as_ref()), Some(Ok(Node::Split { side, .. })) if !side.is_empty());
            if d.0 == kw
                && shown
                && let Some(w) = this.extensions.pages.split_width.get(&kw).copied()
            {
                this.extension_call(kw.clone(), Some((tw.clone(), format!("{w:.0}"))), cx);
            }
        }))
        .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedSplit>, _, cx| {
            if e.drag(cx).0 != k {
                return;
            }
            // From the row's left, where the column starts: the page's padding is outside the row.
            let at = f32::from(e.event.position.x - e.bounds.origin.x);
            // Near the left it shuts; pulled a little way out, it opens at once at its
            // narrowest and follows the pointer from there. The gap between the two keeps
            // it from flickering at the edge.
            let wanted = if open { at >= 40. } else { at > 48. };
            if wanted {
                let w = split_width(at, f32::from(e.bounds.size.width));
                let old = this.extensions.pages.split_width.insert(k.clone(), w);
                // Open, the extension hears the width as it goes, each 8 px, so its
                // column changes its layout under the pointer rather than on letting go.
                if open && old.is_none_or(|o| (o / 8.).floor() != (w / 8.).floor()) {
                    this.extension_call(k.clone(), Some((t.clone(), format!("{w:.0}"))), cx);
                }
            }
            if wanted != open {
                this.extension_call(k.clone(), Some((t.clone(), if wanted { "open" } else { "shut" }.into())), cx);
                // Opened, it hears its width too, so it is laid out for it from the first frame.
                if let Some(w) = this.extensions.pages.split_width.get(&k).copied().filter(|_| wanted) {
                    this.extension_call(k.clone(), Some((t.clone(), format!("{w:.0}"))), cx);
                }
            }
            cx.notify();
        }))
        .when(open, |d| d.child(side_col))
        .when_some(icon.filter(|_| !open), |d, g| {
            // Shut, its button stays where the column's top row ended, by the line.
            let (k, t) = (key.clone(), toggle.to_owned());
            d.child(
                div().flex_none().pt(px(4.)).child(
                    div()
                        .id(gpui::SharedString::from(format!("x-{}-split-open", key.1)))
                        .tab_index(0)
                        .p(px(5.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(p.surface_card)))
                        .tooltip(portix_ui::tooltip("Show the sidebar".into()))
                        .child(gpui::img(crate::ui::icons::glyph(g, p.muted)).size(px(16.)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((t.clone(), "open".into())), cx))),
                ),
            )
        })
        .child(line)
        .child(main_col.pl_3())
    }

    /// The hotbar's column of tiles: each a colored square with its letters,
    /// the one open ringed in the accent, and a + tile at the end.
    #[allow(clippy::too_many_arguments)]
    fn hotbar(&self, key: &Key, id: &str, items: &[HotbarItem], selected: Option<&str>, add: bool, p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let send = |value: String| {
            let (k, id) = (key.clone(), id.to_owned());
            cx.listener(move |this: &mut Workspace, _: &ClickEvent, _, cx| {
                this.extensions.pages.hotbar_menu = None;
                this.extension_call(k.clone(), Some((id.clone(), value.clone())), cx)
            })
        };
        // Ids by tile, so focus and tooltips follow a tile that moved.
        let ring = |on: bool, tile: &str| {
            div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-tile-{tile}", key.1)))
                .flex_none()
                .size(px(48.))
                .p(px(2.))
                .rounded(px(10.))
                .border_2()
                .border_color(if on { rgb(p.accent) } else { gpui::rgba(0) })
        };
        let (accent, muted, danger, page_bg, text) = (p.accent, p.muted, p.danger, p.bg, p.text);
        let tiles: Vec<_> = items.iter().enumerate().map(|(i, t)| {
            let (k, bar, tile) = (key.clone(), id.to_owned(), t.id.clone());
            let menu = (key.clone(), id.to_owned(), t.id.clone());
            let drop = (key.clone(), id.to_owned());
            let on = selected == Some(t.id.as_str());
            let group = gpui::SharedString::from(format!("x-{}-{id}-hover-{}", key.1, t.id));
            let (ck, cbar, cvalue) = (key.clone(), id.to_owned(), format!("remove:{}", t.id));
            // A tile closes as a tab does: an × at its corner while the pointer is on it.
            let close = div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-close-{}", key.1, t.id)))
                .absolute()
                .top(px(-4.))
                .left(px(-4.))
                .size(px(20.))
                .rounded_full()
                // The text color on a ring of the page's: it stands out on any tile and either theme.
                .border_2()
                .border_color(rgb(page_bg))
                .bg(rgb(text))
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(page_bg))
                .cursor_pointer()
                .invisible()
                .group_hover(group.clone(), |s| s.visible())
                .hover(move |s| s.bg(rgb(danger)).text_color(rgb(0xffffff)))
                .tooltip(portix_ui::tooltip("Close".into()))
                .child("\u{d7}")
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.extensions.pages.hotbar_menu = None;
                    this.extension_call(ck.clone(), Some((cbar.clone(), cvalue.clone())), cx)
                }));
            let tip = if t.alert.is_empty() { t.title.clone() } else { format!("{}\n{}", t.title, t.alert) };
            ring(on, &t.id)
                .group(group)
                .relative()
                .tab_index(0)
                .tooltip(portix_ui::tooltip(tip.into()))
                .cursor_pointer()
                // The ring shows where Tab is, not the tile clicked last, or two
                // tiles would look chosen; a click puts focus back on the window.
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _: &gpui::MouseDownEvent, window, _| {
                    window.prevent_default();
                    window.focus(&this.root_focus);
                }))
                .when(!on, |d| d.focus(move |f| f.border_color(rgb(muted))))
                .on_click(send(format!("open:{}", t.id)))
                .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                    this.extensions.pages.hotbar_menu = Some((menu.0.clone(), menu.1.clone(), menu.2.clone(), e.position));
                    cx.notify();
                }))
                // Dragged onto another tile, it takes that tile's place.
                .on_drag(DraggedTile { key: k, bar, tile }, |_, _, _, cx| cx.new(|_| DraggedTile::preview()))
                .drag_over::<DraggedTile>(move |s, _, _, _| s.border_color(rgb(accent)))
                .on_drop(cx.listener(move |this, d: &DraggedTile, _, cx| {
                    if (&d.key, d.bar.as_str()) == (&drop.0, drop.1.as_str()) {
                        this.extension_call(d.key.clone(), Some((d.bar.clone(), format!("move:{}:{i}", d.tile))), cx);
                    }
                }))
                .child(
                    div()
                        .size_full()
                        .rounded(px(8.))
                        .bg(rgb(t.color & 0xffffff))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xffffff))
                        .child(t.short.clone()),
                )
                // Something failed there last: a dot at the corner, ringed in the page's color.
                .when(!t.alert.is_empty(), |d| {
                    d.child(div().absolute().top(px(-1.)).right(px(-1.)).size(px(12.)).rounded_full().border_2().border_color(rgb(page_bg)).bg(rgb(danger)))
                })
                .child(close)
        }).collect();
        let plus = add.then(|| {
            ring(false, "+")
                .tab_index(0)
                .tooltip(portix_ui::tooltip("Add".into()))
                .cursor_pointer()
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _: &gpui::MouseDownEvent, window, _| {
                    window.prevent_default();
                    window.focus(&this.root_focus);
                }))
                .focus(move |f| f.border_color(rgb(muted)))
                .on_click(send("add".into()))
                .child(div().size_full().rounded(px(8.)).border_1().border_color(rgb(p.border)).flex().items_center().justify_center().child(gpui::img(crate::ui::icons::glyph(crate::ui::icons::Glyph::Add, p.muted)).size(px(20.))))
        });
        div()
            .id(gpui::SharedString::from(format!("x-{}-{id}", key.1)))
            .w(px(56.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .border_r_1()
            .border_color(rgb(p.border))
            .children(tiles)
            .children(plus)
            .children(self.hotbar_menu_view(key, id, p, cx))
    }

    /// The menu a right click on a tile opens.
    fn hotbar_menu_view(&self, key: &Key, id: &str, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (k, bar, tile, at) = self.extensions.pages.hotbar_menu.clone().filter(|(k, b, ..)| k == key && b == id)?;
        let row = div()
            .id("hotbar-remove")
            .px_2()
            .h(px(28.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_sm()
            .text_color(rgb(p.text))
            .hover(|h| h.bg(rgb(p.selected_soft)))
            .child("Close")
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.extensions.pages.hotbar_menu = None;
                this.extension_call(k.clone(), Some((bar.clone(), format!("remove:{tile}"))), cx)
            }));
        let menu = div()
            .occlude()
            .min_w(px(180.))
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.extensions.pages.hotbar_menu = None;
                cx.notify();
            }))
            .child(row);
        Some(gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(1).into_any_element())
    }

    /// What a select's open list shows under its options: its note while it
    /// has none, then its actions, each with its hint under it.
    fn select_foot(&self, key: &Key, id: &str, note: Option<&str>, actions: &[portix_extension::ui::SelectAction], p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let note = note.filter(|n| !n.is_empty()).map(|n| div().px_3().py(px(6.)).text_sm().text_color(rgb(p.muted)).child(n.to_owned()));
        let rows = actions.iter().enumerate().map(|(i, a)| {
            let (k, aid, file) = (key.clone(), a.id.clone(), a.file);
            div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-action-{i}", key.1)))
                .tab_index(0)
                .flex()
                .flex_col()
                .gap(px(2.))
                .px_3()
                .py(px(6.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|h| h.bg(rgb(p.selected)))
                .focus(|f| f.bg(rgb(p.selected)))
                .child(div().text_sm().text_color(rgb(p.text)).child(a.label.clone()))
                .when(!a.hint.is_empty(), |d| d.child(div().text_xs().text_color(rgb(p.muted)).child(a.hint.clone())))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.extensions.pages.open_select = None;
                    this.extensions.pages.select_search = None;
                    if file {
                        Self::pick_file(k.clone(), aid.clone(), Pick::Text, None, cx);
                    } else {
                        this.extension_call(k.clone(), Some((aid.clone(), String::new())), cx);
                    }
                }))
        });
        let rows = div().flex().flex_col().p_1().children(rows);
        div()
            .flex()
            .flex_col()
            .children(note.map(|n| div().p_1().child(n)))
            .when(!actions.is_empty(), |d| d.child(rows.border_t_1().border_color(rgb(p.border))))
            .into_any_element()
    }

    /// A dropdown with its label: above it, or beside it in a row of controls.
    #[allow(clippy::too_many_arguments)]
    fn select(&self, key: &Key, id: &str, label: &str, options: &[String], selected: Option<&str>, colors: &[portix_extension::ui::Token], search: bool, (note, actions): (&str, &[portix_extension::ui::SelectAction]), inline: bool, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let open = self.extensions.pages.open_select.as_ref() == Some(&(key.clone(), id.to_owned()));
        // More than a screenful gets a search box, as does one that asks; Enter picks the first match.
        // With nothing to choose from, there is nothing to search.
        let many = (search || options.len() > 8) && !options.is_empty();
        let (k1, k2, id1, id2, opts) = (key.clone(), key.clone(), id.to_owned(), id.to_owned(), options.to_vec());
        let dense = self.compact(key);
        let search = self.extensions.pages.select_search.clone().filter(|_| open && many).map(|input| {
            let query = input.read(cx).text();
            let first = matching_options(options, &query).first().map(|(i, _)| *i);
            let (k, sid, opts) = (key.clone(), id.to_owned(), options.to_vec());
            let el = div()
                .flex()
                .flex_col()
                .key_context("FindBox")
                .on_action(cx.listener(move |this, _: &PathGo, _, cx| {
                    this.extensions.pages.open_select = None;
                    this.extensions.pages.select_search = None;
                    match first.and_then(|i| opts.get(i)) {
                        Some(v) => this.extension_call(k.clone(), Some((sid.clone(), v.clone())), cx),
                        None => cx.notify(),
                    }
                }))
                .on_action(cx.listener(|this, _: &FindClose, _, cx| {
                    this.extensions.pages.open_select = None;
                    this.extensions.pages.select_search = None;
                    cx.notify();
                }))
                .child(input)
                .into_any_element();
            (el, query)
        });
        let list = floating_dropdown_search(
            p,
            &format!("x-{}-{id}", key.1),
            selected.unwrap_or("Choose\u{2026}"),
            open,
            options.to_vec(),
            search,
            cx.listener(move |this: &mut Workspace, _: &(), window, cx| {
                let pages = &mut this.extensions.pages;
                let target = (k1.clone(), id1.clone());
                let opening = pages.open_select.as_ref() != Some(&target);
                pages.open_select = opening.then_some(target);
                pages.select_search = None;
                if opening && many {
                    let input = cx.new(|cx| TextInput::new(false, cx));
                    input.update(cx, |i, _| i.dense = dense);
                    cx.observe(&input, |_, _, cx| cx.notify()).detach();
                    window.focus(&input.focus_handle(cx));
                    this.extensions.pages.select_search = Some(input);
                }
                cx.notify();
            })
            .into_unit(),
            cx.listener(move |this: &mut Workspace, ix: &usize, _, cx| {
                this.extensions.pages.open_select = None;
                this.extensions.pages.select_search = None;
                if let Some(v) = opts.get(*ix) {
                    this.extension_call(k2.clone(), Some((id2.clone(), v.clone())), cx);
                }
            })
            .into_arg(),
            self.compact(key),
            &colors.iter().map(|t| primitives::color(p, *t)).collect::<Vec<_>>(),
            (open && (!actions.is_empty() || (!note.is_empty() && options.is_empty()))).then(|| self.select_foot(key, id, options.is_empty().then_some(note), actions, p, cx)),
        );
        if inline && label.is_empty() {
            // No label, like a method before an address: as small as its words;
            // one with actions picks longer names, as gRPC's methods.
            return div().flex_none().w(px(if actions.is_empty() { 120. } else { 240. })).child(list.w_full()).into_any_element();
        }
        if inline {
            // In a row of controls: the label over it. The selects share the
            // row's room alike, so they keep even gaps and the row wraps late.
            // 140 px each: three selects, a time range and a button share one
            // line in a 1200 px window; the names are cut short, not the row.
            return div()
                .flex_1()
                .min_w(px(140.))
                .max_w(px(320.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).truncate().child(label.to_owned()))
                // The button fills its share always, whatever it says or whether it is open.
                .child(list.w_full())
                .into_any_element();
        }
        // A column, like a split's side, stretches it.
        div()
            .min_w(px(220.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(label.to_owned()))
            .child(list)
            .into_any_element()
    }

    fn ext_node(&self, key: &Key, node: &Node, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let c = self.compact(key);
        let z = sizes(c);
        match node {
            // Nothing to draw, and no gap taken: it only keeps the page refreshing.
            // Drawn over the page by `confirm_view`.
            // Drawn over the view by `confirm_view`, not where they sit.
            Node::Refresh { .. } | Node::Confirm { .. } | Node::Dialog { .. } => div().hidden().into_any_element(),
            Node::Column { children } => div().flex().flex_col().gap_3().children(children.iter().map(|c| self.ext_node(key, c, p, cx))).into_any_element(),
            Node::Row { children } => div()
                .flex()
                .flex_wrap()
                // Labelled controls have their label on top: the row lines up at the bottom.
                .when(children.iter().any(|c| matches!(c, Node::Select { .. } | Node::TimeRange { .. })), |d| d.items_end())
                .when(!children.iter().any(|c| matches!(c, Node::Select { .. } | Node::TimeRange { .. })), |d| d.items_center())
                .gap_x_4()
                .gap_y_3()
                .children(children.iter().map(|c| match c {
                    Node::Select { id, label, options, selected, colors, search, note, actions } => self.select(key, id, label, options, self.shown(key, id, options, selected.as_deref()), colors, *search, (note, actions), true, p, cx),
                    c => self.ext_node(key, c, p, cx),
                }))
                .into_any_element(),
            Node::Text { text, style } => {
                let t = div().child(text.clone());
                match style {
                    TextStyle::Body => t.text_sm(),
                    TextStyle::Title => t.text_sm().font_weight(FontWeight::SEMIBOLD),
                    TextStyle::Muted => t.text_xs().text_color(rgb(p.muted)),
                    TextStyle::Mono => t.text_xs().font_family(crate::ui::MONO),
                    TextStyle::Error => t.text_sm().text_color(rgb(p.danger)),
                }
                .when(c && matches!(style, TextStyle::Body | TextStyle::Title | TextStyle::Error), |t| t.text_size(px(z.text)))
                .when(c && matches!(style, TextStyle::Muted | TextStyle::Mono), |t| t.text_size(px(z.small)))
                .into_any_element()
            }
            Node::Button { id, label, primary } => {
                let (k, bid) = (key.clone(), id.clone());
                // Wrapped, so a column does not stretch the button across.
                div()
                    .flex()
                    .child(fit(button(p, gpui::SharedString::from(format!("x-{}-{id}", key.1)), label, *primary), c, &z).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((bid.clone(), String::new())), cx))))
                    .into_any_element()
            }
            // The system's file dialog; the chosen path goes to the extension as the event value.
            Node::File { id, label, read, directory } => {
                let (k, fid) = (key.clone(), id.clone());
                let pick = if *directory { Pick::Folder } else if *read { Pick::Text } else { Pick::Path };
                div().flex().child(fit(button(p, gpui::SharedString::from(format!("x-{}-{id}", key.1)), label, false), c, &z)
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| Self::pick_file(k.clone(), fid.clone(), pick, None, cx))))
                    .into_any_element()
            }
            // The system's save dialog; `content` goes to the file chosen, and its name to the extension.
            Node::Save { id, label, name, content, base64, icon } => {
                let (k, sid, name, content, base64) = (key.clone(), id.clone(), name.clone(), content.clone(), *base64);
                let bid = gpui::SharedString::from(format!("x-{}-{id}", key.1));
                // An icon alone, framed as the extension's own icon boxes are, its label the tooltip.
                let b = match icon.as_deref().and_then(Glyph::named) {
                    Some(g) => div()
                        .id(bid)
                        .tab_index(0)
                        .size(px(28.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(p.surface_card)))
                        .focus(|f| f.border_color(rgb(p.text)))
                        .tooltip(portix_ui::tooltip(label.clone().into()))
                        .child(gpui::img(crate::ui::icons::glyph(g, p.text)).size(px(16.))),
                    None => fit(button(p, bid, label, false), c, &z),
                };
                div().flex().child(b
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        let dir = crate::infra::ssh::backend::home().map(|h| h.join("Downloads")).filter(|d| d.is_dir()).or_else(crate::infra::ssh::backend::home).unwrap_or_default();
                        let picked = cx.prompt_for_new_path(&dir, Some(&name));
                        let (k, sid, content) = (k.clone(), sid.clone(), content.clone());
                        cx.spawn(async move |this, cx| {
                            let Ok(Ok(Some(path))) = picked.await else { return };
                            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let wrote = runtime()
                                .spawn_blocking(move || {
                                    let bytes = if base64 { b64(&content).ok_or("The file's bytes are not valid base64.")? } else { content.into_bytes() };
                                    std::fs::write(&path, bytes).map_err(|e| e.to_string())
                                })
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()));
                            let _ = this.update(cx, |this, cx| match wrote {
                                Ok(()) => this.extension_call(k, Some((sid, file)), cx),
                                Err(e) => this.toast("Could not save the file".into(), e, None, cx),
                            });
                        })
                        .detach();
                    })))
                    .into_any_element()
            }
            // An image from its bytes; one that cannot be read says so.
            Node::Image { data, height } => match image_of(data) {
                Some(img) => div().flex().child(gpui::img(img).max_w_full().max_h(px(height.unwrap_or(360.).clamp(16., 4096.))).object_fit(gpui::ObjectFit::Contain)).into_any_element(),
                None => div().text_sm().text_color(rgb(p.muted)).child("This image cannot be shown.").into_any_element(),
            },
            // A page of Portix's own in the system's browser.
            Node::Open { label, name, content } => {
                let (k, name, content) = (key.clone(), name.clone(), content.clone());
                div().flex().child(fit(button(p, gpui::SharedString::from(format!("x-{}-open-{name}", key.1)), label, false), c, &z)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let opened = crate::infra::sftp::open_copies::private_dir("portix-pages").and_then(|root| {
                            let path = root.join(&k.0).join(&name);
                            std::fs::create_dir_all(root.join(&k.0))?;
                            std::fs::write(&path, &content)?;
                            crate::infra::sftp::apps::open_url(&path.to_string_lossy())
                        });
                        if let Err(e) = opened {
                            this.toast("Could not open the page".into(), e.to_string(), None, cx);
                        }
                    })))
                    .into_any_element()
            }
            // A web page, in the system's web view laid over its place.
            Node::Web { html, base, height } => {
                let capabilities = self.extensions.installed.iter().find(|i| i.manifest.id == key.0).map(|i| i.manifest.capabilities.as_slice()).unwrap_or(&[]);
                self.extensions.pages.web.element(key, html, base.as_deref(), *height, capabilities, p)
            }
            // Text fields and a button; sending gives the fields as a JSON object, and empties the secret ones.
            Node::Form { id, fields, submit, inline, .. } => {
                let inputs: Vec<(String, bool, Entity<TextInput>)> = fields
                    .iter()
                    .filter_map(|f| self.extensions.pages.inputs.get(&(key.clone(), self.extensions.pages.scoped(key, id), f.name.clone())).map(|i| (f.name.clone(), f.secret, i.clone())))
                    .collect();
                let (k, fid, send) = (key.clone(), id.clone(), inputs.clone());
                let send_button = fit(button(p, gpui::SharedString::from(format!("x-{}-{id}-send", key.1)), submit, true), c, &z).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let mut values = serde_json::Map::new();
                    for (name, secret, input) in &send {
                        values.insert(name.clone(), input.read(cx).text().into());
                        if *secret {
                            input.update(cx, |i, _| i.clear());
                        }
                    }
                    this.extension_call(k.clone(), Some((fid.clone(), serde_json::Value::Object(values).to_string())), cx);
                }));
                if *inline {
                    // An address bar: the fields share the row's width, the button at the end.
                    return div()
                        .flex_1()
                        .min_w(px(240.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(inputs.into_iter().map(|(_, _, input)| div().flex_1().min_w_0().flex().flex_col().child(input)))
                        .when(!submit.is_empty(), |d| d.child(send_button))
                        .into_any_element();
                }
                // A form with a body to write takes the page's width.
                let wide = fields.iter().any(|f| f.multiline);
                // A body that fills takes the height left, and its form with it; no min_h_0, so they never shrink below their content and the column scrolls.
                let grows = |f: &Field| f.fill && f.multiline;
                div()
                    .w_full()
                    .when(!wide, |d| d.max_w(px(420.)))
                    .when(fields.iter().any(grows), |d| d.flex_1())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(fields.iter().zip(inputs).map(|(f, (_, _, input))| {
                        let shown = if f.placeholder.is_empty() { f.label.clone() } else { format!("{} (e.g. {})", f.label, f.placeholder) };
                        field(p, &shown, input.into_any_element()).when(grows(f), |d| d.flex_1())
                    }))
                    .when(!submit.is_empty(), |d| d.child(div().flex().child(send_button)))
                    .into_any_element()
            }
            Node::Select { id, label, options, selected, colors, search, note, actions } => self.select(key, id, label, options, self.shown(key, id, options, selected.as_deref()), colors, *search, (note, actions), false, p, cx),
            Node::Choice { id, options, selected } => {
                let on = self.shown(key, id, options, selected.as_deref()).map(str::to_owned);
                // Too many options for the width scroll sideways, like the tab strip.
                div()
                    .id(gpui::SharedString::from(format!("x-{}-{id}-choice", key.1)))
                    .min_w_0()
                    .overflow_x_scroll()
                    .flex()
                    .items_center()
                    .gap_x_4()
                    .children(options.iter().map(|o| {
                        let picked = on.as_deref() == Some(o.as_str());
                        let ring = if picked { p.accent } else { p.muted };
                        div()
                            .id(gpui::SharedString::from(format!("x-{}-{id}-{o}", key.1)))
                            .tab_index(0)
                            .h(px(z.control))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .text_sm()
                            .when(c, |d| d.text_size(px(z.text)))
                            .text_color(rgb(if picked { p.text } else { p.muted }))
                            .hover(|h| h.text_color(rgb(p.text)))
                            // The size again: a focus style without one draws the label larger.
                            .focus(move |f| f.text_color(rgb(p.text)).text_size(if c { gpui::AbsoluteLength::from(px(z.text)) } else { gpui::rems(0.875).into() }))
                            .child(div().size(px(16.)).flex_none().rounded_full().border_2().border_color(rgb(ring)).flex().items_center().justify_center().when(picked, |d| d.child(div().size(px(6.)).rounded_full().bg(rgb(ring)))))
                            .child(o.clone())
                            .on_click({
                                let (k, id, o) = (key.clone(), id.clone(), o.clone());
                                cx.listener(move |this, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((id.clone(), o.clone())), cx))
                            })
                    }))
                    .into_any_element()
            }
            Node::Pairs { id, rows, key_label, value_label } => self.pairs(key, id, rows, key_label, value_label, p, cx),
            Node::Table { id, columns, rows, copy: true, .. } => self.copy_table(key, id, columns, rows, p, cx).into_any_element(),
            Node::Table { id, columns, rows, selected, search, checked, .. } => self.table(key, id, columns, rows, selected.as_deref(), search.as_deref(), checked.as_deref(), p, cx).into_any_element(),
            Node::Log { text, lines, columns, follow, older } => self.log(key, text, lines, columns, follow.is_some(), older.as_deref(), (false, false), p, cx),
            Node::Viewer { text, code } => self.log(key, text, &[], &[], false, None, (true, *code), p, cx),
            Node::Box { .. } | Node::Label { .. } | Node::Icon { .. } | Node::Input { .. } | Node::Scroll { .. } => self.primitive(key, node, p, cx),
            Node::Nav { id, groups, selected } => self.nav(key, id, groups, selected.as_deref(), p, cx).into_any_element(),
            Node::Tree { id, items, selected, fold } => self.tree(key, id, items, selected.as_deref(), fold.as_deref(), p, cx).into_any_element(),
            Node::Panes { left, right, below, movable } => self.panes(key, left, right, *below, movable.as_deref(), p, cx).into_any_element(),
            Node::Aside { id, main, side, open, toggle, tip, icon } => self.aside(key, id, main, side, *open, toggle.as_deref(), tip.as_deref(), icon.as_deref().and_then(Glyph::named), p, cx).into_any_element(),
            Node::Cards { id, cards, search } => self.ext_cards(key, id, cards, search.as_deref(), p, cx).into_any_element(),
            Node::Steps { steps, .. } => steps_row(p, steps).into_any_element(),
            Node::Tabs { id, tabs, selected, closable, add, menu, find, closed, dirty } => self.ext_tabs(key, id, tabs, selected.as_deref(), *closable, add.as_deref(), menu, (*find, closed), dirty, p, cx).into_any_element(),
            Node::Split { side, main, toggle, icon } => self.split(key, side, main, (toggle.as_deref(), icon.as_deref().and_then(Glyph::named)), p, cx).h(px(560.)).into_any_element(),
            Node::Hotbar { id, items, selected, add, main } => {
                div().flex().gap_5().child(self.hotbar(key, id, items, selected.as_deref(), *add, p, cx)).child(div().flex_1().min_w_0().child(self.ext_node(key, main, p, cx))).into_any_element()
            }
            Node::TimeRange { id, ranges, selected, from, to } => self.time_range(key, id, ranges, self.shown(key, id, ranges, selected.as_deref()), from, to, p, cx),
            Node::Variables { .. } => div().hidden().into_any_element(),
            Node::Empty { title, text } => div()
                .py_6()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                .child(div().max_w(px(460.)).text_center().text_sm().text_color(rgb(p.muted)).child(text.clone()))
                .into_any_element(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn table(
        &self,
        key: &Key,
        id: &str,
        columns: &[String],
        rows: &[ExtRow],
        selected: Option<&str>,
        search: Option<&str>,
        checked: Option<&[String]>,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        // With checkboxes, a box in front of each row and one in the heading
        // for all of them; a tick goes to the extension, not the row's click.
        let ticks: Option<Rc<Vec<String>>> = checked.map(|c| Rc::new(c.to_vec()));
        let all_ticked = checked.is_some_and(|c| !rows.is_empty() && rows.iter().all(|r| c.contains(&r.id)));
        let tick_box = move |on: bool| {
            div()
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(if on { p.accent } else { p.border }))
                .when(on, |d| d.bg(rgb(p.accent)).text_color(rgb(p.bg)).text_xs().child("\u{2713}"))
        };
        let tick = {
            let (this, k, tid) = (cx.entity().downgrade(), key.clone(), format!("{id}-check"));
            move |row: String| {
                let (this, k, tid) = (this.clone(), k.clone(), tid.clone());
                move |_: &ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                    cx.stop_propagation();
                    let _ = this.update(cx, |this, cx| this.extension_call(k.clone(), Some((tid.clone(), row.clone())), cx));
                }
            }
        };
        let input = search.and_then(|_| self.extensions.pages.search(key, id).cloned());
        let query = input.as_ref().map(|i| i.read(cx).text()).unwrap_or_default();
        // The first column takes the room left; the others fit what they hold.
        let widths: Rc<Vec<f32>> = Rc::new(
            columns
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let longest = rows.iter().take(500).filter_map(|r| r.cells.get(i)).map(|t| t.chars().count()).max().unwrap_or(0).max(c.chars().count());
                    chars_width(longest, 56., 260.)
                })
                .collect(),
        );
        let cell = {
            let widths = widths.clone();
            move |i: usize| if i == 0 { div().flex_1().min_w(px(180.)) } else { div().w(px(widths.get(i).copied().unwrap_or(96.))).flex_none() }
        };
        let header = div()
            .flex()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(p.border))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.muted))
            .when(ticks.is_some(), |d| d.child(div().id(gpui::SharedString::from(format!("x-{}-{id}-check-all", key.1))).cursor_pointer().child(tick_box(all_ticked)).on_click(tick(String::new()))))
            .children(columns.iter().enumerate().map(|(i, c)| cell(i).child(c.clone())));
        let shown: Rc<Vec<ExtRow>> = Rc::new(rows.iter().filter(|r| find::row_shown(&r.cells, &query)).cloned().collect());
        let none = shown.is_empty() && !rows.is_empty();
        let count = shown.len();
        // Only the rows in view are drawn, so a long table stays quick.
        let (this, k, tid, sel) = (cx.entity().downgrade(), key.clone(), id.to_owned(), selected.map(str::to_owned));
        let list_id = gpui::SharedString::from(format!("x-{}-{id}", key.1));
        let body = uniform_list(list_id.clone(), count, move |range, _, _| {
            range
                .map(|ix| {
                    let r = &shown[ix];
                    let on = sel.as_deref() == Some(r.id.as_str());
                    let row_tick = ticks.as_ref().map(|t| (t.contains(&r.id), tick(r.id.clone())));
                    let (this, k, tid, rid) = (this.clone(), k.clone(), tid.clone(), r.id.clone());
                    div()
                        .id(gpui::SharedString::from(format!("{list_id}-{ix}")))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py(px(6.))
                        .text_sm()
                        .cursor_pointer()
                        .when(on, |d| d.bg(rgb(p.selected)))
                        .when(!on, |d| d.hover(|h| h.bg(rgb(p.surface_dark))))
                        .when_some(row_tick, |d, (ticked, on_tick)| d.child(div().id(gpui::SharedString::from(format!("{list_id}-{ix}-check"))).cursor_pointer().child(tick_box(ticked)).on_click(on_tick)))
                        .children(r.cells.iter().enumerate().map(|(i, text)| {
                            let c = cell(i).truncate();
                            match (i, r.status) {
                                (0, Some(s)) => c.flex().items_center().gap_2().child(div().size(px(8.)).flex_none().rounded_full().bg(rgb(status_color(p, s)))).child(div().truncate().child(text.clone())),
                                (1, Some(s)) if s != Status::Ok => c.text_color(rgb(status_color(p, s))).child(text.clone()),
                                _ => c.child(text.clone()),
                            }
                        }))
                        .on_click(move |_: &ClickEvent, _, cx: &mut gpui::App| {
                            let _ = this.update(cx, |this, cx| this.extension_call(k.clone(), Some((tid.clone(), rid.clone())), cx));
                        })
                })
                .collect()
        })
        .flex_1();
        let table = div()
            .flex_1()
            .min_h(px(33. * count.clamp(1, 8) as f32 + 36.))
            .flex()
            .flex_col()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(p.border))
            .overflow_hidden()
            .child(header)
            .child(body)
            .when(none, |d| d.child(div().px_3().py_3().text_sm().text_color(rgb(p.muted)).child(format!("Nothing matches \u{201c}{}\u{201d}.", query.trim()))));
        match (input, search) {
            (Some(input), Some(label)) => div().flex_1().flex().flex_col().gap_2().child(field(p, label, input.into_any_element()).max_w(px(360.))).child(table),
            _ => table,
        }
    }

    /// Details to read and copy: every row drawn, long text wrapping in
    /// columns sized to what they hold, and a click on a cell copying it.
    fn copy_table(&self, key: &Key, id: &str, columns: &[String], rows: &[ExtRow], p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let basis: Vec<f32> = columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let longest = rows.iter().filter_map(|r| r.cells.get(i)).map(|t| t.chars().count()).max().unwrap_or(0).max(c.chars().count());
                chars_width(longest, 64., 360.)
            })
            .collect();
        // Never narrower than its longest word, so a word is not broken across lines.
        let floor: Vec<f32> = columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let word = |t: &str, per: f32| t.split_whitespace().map(|w| w.chars().count() as f32 * per).fold(0., f32::max);
                let cells = rows.iter().filter_map(|r| r.cells.get(i)).map(|t| word(t, 8.5)).fold(0., f32::max);
                // The first column also holds the status dot.
                (cells.max(word(c, 7.5)) + if i == 0 { 20. } else { 8. }).min(360.)
            })
            .collect();
        // A table narrower than its columns' floors stacks each row's cells, the first
        // as a quiet label over the rest, rather than breaking words or running past its edge.
        let widths = self.extensions.pages.table_width.clone();
        let at = (key.clone(), id.to_owned());
        let room = widths.borrow().get(&at).map(|w| w - 24. - 16. * columns.len().saturating_sub(1) as f32);
        let stack = columns.len() > 1 && room.is_some_and(|room| floor.iter().sum::<f32>() > room);
        let col = move |i: usize| div().flex_basis(px(basis.get(i).copied().unwrap_or(96.))).flex_grow().flex_shrink().min_w(px(floor.get(i).copied().unwrap_or(0.)));
        let copied = self.extensions.pages.copied_cell.as_ref().filter(|(k, t, ..)| k == key && t == id).map(|(_, _, r, c)| (*r, *c));
        let header = div()
            .flex()
            .gap_4()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.muted))
            .children(columns.iter().enumerate().map(|(i, c)| col(i).child(c.clone())));
        let col = move |i: usize| if stack { div().min_w_0() } else { col(i) };
        let last = rows.len().saturating_sub(1);
        let body = rows.iter().enumerate().map(|(ri, r)| {
            div()
                .flex()
                .map(|d| if stack { d.flex_col().gap(px(2.)) } else { d.items_start().gap_4() })
                .px_3()
                .py(px(8.))
                .text_sm()
                .line_height(px(20.))
                .when(ri < last, |d| d.border_b_1().border_color(rgb(p.border)))
                .children(r.cells.iter().enumerate().map(|(ci, text)| {
                    let done = copied == Some((ri, ci));
                    let (this, k, tid, value) = (cx.entity().downgrade(), key.clone(), id.to_owned(), text.clone());
                    let color = match (ci, r.status) {
                        (1, Some(s)) if s != Status::Ok => status_color(p, s),
                        (0, _) if stack => p.muted,
                        _ => p.text,
                    };
                    col(ci)
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("x-{}-{id}-{ri}-{ci}", key.1)))
                                .flex()
                                .items_start()
                                .gap_2()
                                .px_1()
                                .mx(px(-4.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_color(rgb(if done { p.accent } else { color }))
                                .when(stack && ci == 0, |d| d.text_xs())
                                .hover(|h| h.bg(rgb(p.surface_dark)))
                                .when(ci == 0 && r.status.is_some(), |d| d.child(div().mt(px(6.)).size(px(8.)).flex_none().rounded_full().bg(rgb(status_color(p, r.status.unwrap_or(Status::Neutral))))))
                                .child(div().min_w_0().child(text.clone()))
                                .when(done, |d| d.child(div().flex_none().text_xs().child("Copied")))
                                .on_click(move |_: &ClickEvent, _, cx: &mut gpui::App| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(value.clone()));
                                    let _ = this.update(cx, |this, cx| {
                                        this.extensions.pages.copied_cell = Some((k.clone(), tid.clone(), ri, ci));
                                        cx.notify();
                                    });
                                }),
                        )
                }))
        });
        // Its width for the next frame; a change draws again so the floors follow at once.
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let w = f32::from(bounds.size.width);
                if widths.borrow_mut().insert(at.clone(), w).is_none_or(|was| (was - w).abs() > 0.5) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        );
        div().relative().flex().flex_col().flex_none().rounded(px(6.)).border_1().border_color(rgb(p.border)).overflow_hidden().child(measure.absolute().top_0().left_0().size_full()).when(!stack, |d| d.child(header)).children(body)
    }

    /// A list of sections in groups, like a cluster browser's side bar.
    #[allow(clippy::too_many_arguments)]
    /// Items in branches that open and close; a click on a leaf sends its id.
    #[allow(clippy::too_many_arguments)]
    fn tree(&self, key: &Key, id: &str, items: &[TreeItem], selected: Option<&str>, fold: Option<&str>, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let selected = self.extensions.pages.nav_pending.get(key).map(String::as_str).or(selected);
        let mut rows = Vec::new();
        self.tree_rows(key, id, items, 0, (selected, fold), &mut rows, p, cx);
        div().flex().flex_col().gap(px(1.)).pt_1().children(rows).children(self.tree_menu_view(key, id, p, cx))
    }

    /// Opens or closes a branch: Portix keeps that itself, or with the tree's `fold` the extension is told.
    fn tree_fold(&mut self, flip: &(Key, String), fold: Option<&(Key, String, String)>, cx: &mut Context<Self>) {
        match fold {
            Some((k, event, item)) => self.extension_call(k.clone(), Some((event.clone(), item.clone())), cx),
            None => {
                let flipped = &mut self.extensions.pages.tree_flipped;
                if !flipped.remove(flip) {
                    flipped.insert(flip.clone());
                }
                cx.notify();
            }
        }
    }

    /// An item's label as a text field, for a rename: Enter sends the name typed, Escape the old one.
    fn tree_rename(&self, key: &Key, id: &str, item: &TreeItem, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !item.editing {
            return None;
        }
        let pages = &self.extensions.pages;
        let input = pages.inputs.get(&(key.clone(), pages.scoped(key, &format!("{id}-rename")), String::new()))?.clone();
        let send = move |this: &mut Self, name: String, cx: &mut Context<Self>, (k, event, item): &(Key, String, String)| {
            this.extension_call(k.clone(), Some((event.clone(), serde_json::json!({ "item": item, "name": name }).to_string())), cx);
        };
        let at = (key.clone(), format!("{id}-rename"), item.id.clone());
        let (at2, old, typed) = (at.clone(), item.label.clone(), input.clone());
        let (at3, typed2) = (at.clone(), input.clone());
        Some(
            div()
                .flex_1()
                .w_0()
                .key_context("ExtInput")
                .on_action(cx.listener(move |this, _: &PathGo, _, cx| send(this, typed.read(cx).text(), cx, &at)))
                // Backspace and Delete are the field's here, not the line's, where they delete the item.
                .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| match e.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        send(this, old.clone(), cx, &at2);
                    }
                    "backspace" | "delete" => cx.stop_propagation(),
                    _ => {}
                }))
                // A click in the field stays in it, not on the line.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // A click anywhere else keeps the name typed, as Finder's rename does.
                .on_mouse_down_out(cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| send(this, typed2.read(cx).text(), cx, &at3)))
                .child(input)
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn tree_rows(&self, key: &Key, id: &str, items: &[TreeItem], level: usize, (selected, fold): (Option<&str>, Option<&str>), rows: &mut Vec<AnyElement>, p: &'static Palette, cx: &mut Context<Self>) {
        let c = self.compact(key);
        let z = sizes(c);
        let refined = self.refined(key);
        for item in items {
            let branch = !item.children.is_empty();
            let flip = (key.clone(), format!("{id}\u{1f}{}", item.id));
            // With `fold`, the extension keeps which are open: its `open` alone says.
            let open = if fold.is_some() { item.open } else { item.open != self.extensions.pages.tree_flipped.contains(&flip) };
            let fold_call = fold.map(|e| (key.clone(), e.to_owned(), item.id.clone()));
            let on = (!branch || item.opens) && selected == Some(item.id.as_str());
            let tone = match item.tone {
                Some(Status::Ok) => p.accent,
                Some(Status::Warning) => p.amber,
                Some(Status::Error) => p.danger,
                _ => p.muted,
            };
            let (text, soft) = (p.text, p.selected_soft);
            let row = div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-t-{}", key.1, item.id)))
                .tab_index(0)
                .flex()
                .items_center()
                .gap_2()
                .pl(px(6. + 14. * level as f32))
                .pr_2()
                .h(px(z.row))
                .rounded(px(6.))
                .cursor_pointer()
                .text_sm()
                .when(c, |d| d.text_size(px(z.text)))
                .text_color(rgb(if on || branch { p.text } else { p.muted }))
                .when(on, |d| d.bg(rgb(p.selected)).font_weight(TREE_MEDIUM))
                .when(!on, |d| d.hover(move |h| h.bg(rgb(soft)).text_color(rgb(text))))
                // The text size again: a focus style without it draws the focused line larger.
                .focus(move |f| f.bg(rgb(soft)).text_color(rgb(text)).text_size(if c { gpui::AbsoluteLength::from(px(z.text)) } else { gpui::rems(0.875).into() }))
                // ponytail: by length, not by whether it was cut; past 18 characters a
                // row in a sidebar of the default width ends in "…".
                .when(refined && item.label.chars().count() > 18, |d| d.tooltip(portix_ui::tooltip(item.label.clone().into())))
                .child({
                    let caret = div().id(gpui::SharedString::from(format!("x-{}-{id}-caret-{}", key.1, item.id))).w(px(12.)).flex_none().flex().items_center().when(branch && !item.folds, |d| d.child(crate::ui::icons::caret(open, p.muted)))
                        // A line that folds on a click points its caret as a file tree's does: down when open, right when shut.
                        .when(branch && item.folds, |d| d.child(gpui::img(crate::ui::icons::glyph(if open { Glyph::ArrowDropDown } else { Glyph::ArrowRight }, p.muted)).size(px(16.)).flex_none()))
                        // It keeps a whole-height caret, easier to hit for folding alone.
                        .when(item.folds, |d| d.h_full().w(px(18.)).justify_center().ml(px(-3.)).mr(px(-3.)));
                    // On a branch that opens, the line opens it in a tab and only the caret folds it.
                    let (flip, fold_call) = (flip.clone(), fold_call.clone());
                    caret.when(branch && item.opens, |d| {
                        d.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.tree_fold(&flip, fold_call.as_ref(), cx);
                        }))
                    })
                })
                // The tag in a fixed width, so the labels line up.
                .when(!item.tag.is_empty(), |d| d.child(div().w(px(32.)).flex_none().font_family(crate::ui::MONO).text_size(px(TREE_TAG)).font_weight(FontWeight::BOLD).text_color(rgb(item.tag_color.map_or(tone, |t| primitives::color(p, t)))).child(item.tag.clone())))
                .child(match self.tree_rename(key, id, item, cx) {
                    Some(field) => field,
                    None => div().flex_1().w_0().truncate().when(branch, |d| d.font_weight(TREE_MEDIUM)).child(item.label.clone()).into_any_element(),
                })
                .when(!item.badge.is_empty(), |d| {
                    let tone = match item.badge_tone {
                        Some(Status::Ok) => p.accent,
                        Some(Status::Warning) => p.amber,
                        Some(Status::Error) => p.danger,
                        _ => p.muted,
                    };
                    // A little more room than the gap: a cut label otherwise runs into it on Linux.
                    d.child(div().flex_none().ml_1().font_family(crate::ui::MONO).text_size(px(TREE_TAG)).font_weight(FontWeight::BOLD).text_color(rgb(tone)).child(item.badge.clone()))
                });
            let row = if branch && !item.opens {
                let fold_call = fold_call.clone();
                row.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.tree_fold(&flip, fold_call.as_ref(), cx)))
            } else {
                let (k, tid, value) = (key.clone(), id.to_owned(), item.id.clone());
                let folds = (branch && item.folds).then(|| flip.clone());
                let fold_call = fold_call.clone();
                row.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(flip) = &folds {
                        this.tree_fold(flip, fold_call.as_ref(), cx);
                    }
                    this.extensions.pages.nav_pending.insert(k.clone(), value.clone());
                    this.extension_call(k.clone(), Some((tid.clone(), value.clone())), cx)
                }))
            };
            // Any line takes a dragged item; the extension decides what the move means.
            let (mk, mtree, to) = (key.clone(), id.to_owned(), item.id.clone());
            let drop_bg = gpui::rgba((p.accent << 8) | 0x30);
            let row = row
                .when(item.drag, |r| {
                    r.on_drag(DraggedTreeItem { key: key.clone(), tree: id.to_owned(), item: item.id.clone(), label: item.label.clone() }, |d, _, _, cx| cx.new(|_| d.clone()))
                })
                .drag_over::<DraggedTreeItem>(move |s, _, _, _| s.bg(drop_bg))
                .on_drop(cx.listener(move |this, d: &DraggedTreeItem, _, cx| {
                    if d.key == mk && d.tree == mtree && d.item != to {
                        this.extension_call(mk.clone(), Some((format!("{mtree}-move"), serde_json::json!({ "item": d.item, "to": to }).to_string())), cx);
                    }
                }));
            let row = if item.menu.is_empty() {
                row
            } else {
                let open_menu = || {
                    let actions: Vec<MenuAction> = item
                        .menu
                        .iter()
                        .enumerate()
                        .map(|(i, a)| (a.clone(), item.menu_icons.get(i).and_then(|n| Glyph::named(n)), item.menu_folder.contains(a)))
                        .collect();
                    let (k, tid, iid) = (key.clone(), id.to_owned(), item.id.clone());
                    move |this: &mut Self, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>| {
                        this.extensions.pages.tree_menu = Some((k.clone(), tid.clone(), iid.clone(), actions.clone(), at));
                        cx.notify();
                    }
                };
                let (right, dots) = (open_menu(), open_menu());
                let group = gpui::SharedString::from(format!("x-{}-{id}-row-{}", key.1, item.id));
                let menu_here = self.extensions.pages.tree_menu.as_ref().is_some_and(|(k, t, i, ..)| k == key && t == id && *i == item.id);
                let shown = on || menu_here;
                let (dk, did, diid, delete) = (key.clone(), id.to_owned(), item.id.clone(), item.menu.iter().any(|a| a == "Delete"));
                // The ⋯ at the end of the line opens the same menu a right click does.
                let more = div()
                    .id(gpui::SharedString::from(format!("x-{}-{id}-more-{}", key.1, item.id)))
                    .tab_index(0)
                    .ml_auto()
                    .flex_none()
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .text_color(rgb(p.muted))
                    .hover(move |h| h.bg(rgb(p.surface_dark)).text_color(rgb(text)))
                    .focus(move |f| f.visible().bg(rgb(p.surface_dark)).text_color(rgb(text)))
                    .when(!shown, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
                    // Not over the menu it opened.
                    .when(!menu_here, |d| d.tooltip(portix_ui::tooltip("More actions".into())))
                    .child(gpui::img(crate::ui::icons::glyph(Glyph::More, p.muted)).size(px(16.)))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        // From the keyboard there is no pointer: under the ⋯ then.
                        let at = if e.standard_click() { e.position() } else { window.mouse_position() };
                        dots(this, at, cx)
                    }));
                row.group(group.clone()).when(!item.editing, |r| r.child(more)).on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| right(this, e.position, cx)))
                // The keyboard's way to the menu's Delete.
                .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| {
                    if delete && matches!(e.keystroke.key.as_str(), "delete" | "backspace") {
                        cx.stop_propagation();
                        this.extension_call(dk.clone(), Some((format!("{did}-menu"), tree_menu_value(&diid, "Delete"))), cx);
                    }
                }))
            };
            rows.push(row.into_any_element());
            if branch && open {
                self.tree_rows(key, id, &item.children, level + 1, (selected, fold), rows, p, cx);
            }
        }
    }

    /// The menu a right click on a tree line opens.
    fn tree_menu_view(&self, key: &Key, id: &str, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (k, tree, item, actions, at) = self.extensions.pages.tree_menu.clone().filter(|(k, t, ..)| k == key && t == id)?;
        let rows = actions.into_iter().enumerate().map(|(i, (action, icon, folder))| {
            let (k, tree, item) = (k.clone(), tree.clone(), item.clone());
            let color = if action == "Delete" { p.danger } else { p.text };
            div()
                .id(gpui::SharedString::from(format!("tree-menu-{i}")))
                .px_2()
                .h(px(28.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_sm()
                .gap_2()
                .text_color(rgb(color))
                .hover(|h| h.bg(rgb(p.selected_soft)))
                .when_some(icon, |d, g| d.child(gpui::img(crate::ui::icons::glyph(g, if action == "Delete" { p.danger } else { p.muted })).size(px(16.))))
                .child(action.clone())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.extensions.pages.tree_menu = None;
                    if folder {
                        Self::pick_file(k.clone(), format!("{tree}-menu"), Pick::Folder, Some((item.clone(), action.clone())), cx);
                        cx.notify();
                    } else {
                        this.extension_call(k.clone(), Some((format!("{tree}-menu"), tree_menu_value(&item, &action))), cx)
                    }
                }))
        });
        let menu = div()
            .occlude()
            .min_w(px(160.))
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.extensions.pages.tree_menu = None;
                cx.notify();
            }))
            .children(rows);
        Some(gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(1).into_any_element())
    }

    /// Two columns side by side with a divider to drag between them, or with
    /// `below` one over the other. With `movable`, a grip in the second pane's
    /// corner moves it: dragged to the nearer edge, right or bottom, or clicked.
    #[allow(clippy::too_many_arguments)]
    fn panes(&self, key: &Key, left: &[Node], right: &[Node], below: bool, movable: Option<&str>, p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let pages = &self.extensions.pages;
        let ratio = if below { pages.pane_ratio_below.get(key) } else { pages.pane_ratio.get(key) }.copied().unwrap_or(0.5);
        let (k, kd) = (key.clone(), key.clone());
        let border = p.border;
        let divider = div()
            .id(gpui::SharedString::from(format!("x-{}-panes-divider", key.1)))
            .flex_none()
            .flex()
            .justify_center()
            .items_center()
            .on_drag(DraggedPane(key.clone()), |d, _, _, cx| cx.new(|_| d.clone()));
        let divider = if below {
            divider.h(px(13.)).w_full().flex_col().cursor(CursorStyle::ResizeUpDown).child(div().h(px(1.)).w_full().bg(rgb(border)))
        } else {
            divider.w(px(13.)).h_full().cursor(CursorStyle::ResizeLeftRight).child(div().w(px(1.)).h_full().bg(rgb(border)))
        };
        let first = self.pane_column(key, "left", left, below, p, cx).flex_none();
        let first = if below { first.h(gpui::relative(ratio)) } else { first.w(gpui::relative(ratio)) };
        let second = div().relative().flex().flex_col().flex_1().min_w_0().min_h_0().child(self.pane_column(key, "right", right, below, p, cx).flex_1()).when_some(movable, |d, event| {
            let (ev, at, down) = (event.to_owned(), key.clone(), key.clone());
            d.child(
                div()
                    .id(gpui::SharedString::from(format!("x-{}-panes-grip", key.1)))
                    .absolute()
                    .top_0()
                    .right_0()
                    .size(px(24.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(CursorStyle::OpenHand)
                    .text_color(rgb(p.muted))
                    .hover(|h| h.bg(rgb(p.surface_card)).text_color(rgb(p.text)))
                    .tooltip(portix_ui::tooltip(if below { "Drag to the right, or click to move it there" } else { "Drag to the bottom, or click to move it there" }.into()))
                    .child(gpui::img(crate::ui::icons::glyph(Glyph::DragIndicator, p.muted)).size(px(16.)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _: &gpui::MouseDownEvent, _, _| this.extensions.pages.docking = Some((down.clone(), None))))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.extensions.pages.docking = None;
                        this.extension_call(at.clone(), Some((ev.clone(), if below { "right" } else { "below" }.into())), cx);
                    }))
                    .on_drag(DraggedDock(key.clone()), |d, _, _, cx| cx.new(|_| d.clone())),
            )
        });
        // Where a dragged grip would put the second pane, drawn over the panes.
        let target = pages.docking.as_ref().filter(|(at, _)| at == key).and_then(|(_, t)| *t);
        let zone = target.map(|to_below| {
            let z = div().absolute().rounded(px(8.)).border_2().border_color(rgb(p.accent)).bg(portix_ui::alpha(p.accent, 0.12));
            if to_below { z.left_0().right_0().bottom_0().h(gpui::relative(0.5)) } else { z.top_0().bottom_0().right_0().w(gpui::relative(0.5)) }
        });
        let event = movable.map(str::to_owned);
        div()
            .id(gpui::SharedString::from(format!("x-{}-panes", key.1)))
            .relative()
            .flex()
            .when(below, |d| d.flex_col())
            .flex_1()
            .min_h_0()
            .w_full()
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedPane>, _, cx| {
                if e.drag(cx).0 != k {
                    return;
                }
                let (len, at) = if below { (e.bounds.size.height, e.event.position.y - e.bounds.origin.y) } else { (e.bounds.size.width, e.event.position.x - e.bounds.origin.x) };
                let (len, at) = (f32::from(len), f32::from(at));
                if len > 0. {
                    let pages = &mut this.extensions.pages;
                    if below {
                        pages.pane_ratio_below.insert(k.clone(), pane_split_min(at / len, len, 120.) / len);
                    } else {
                        pages.pane_ratio.insert(k.clone(), pane_split(at / len, len) / len);
                    }
                    cx.notify();
                }
            }))
            // The grip goes to the edge the pointer is nearer: the right or the bottom.
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedDock>, _, cx| {
                if e.drag(cx).0 != kd || !e.bounds.contains(&e.event.position) {
                    return;
                }
                let (w, h) = (f32::from(e.bounds.size.width), f32::from(e.bounds.size.height));
                let (x, y) = (f32::from(e.event.position.x - e.bounds.origin.x), f32::from(e.event.position.y - e.bounds.origin.y));
                let to_below = (h - y) / h < (w - x) / w;
                if this.extensions.pages.docking.as_ref().is_none_or(|(_, t)| *t != Some(to_below)) {
                    this.extensions.pages.docking = Some((kd.clone(), Some(to_below)));
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |this, d: &DraggedDock, _, cx| {
                let target = this.extensions.pages.docking.take().and_then(|(_, t)| t);
                cx.notify();
                if let (Some(to_below), Some(event)) = (target, &event)
                    && to_below != below
                {
                    this.extension_call(d.0.clone(), Some((event.clone(), if to_below { "below" } else { "right" }.into())), cx);
                }
            }))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.extensions.pages.docking.take().is_some() {
                    cx.notify();
                }
            }))
            .child(first)
            .child(divider)
            .child(second)
            .children(zone)
    }

    /// `main` with `side` in a panel at the right whose left edge is dragged to
    /// size it. Shut, only a thin edge at the right shows; dragging it left
    /// opens the panel, and dragging the panel's edge to the right shuts it.
    #[allow(clippy::too_many_arguments)]
    fn aside(&self, key: &Key, id: &str, main: &[Node], side: &[Node], open: bool, toggle: Option<&str>, tip: Option<&str>, icon: Option<Glyph>, p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let width = self.extensions.pages.aside_width.get(&(key.clone(), id.to_owned())).copied().unwrap_or(380.);
        let (k, aid, toggle) = (key.clone(), id.to_owned(), toggle.map(str::to_owned));
        let edge = div()
            .id(gpui::SharedString::from(format!("x-{}-aside-{id}-edge", key.1)))
            .flex_none()
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_drag(DraggedAside(key.clone(), id.to_owned()), |d, _, _, cx| cx.new(|_| d.clone()));
        let edge = if open {
            edge.w(px(13.)).flex().justify_center().child(div().w(px(1.)).h_full().bg(rgb(p.border)))
        } else if let Some(g) = icon {
            // Shut, with an icon: a button at the top that opens it, still draggable.
            let (k, t) = (key.clone(), toggle.clone());
            let tip = tip.map_or("Open".into(), |t| format!("Show {t}"));
            edge.ml_2().flex().flex_col().cursor_pointer().tooltip(portix_ui::tooltip(tip.into())).child(
                div()
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .hover(|h| h.bg(rgb(p.surface_card)))
                    .child(gpui::img(crate::ui::icons::glyph(g, p.muted)).size(px(16.))),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(t) = &t {
                    this.extension_call(k.clone(), Some((t.clone(), "open".into())), cx);
                }
            }))
        } else {
            // Shut: a grip at the right edge, brighter under the pointer.
            edge.w(px(10.)).ml_1().flex().items_center().justify_center().group("aside-edge").tooltip(portix_ui::tooltip(tip.map_or("Drag to the left to open".into(), |t| format!("Drag to the left for {t}")).into())).child(
                div().w(px(4.)).h(px(40.)).rounded(px(2.)).bg(rgb(p.border)).group_hover("aside-edge", |h| h.bg(rgb(p.muted))),
            )
        };
        let main_col = self.pane_column(key, &format!("aside-{id}-main"), main, false, p, cx).flex_1().min_w_0();
        div()
            .id(gpui::SharedString::from(format!("x-{}-aside-{id}", key.1)))
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedAside>, _, cx| {
                let d = e.drag(cx);
                if d.0 != k || d.1 != aid {
                    return;
                }
                let row = f32::from(e.bounds.size.width);
                let at = f32::from(e.bounds.origin.x + e.bounds.size.width - e.event.position.x);
                // Near the right edge it shuts; pulled past it, it opens.
                let wanted = if open { at >= 120. } else { at > 160. };
                if wanted {
                    this.extensions.pages.aside_width.insert((k.clone(), aid.clone()), aside_width(at, row));
                }
                if wanted != open
                    && let Some(t) = &toggle
                {
                    this.extension_call(k.clone(), Some((t.clone(), if wanted { "open" } else { "shut" }.into())), cx);
                }
                cx.notify();
            }))
            .child(main_col)
            .child(edge)
            .when(open, |d| d.child(self.pane_column(key, &format!("aside-{id}-side"), side, false, p, cx).flex_none().w(px(width))))
    }

    /// One side of `panes`: it scrolls, or a log in it fills its height.
    fn pane_column(&self, key: &Key, side: &str, nodes: &[Node], below: bool, p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let column = div().id(gpui::SharedString::from(format!("x-{}-pane-{side}", key.1))).min_h_0().flex().flex_col().gap_3();
        let column = if below { column.w_full().min_h(px(120.)) } else { column.min_w(px(280.)).h_full() };
        if fills(nodes) {
            return column.children(nodes.iter().map(|n| self.ext_node(key, n, p, cx)));
        }
        // Tabs on top stay put; what they show scrolls under them.
        let Some((head @ Node::Tabs { .. }, body)) = nodes.split_first() else {
            return column.overflow_y_scroll().children(nodes.iter().map(|n| self.ext_node(key, n, p, cx)));
        };
        let scroller = div().id(gpui::SharedString::from(format!("x-{}-pane-{side}-body", key.1))).flex_1().min_h_0().flex().flex_col().gap_3().overflow_y_scroll().children(body.iter().map(|n| self.ext_node(key, n, p, cx)));
        column.child(div().flex_none().child(self.ext_node(key, head, p, cx))).child(scroller)
    }

    fn nav(&self, key: &Key, id: &str, groups: &[NavGroup], selected: Option<&str>, p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let selected = self.extensions.pages.nav_pending.get(key).map(String::as_str).or(selected);
        let shut = &self.extensions.pages.nav_closed;
        let closed = |g: usize| !groups[g].label.is_empty() && shut.contains(&(key.clone(), groups[g].label.clone()));
        div().id(gpui::SharedString::from(format!("x-{}-{id}-nav-scroll", key.1))).flex().flex_col().min_h_0().overflow_y_scroll().gap_3().pt_1().children(groups.iter().enumerate().map(|(g, group)| {
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .when(g > 0, |d| d.pt_3().border_t_1().border_color(rgb(p.border)))
                .when(!group.label.is_empty(), |d| {
                    let fold = (key.clone(), group.label.clone());
                    d.child(
                        div()
                            .id(gpui::SharedString::from(format!("x-{}-{id}-{g}-fold", key.1)))
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .justify_between()
                            .pl_3()
                            .pr_2()
                            .h(px(26.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(p.text))
                            .focus(|f| f.bg(rgb(p.selected_soft)))
                            .child(group.label.to_uppercase())
                            .child(crate::ui::icons::caret(!closed(g), p.muted))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let shut = &mut this.extensions.pages.nav_closed;
                                if !shut.remove(&fold) {
                                    shut.insert(fold.clone());
                                }
                                cx.notify();
                            })),
                    )
                })
                .when(!closed(g), |d| d.children(group.items.iter().enumerate().map(|(i, item)| {
                    let on = selected == Some(item.id.as_str());
                    let (k, nid, value) = (key.clone(), id.to_owned(), item.id.clone());
                    let (text, soft) = (p.text, p.selected_soft);
                    // The section open: a tinted row with an accent bar at its left.
                    div()
                        .id(gpui::SharedString::from(format!("x-{}-{id}-{g}-{i}", key.1)))
                        .tab_index(0)
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl(px(10.))
                        .pr_2()
                        .h(px(30.))
                        .rounded(px(6.))
                        .border_l_2()
                        .border_color(if on { rgb(p.accent) } else { gpui::rgba(0) })
                        .cursor_pointer()
                        .text_sm()
                        .text_color(rgb(if on { p.text } else { p.muted }))
                        .when(on, |d| d.bg(rgb(p.selected)).font_weight(FontWeight::MEDIUM))
                        .when(!on, |d| d.hover(move |h| h.bg(rgb(soft)).text_color(rgb(text))))
                        .focus(move |f| f.bg(rgb(soft)).text_color(rgb(text)))
                        .child(item.label.clone())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.extensions.pages.nav_pending.insert(k.clone(), value.clone());
                            this.extension_call(k.clone(), Some((nid.clone(), value.clone())), cx)
                        }))
                })))
        }))
    }

    /// Cards in a grid, like the SSH profiles; the search box hides cards
    /// without the typed text.
    fn ext_cards(&self, key: &Key, id: &str, cards: &[Card], search: Option<&str>, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let input = search.and_then(|_| self.extensions.pages.search(key, id).cloned());
        let query = input.as_ref().map(|i| i.read(cx).text()).unwrap_or_default();
        let shown: Vec<(usize, &Card)> = cards.iter().enumerate().filter(|(_, c)| find::row_shown(&[c.title.clone(), c.subtitle.clone(), c.badge.clone()], &query)).collect();
        let none = shown.is_empty() && !cards.is_empty();
        let grid = div().flex().flex_wrap().gap_3().children(shown.into_iter().map(|(ix, c)| {
            let (k, cid, value) = (key.clone(), id.to_owned(), c.id.clone());
            let accent = p.accent;
            div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-{ix}", key.1)))
                .tab_index(0)
                .w(px(240.))
                .p_4()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface_card))
                .cursor_pointer()
                .hover(move |h| h.border_color(rgb(accent)))
                .focus(move |f| f.border_color(rgb(accent)))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(c.title.clone()))
                        .when(!c.badge.is_empty(), |d| d.child(div().flex_none().px_2().rounded(px(4.)).bg(rgb(p.surface_dark)).text_xs().text_color(rgb(p.muted)).child(c.badge.clone()))),
                )
                .when(!c.subtitle.is_empty(), |d| d.child(div().truncate().text_sm().text_color(rgb(p.muted)).child(c.subtitle.clone())))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((cid.clone(), value.clone())), cx)))
        }));
        let grid = grid.when(none, |d| d.child(div().text_sm().text_color(rgb(p.muted)).child(format!("Nothing matches \u{201c}{}\u{201d}.", query.trim()))));
        match (input, search) {
            (Some(input), Some(label)) => div().flex().flex_col().gap_3().child(field(p, label, input.into_any_element()).max_w(px(360.))).child(grid),
            _ => grid,
        }
    }

    /// A strip of tabs: the selected one underlined in the accent, each with
    /// a × when closable, and a + at the end when the extension adds tabs.
    /// With `menu`, a right click on a tab opens it as a tree line's menu.
    #[allow(clippy::too_many_arguments)]
    fn ext_tabs(&self, key: &Key, id: &str, tabs: &[ExtTab], selected: Option<&str>, closable: bool, add: Option<&str>, menu: &[String], finder: (bool, &[ExtTab]), dirty: &[String], p: &'static Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let actions: Vec<MenuAction> = menu.iter().map(|a| (a.clone(), None, false)).collect();
        let menu_view = self.tree_menu_view(key, id, p, cx);
        let event = |name: String, value: String, k: Key| cx.listener(move |this: &mut Workspace, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((name.clone(), value.clone())), cx));
        // More tabs than fit scroll sideways, each keeping its width; a tab
        // newly picked or opened is scrolled into view.
        let handle = {
            let mut all = self.extensions.pages.tab_scroll.borrow_mut();
            let (handle, shown) = all.entry((key.clone(), id.to_owned())).or_default();
            if shown.as_deref() != selected {
                *shown = selected.map(str::to_owned);
                if let Some(ix) = tabs.iter().position(|t| Some(t.id.as_str()) == selected) {
                    handle.scroll_to_item(ix);
                }
            }
            handle.clone()
        };
        let c = self.compact(key);
        let z = sizes(c);
        let strip = div().id(gpui::SharedString::from(format!("x-{}-{id}-strip", key.1))).min_w_0().overflow_x_scroll().track_scroll(&handle).flex().items_end().children(tabs.iter().enumerate().map(|(ix, t)| {
            let on = selected == Some(t.id.as_str());
            let text = p.text;
            let group = gpui::SharedString::from(format!("x-{}-{id}-{ix}-tab", key.1));
            let unsaved = dirty.contains(&t.id);
            // Cut by characters: gpui keeps a text's first, uncut measure, so a
            // shrunk label is clipped without its "…". The tooltip has it whole.
            let shown = end_cut(&t.label, TAB_CHARS);
            let cut = shown != t.label;
            let dot = || div().size(px(7.)).flex_none().rounded_full().bg(rgb(if on { p.text } else { p.muted }));
            div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-{ix}", key.1)))
                .group(group.clone())
                .tab_index(0)
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(6.))
                .cursor_pointer()
                .border_b_2()
                .border_color(rgb(if on { p.accent } else { p.surface }))
                .text_sm()
                .when(c, |d| d.text_size(px(z.text)))
                .text_color(rgb(if on { p.text } else { p.muted }))
                .hover(move |h| h.text_color(rgb(text)))
                .children(tab_marks(t, if on { p.text } else { p.muted }, p))
                .child(div().whitespace_nowrap().child(shown))
                .when(cut, |d| d.tooltip(portix_ui::tooltip(t.label.clone().into())))
                .when(closable, |d| {
                    // Unsaved, a dot holds the ×'s place; pointing at the tab brings the × back.
                    d.child(
                        div()
                            .relative()
                            .flex_none()
                            .child(
                                div()
                                    .id(gpui::SharedString::from(format!("x-{}-{id}-{ix}-close", key.1)))
                                    .px_1()
                                    .rounded(px(4.))
                                    .text_color(rgb(p.muted))
                                    .hover(move |h| h.text_color(rgb(text)))
                                    .when(unsaved, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
                                    .child("\u{00D7}")
                                    .on_click(event(format!("{id}-close"), t.id.clone(), key.clone()))
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                            )
                            .when(unsaved, |d| d.child(div().absolute().inset_0().flex().items_center().justify_center().group_hover(group.clone(), |s| s.invisible()).child(dot()))),
                    )
                })
                .when(unsaved && !closable, |d| d.child(dot()))
                .on_click(event(id.to_owned(), t.id.clone(), key.clone()))
                .when(!actions.is_empty(), |d| {
                    let (k, tid, item, actions) = (key.clone(), id.to_owned(), t.id.clone(), actions.clone());
                    d.on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                        this.extensions.pages.tree_menu = Some((k.clone(), tid.clone(), item.clone(), actions.clone(), e.position));
                        cx.notify();
                    }))
                })
        }));
        // A strip cut at an edge fades out there, so tabs past it read as there to scroll to.
        let (at, most) = (-handle.offset().x, handle.max_offset().width);
        let fade = |right: bool| {
            let (clear, solid) = (gpui::Hsla::from(rgb(p.surface)).opacity(0.), gpui::Hsla::from(rgb(p.surface)));
            div().absolute().top_0().bottom_0().w(px(24.)).map(|d| if right { d.right_0() } else { d.left_0() }).bg(gpui::linear_gradient(if right { 90. } else { 270. }, gpui::linear_color_stop(clear, 0.), gpui::linear_color_stop(solid, 1.)))
        };
        let strip = div().relative().min_w_0().flex().child(strip).when(at > px(1.), |d| d.child(fade(false))).when(most - at > px(1.), |d| d.child(fade(true)));
        // The + stays in view after the tabs, however many there are.
        let bar = div().id(gpui::SharedString::from(format!("x-{}-{id}-bar", key.1))).flex().items_end().border_b_1().border_color(rgb(p.border)).child(strip).children(menu_view);
        let bar = match add {
            Some(tip) => bar.child(
                div()
                    .id(gpui::SharedString::from(format!("x-{}-{id}-add", key.1)))
                    .tab_index(0)
                    .flex_none()
                    .px_3()
                    .py(px(6.))
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(p.muted))
                    .hover(|h| h.text_color(rgb(p.text)))
                    .tooltip(portix_ui::tooltip(tip.to_owned().into()))
                    .child("+")
                    .on_click(event(format!("{id}-add"), String::new(), key.clone())),
            ),
            None => bar,
        };
        match finder {
            (true, closed) => bar.child(self.tab_finder(key, id, tabs, closed, selected, p, cx)),
            _ => bar,
        }
    }

    /// The chevron after a tab strip and its dropdown: a search box, the open
    /// tabs, then the recently closed ones. A pick sends what a tab click
    /// sends, or `<id>-reopen` for a closed tab.
    #[allow(clippy::too_many_arguments)]
    fn tab_finder(&self, key: &Key, id: &str, tabs: &[ExtTab], closed: &[ExtTab], selected: Option<&str>, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let z = sizes(self.compact(key));
        let (k, tid) = (key.clone(), id.to_owned());
        let input = self.extensions.pages.tab_find.as_ref().filter(|(fk, fid, _)| fk == key && fid == id).map(|(_, _, i)| i.clone());
        let open = input.is_some();
        let (k1, id1, dense) = (k.clone(), tid.clone(), self.compact(key));
        let chevron = div()
            .id(gpui::SharedString::from(format!("x-{}-{id}-find", key.1)))
            .tab_index(0)
            .flex_none()
            .size(px(28.))
            .mt(px(2.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(p.selected)))
            .when(!open, |d| d.tooltip(portix_ui::tooltip("Find a tab".into())))
            .child(crate::ui::icons::caret(open, p.muted))
            .on_click(cx.listener(move |this: &mut Workspace, _: &ClickEvent, window, cx| {
                let pages = &mut this.extensions.pages;
                if pages.tab_find.is_some() {
                    pages.tab_find = None;
                } else {
                    let input = cx.new(|cx| TextInput::new(false, cx));
                    input.update(cx, |i, _| i.dense = dense);
                    cx.observe(&input, |_, _, cx| cx.notify()).detach();
                    window.focus(&input.focus_handle(cx));
                    this.extensions.pages.tab_find = Some((k1.clone(), id1.clone(), input));
                }
                cx.notify();
            }));
        let Some(input) = input else { return div().relative().flex_none().child(chevron) };
        let query = input.read(cx).text();
        // (event name, tab) for every tab the query keeps: open ones first.
        let pick = |c: &[ExtTab], name: String| c.iter().filter(|t| tab_matches(&format!("{} {}", t.tag, t.label), &query)).map(|t| (name.clone(), t.clone())).collect::<Vec<_>>();
        let open_rows = pick(tabs, tid.clone());
        let closed_rows = pick(closed, format!("{tid}-reopen"));
        // Enter with nothing typed stays on the tab in front.
        let on_front = query.is_empty().then(|| open_rows.iter().find(|(_, t)| Some(t.id.as_str()) == selected)).flatten();
        let first = on_front.or(open_rows.first()).or(closed_rows.first()).cloned();
        let row = |ix: String, name: String, t: ExtTab, on: bool| {
            let (k, v) = (k.clone(), t.id.clone());
            div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-find-{ix}", key.1)))
                .tab_index(0)
                .h(px(z.row))
                .flex_none()
                .flex()
                .items_center()
                .px_3()
                .mx_1()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(z.text))
                .text_color(rgb(if on { p.accent } else { p.text }))
                .hover(|h| h.bg(rgb(p.selected)))
                .focus(|f| f.bg(rgb(p.selected)))
                .gap_2()
                // In one column, as the tree has them, so the labels line up.
                .when(!t.icon.is_empty() || !t.tag.is_empty(), |d| d.child(div().w(px(36.)).flex_none().flex().items_center().children(tab_marks(&t, if on { p.accent } else { p.text }, p))))
                .child(div().min_w_0().truncate().child(t.label))
                .on_click(cx.listener(move |this: &mut Workspace, _: &ClickEvent, _, cx| {
                    this.extensions.pages.tab_find = None;
                    this.extension_call(k.clone(), Some((name.clone(), v.clone())), cx);
                }))
        };
        let empty = open_rows.is_empty() && closed_rows.is_empty();
        let header = div().px_3().pt_2().pb_1().text_size(px(z.small)).text_color(rgb(p.muted)).child("Recently closed");
        let list = div()
            .id(gpui::SharedString::from(format!("x-{}-{id}-find-list", key.1)))
            .flex()
            .flex_col()
            .py_1()
            .max_h(px(280.))
            .overflow_y_scroll()
            .children(open_rows.into_iter().enumerate().map(|(i, (n, t))| {
                let on = selected == Some(t.id.as_str());
                row(format!("o{i}"), n, t, on)
            }))
            .when(!closed_rows.is_empty(), |d| d.child(header))
            .children(closed_rows.into_iter().enumerate().map(|(i, (n, t))| row(format!("c{i}"), n, t, false)))
            .when(empty, |d| {
                let none = if query.trim().is_empty() { "No tabs open" } else { "No match" };
                d.child(div().px_3().py(px(6.)).text_size(px(z.text)).text_color(rgb(p.muted)).child(none))
            });
        let k2 = k.clone();
        let search = div()
            .p_2()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(p.border))
            .key_context("FindBox")
            .on_action(cx.listener(move |this, _: &PathGo, _, cx| {
                this.extensions.pages.tab_find = None;
                match &first {
                    Some((name, t)) => this.extension_call(k2.clone(), Some((name.clone(), t.id.clone())), cx),
                    None => cx.notify(),
                }
            }))
            .on_action(cx.listener(|this, _: &FindClose, _, cx| {
                this.extensions.pages.tab_find = None;
                cx.notify();
            }))
            // TextInput has no placeholder, so the hint is drawn over it while it is empty.
            .child(div().relative().child(input).when(query.is_empty(), |d| d.child(div().absolute().top_0().left(px(9.)).h_full().flex().items_center().text_size(px(z.text)).text_color(rgb(p.muted)).child("Search tabs"))));
        let panel = div().w(px(320.)).flex().flex_col().rounded(px(6.)).border_1().border_color(rgb(p.border)).bg(rgb(p.surface)).overflow_hidden().occlude().shadow_lg()
            // Escape from a row too, not only from the search box.
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| if e.keystroke.key == "escape" { this.extensions.pages.tab_find = None; cx.notify(); }))
            .child(search).child(list);
        // A cover over the window under the list: a press anywhere else closes it.
        let cover = div()
            .id(gpui::SharedString::from(format!("x-{}-{id}-find-cover", key.1)))
            .absolute()
            .top(px(-10_000.))
            .left(px(-10_000.))
            .size(px(30_000.))
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this: &mut Workspace, _: &gpui::MouseDownEvent, _, cx| {
                this.extensions.pages.tab_find = None;
                cx.notify();
            }));
        div()
            .relative()
            .flex_none()
            .child(chevron)
            .child(gpui::deferred(cover).with_priority(1))
            // It already sits under the chevron; a small gap only.
            .child(gpui::deferred(gpui::anchored().offset(gpui::point(px(0.), px(4.))).snap_to_window_with_margin(px(8.)).child(panel)).with_priority(2))
    }

    /// Moves a log's find bar to the next or previous match.
    fn log_step(&mut self, key: &Key, forward: bool, cx: &mut Context<Self>) {
        let pages = &self.extensions.pages;
        let query = pages.search(key, LOG).map(|i| i.read(cx).text()).unwrap_or_default();
        let Some(Some(Ok(tree))) = pages.pages.get(key).map(|p| p.tree.as_ref()) else { return };
        let count = log_of(tree).map_or(0, |(text, _)| find::find_in(&text, &query).len());
        let now = pages.found.get(key).copied().unwrap_or(0);
        self.extensions.pages.found.insert(key.clone(), find::step(now, count, forward));
        cx.notify();
    }

    /// Opens a log's find bar with the cursor in it.
    /// The system's file dialog; the chosen file's path, or with `read` its text, goes to the extension as `id`'s value.
    /// From a tree menu's `(item, action)`, the folder goes as that menu's `"path"`.
    pub(super) fn pick_file(k: Key, id: String, pick: Pick, menu: Option<(String, String)>, cx: &mut Context<Self>) {
        let folder = pick == Pick::Folder;
        let picked = cx.prompt_for_paths(PathPromptOptions { files: !folder, directories: folder, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(mut path) = paths.into_iter().next() else { return };
            // A path the extension gets may then be sent by it, or worked in when a folder, and only such a path.
            let data = extensions::data_file(&root(), &k.0);
            let kept = match pick {
                Pick::Path => extensions::pick_allow(&data, &path),
                Pick::Folder => extensions::folder_allow(&data, &path).and_then(|_| std::fs::canonicalize(&path).map(|p| path = p).map_err(|e| e.to_string())),
                Pick::Text => Ok(()),
            };
            if let Err(e) = kept {
                let _ = this.update(cx, |this, cx| this.toast("Could not keep the file chosen".into(), e, None, cx));
                return;
            }
            let read = pick == Pick::Text;
            let value = if read { runtime().spawn_blocking(move || read_text(&path)).await.unwrap_or_else(|e| Err(e.to_string())) } else { Ok(path.to_string_lossy().into_owned()) };
            let value = value.map(|v| match &menu {
                Some((item, action)) => serde_json::json!({ "item": item, "action": action, "path": v }).to_string(),
                None => v,
            });
            let _ = this.update(cx, |this, cx| match value {
                Ok(value) => this.extension_call(k, Some((id, value)), cx),
                Err(e) => this.toast("Could not read the file".into(), e, None, cx),
            });
        })
        .detach();
    }

    fn open_log_find(&mut self, key: &Key, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.extensions.pages.find_open.insert(key.clone());
        if let Some(input) = self.extensions.pages.search(key, LOG) {
            let handle: FocusHandle = input.read(cx).focus_handle(cx);
            window.focus(&handle);
        }
        cx.notify();
    }

    /// Empties and hides a log's find bar (Esc or its ×).
    fn close_log_find(&mut self, key: &Key, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.extensions.pages.find_open.remove(key);
        // The field goes away: the focus goes back to the window, so Cmd+F and the other keys still work.
        window.focus(&self.root_focus);
        if let Some(i) = self.extensions.pages.search(key, LOG) {
            i.update(cx, |i, cx| {
                i.clear();
                cx.notify();
            });
        }
        cx.notify();
    }

    /// A key with Cmd or Ctrl the page's boxes ask for, when the focus is not in
    /// the box (on the window, or in another part of the page): the box's own
    /// handler takes it first when the focus is inside. Cmd+F goes by `Find`.
    pub(crate) fn extension_key(&mut self, e: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        let m = &e.keystroke.modifiers;
        if !(m.platform || m.control) || matches!(e.keystroke.key.as_str(), "f") {
            return;
        }
        let Some(key) = self.extensions.pages.current.clone().filter(|_| self.view == View::ExtensionView) else { return };
        let Some(Ok(tree)) = self.extensions.pages.pages.get(&key).and_then(|p| p.tree.as_ref()) else { return };
        let typed = e.keystroke.unparse();
        let mut event = None;
        each(tree, &mut |n| {
            if let Node::Box { keys, pick, .. } = n
                && event.is_none()
            {
                event = keys.iter().find(|k| k.keys == typed).map(|k| (k.event.clone(), *pick));
            }
        });
        if let Some((event, pick)) = event {
            cx.stop_propagation();
            // A box that picks a file picks it on its keys too, as on its click.
            if let Some(pick) = pick {
                return Self::pick_file(key, event, pick, None, cx);
            }
            self.live_flush(&key, cx);
            self.extension_call(key, Some((event, String::new())), cx);
        }
    }

    /// Puts the cursor in the find bar of the log on screen (Cmd+F).
    pub(crate) fn find_in_extension(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(key) = self.extensions.pages.current.clone().filter(|_| self.view == View::ExtensionView) else { return };
        // A page built from primitives says itself what Cmd+F does.
        if self.primitive_find(&key, window, cx) {
            return;
        }
        self.open_log_find(&key, window, cx);
    }

    /// A log with its find bar: every match highlighted, the current one
    /// brighter and scrolled to; with no search, the newest lines in view.
    #[allow(clippy::too_many_arguments)]
    fn log(&self, key: &Key, text: &str, lines: &[LogLine], columns: &[String], live: bool, older: Option<&str>, (viewer, code): (bool, bool), p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let pages = &self.extensions.pages;
        let input = pages.search(key, LOG).cloned();
        let query = input.as_ref().map(|i| i.read(cx).text()).unwrap_or_default();
        let q = find::Query::parse(&query);
        // As the log search did: a search shows only the lines it keeps, unless turned off.
        let only = !pages.all_lines.contains(key) && !q.is_empty();
        let made_from = (pages.pages.get(key).map_or(0, |p| p.drawn), query.clone(), only);
        let cached = pages.log_rows.borrow().get(key).filter(|c| c.made_from == made_from).map(|c| (c.rows.clone(), c.total, c.matches.clone(), c.guides.clone(), c.comments.clone()));
        let (rows, total_rows, matches, guides, comments) = cached.unwrap_or_else(|| {
            // Plain text has only messages.
            let mut all: Vec<LogLine> = if lines.is_empty() {
                text_rows(text).into_iter().map(|l| LogLine { text: l.to_owned(), ..LogLine::default() }).collect()
            } else {
                lines.iter().map(|l| LogLine { time: local_time(&l.time), ..l.clone() }).collect()
            };
            let total = all.len();
            if only {
                all.retain(|l| q.keeps(&l.text));
            }
            let matches = if query.is_empty() { Vec::new() } else { find::find_in(&all.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n"), &query) };
            // Guides only on the whole text: a search's rows skip the lines between.
            let mut guides = vec![Vec::new(); if code && !only { all.len() } else { 0 }];
            if !guides.is_empty() && all.iter().map(|l| l.text.len() + 1).sum::<usize>() <= crate::ui::text_input::GUIDES_MAX {
                let joined = all.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
                for (o, c, ind) in crate::ui::text_input::bracket_pairs(&joined) {
                    guides[o + 1..c].iter_mut().for_each(|g| g.push((o, ind)));
                }
            }
            let comments = if code && !only { crate::ui::text_input::block_comment_rows(all.iter().map(|l| l.text.as_str())) } else { Vec::new() };
            let (rows, matches, guides, comments) = (Rc::new(all), Rc::new(matches), Rc::new(guides), Rc::new(comments));
            // One log's rows are kept, the one drawn: others are made again when shown.
            let mut cache = pages.log_rows.borrow_mut();
            cache.clear();
            cache.insert(key.clone(), LogRows { made_from, rows: rows.clone(), total, matches: matches.clone(), guides: guides.clone(), comments: comments.clone() });
            (rows, total, matches, guides, comments)
        });
        let current = pages.found.get(key).copied().unwrap_or(0).min(matches.len().saturating_sub(1));
        // Finding, an empty row after the last line lets any match scroll to the
        // top, as in an editor; without it the last screenful of matches cannot move up.
        let (room, room_h) = (matches.len() > 1, self.window_height);
        let count_lines = rows.len() + usize::from(room);
        let scroll = pages.scrolls.get(key);
        if let Some(s) = scroll {
            // A line that can be shown whole is known by its event, which stays as it opens.
            let line_key = |l: &LogLine| if l.open.is_empty() { format!("{}{}", l.time, l.text) } else { l.open.clone() };
            let first = rows.first().map(line_key).unwrap_or_default();
            let lens: Vec<usize> = rows.iter().map(|l| l.text.len()).chain(room.then_some(usize::MAX)).collect();
            let (old, same_start) = (s.lens.borrow().len(), *s.first.borrow() == first);
            // Older lines put before the ones shown: the list keeps its place.
            let added = count_lines.saturating_sub(old);
            let prepended = !same_start && added > 0 && old > 0 && rows.get(added).map(line_key).as_ref() == Some(&*s.first.borrow()) && lens[added..] == s.lens.borrow()[..];
            if old != count_lines || !same_start || *s.lens.borrow() != lens {
                if prepended {
                    s.handle.splice(0..0, added);
                } else if same_start && count_lines >= old {
                    let changed: Vec<usize> = s.lens.borrow().iter().zip(&lens).enumerate().filter(|(_, (a, b))| a != b).map(|(ix, _)| ix).collect();
                    for ix in changed {
                        s.handle.splice(ix..ix + 1, 1);
                    }
                    s.handle.splice(old..old, count_lines - old);
                } else {
                    s.handle.reset(count_lines);
                    // A reset forgets the scroll: the current match is brought back
                    // below, or the list would sit at its end, in the room past it.
                    s.target.borrow_mut().clear();
                    // A text that does not grow reads from its start.
                    if !live && lines.is_empty() {
                        s.handle.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: px(0.) });
                    }
                }
                *s.first.borrow_mut() = first;
                *s.lens.borrow_mut() = lens;
            }
            if query.is_empty() {
                s.target.borrow_mut().clear();
            } else if let Some((line, range)) = matches.get(current) {
                let target = format!("{current}:{query}");
                if *s.target.borrow() != target {
                    // Straight to the line, two lines above it showing: reveal
                    // works from heights, and lines not drawn yet have none.
                    s.handle.scroll_to(gpui::ListOffset { item_ix: *line, offset_in_item: px(0.) });
                    s.aim.set(Some((*line, range.start)));
                    *s.target.borrow_mut() = target;
                }
            }
        }
        let mut by_line: HashMap<usize, Vec<(std::ops::Range<usize>, HighlightStyle)>> = HashMap::new();
        for (ix, (line, range)) in matches.iter().enumerate() {
            let on = ix == current;
            // The current match is solid amber; the others are the same amber at a quarter strength, so they read as one family on any log background.
            let background = if on { rgb(p.amber) } else { rgba(p.amber << 8 | 0x47) };
            let style = HighlightStyle { background_color: Some(background.into()), color: on.then(|| rgb(p.bg).into()), ..Default::default() };
            by_line.entry(*line).or_default().push((range.clone(), style));
        }
        let no_match = only && rows.is_empty() && total_rows > 0;
        let count = match matches.len() {
            _ if query.is_empty() => String::new(),
            _ if only => format!("{} of {total_rows} lines", rows.len()),
            0 => "No match".into(),
            n => format!("{} of {n}{}", current + 1, if n == find::MAX_MATCHES { "+" } else { "" }),
        };
        let copied = pages.copied.get(key).cloned().unwrap_or_default();
        // A viewer's find stays out of the way until asked for: Cmd+F opens it.
        let finding = pages.find_open.contains(key) || !query.is_empty();
        // A log keeps its find bar and buttons as they are; a viewer has its own, quieter ones.
        let (bar, find) = if viewer {
            (None, Some({
                let (k1, k2, k3, k4, k5) = (key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
                let copied = pages.copied.get(key).cloned().unwrap_or_default();
                // A small square button in the corner, as an editor's find widget has.
                let tool = move |id: String, icon: Option<Glyph>, text: &'static str, tip: &'static str, on: bool| {
                    let card = p.surface_card;
                    div()
                        .id(gpui::SharedString::from(id))
                        .tab_index(0)
                        .size(px(26.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_sm()
                        .text_color(rgb(if on { p.accent } else { p.muted }))
                        .when(on, |d| d.bg(gpui::rgba((p.accent << 8) | 0x24)))
                        .hover(move |h| h.bg(rgb(card)))
                        .tooltip(portix_ui::tooltip(tip.into()))
                        .when_some(icon, |d, g| d.child(gpui::img(crate::ui::icons::glyph(g, if on { p.accent } else { p.muted })).size(px(16.))))
                        .when(icon.is_none(), |d| d.child(text))
                };
                div()
                    .key_context("FindBar")
                    .on_action(cx.listener(move |this, _: &FindNext, _, cx| this.log_step(&k1, true, cx)))
                    .on_action(cx.listener(move |this, _: &FindPrev, _, cx| this.log_step(&k2, false, cx)))
                    .on_action(cx.listener(move |this, _: &FindClose, window, cx| this.close_log_find(&k3, window, cx)))
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(rgb(p.surface))
                    .font_family(".SystemUIFont")
                    // Open, a strip over the lines, so it hides none of them; closed, a note in the corner.
                    .map(|d| if finding {
                        d.justify_end().px_2().py_1().border_b_1().border_color(rgb(p.border))
                    } else {
                        // Over the lines: a press here is not a press on the line under it, which would copy it.
                        d.occlude().absolute().top(px(6.)).right(px(16.)).p_1().rounded(px(6.)).border_1().border_color(rgb(p.border))
                    })
                    .map(|d| if !finding {
                        d.child(div().px_1().text_xs().text_color(rgb(p.accent)).child(copied.clone()))
                    } else {
                        let (k_only, k_close) = (key.clone(), key.clone());
                        let only_on = !self.extensions.pages.all_lines.contains(key);
                        let count = if count.is_empty() { String::new() } else if count == "No match" { "No results".into() } else { count.clone() };
                        d.children(input.map(|i| div().flex_1().min_w(px(100.)).max_w(px(280.)).flex().flex_col().child(i)))
                            .child(div().flex_none().min_w(px(64.)).px_1().whitespace_nowrap().text_xs().text_color(rgb(p.muted)).child(count))
                            .child(tool(format!("x-{}-find-prev", key.1), None, "\u{2191}", "Previous match", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.log_step(&k4, false, cx))))
                            .child(tool(format!("x-{}-find-next", key.1), None, "\u{2193}", "Next match", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.log_step(&k5, true, cx))))
                            // Only matching: the lines the search keeps, or every line with the matches marked.
                            .child(tool(format!("x-{}-only", key.1), Some(Glyph::FilterList), "", "Only matching lines", only_on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let all = &mut this.extensions.pages.all_lines;
                                if !all.remove(&k_only) {
                                    all.insert(k_only.clone());
                                }
                                this.extensions.pages.found.remove(&k_only);
                                cx.notify();
                            })))
                            .child(tool(format!("x-{}-find-close", key.1), None, "\u{00D7}", "Close (Esc)", false).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.close_log_find(&k_close, window, cx))))
                    })
            }))
        } else {
            (Some({
                let (k1, k2, k3, k4, k5) = (key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
                let (copy_key, copy_lines) = (key.clone(), rows.clone());
                // Copy all copies a text as it is, unless a search shows only some of it.
                let whole = (lines.is_empty() && !only).then(|| text.to_owned());
                let copied = pages.copied.get(key).cloned().unwrap_or_default();
                div()
                    .key_context("FindBar")
                    .on_action(cx.listener(move |this, _: &FindNext, _, cx| this.log_step(&k1, true, cx)))
                    .on_action(cx.listener(move |this, _: &FindPrev, _, cx| this.log_step(&k2, false, cx)))
                    .on_action(cx.listener(move |this, _: &FindClose, _, cx| {
                        if let Some(i) = this.extensions.pages.search(&k3, LOG) {
                            i.update(cx, |i, cx| {
                                i.clear();
                                cx.notify();
                            });
                        }
                    }))
                    .flex()
                    .items_center()
                    .gap_3()
                    // The find field with its steps beside it, one 32 px line.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_sm().text_color(rgb(p.muted)).child("Find"))
                            .children(input.map(|i| {
                                // An × inside the field empties it, as Esc does.
                                let clear = (!query.is_empty()).then(|| {
                                    let i = i.clone();
                                    div()
                                        .id(gpui::SharedString::from(format!("x-{}-find-clear", key.1)))
                                        .absolute()
                                        .right(px(6.))
                                        .top(px(6.))
                                        .size(px(20.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .text_color(rgb(p.muted))
                                        .hover(|h| h.bg(rgb(p.selected_soft)).text_color(rgb(p.text)))
                                        .cursor_pointer()
                                        .child("\u{00D7}")
                                        .on_click(move |_: &ClickEvent, window, cx| {
                                            i.update(cx, |i, cx| {
                                                i.clear();
                                                cx.notify();
                                            });
                                            i.read(cx).focus_handle(cx).focus(window);
                                        })
                                });
                                div().w(px(220.)).relative().flex().flex_col().child(i).children(clear)
                            }))
                            .child(
                                div()
                                    .flex()
                                    .h(px(32.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .overflow_hidden()
                                    .child(step(p, format!("x-{}-find-prev", key.1), "\u{2191}", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.log_step(&k4, false, cx))))
                                    .child(step(p, format!("x-{}-find-next", key.1), "\u{2193}", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.log_step(&k5, true, cx)))),
                            )
                            .child({
                                // Only matching: the lines the search keeps, or every line with the matches marked.
                                let on = !self.extensions.pages.all_lines.contains(key);
                                let k = key.clone();
                                div()
                                    .id(gpui::SharedString::from(format!("x-{}-only", key.1)))
                                    .h(px(32.))
                                    .px_3()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(if on { p.accent } else { p.border }))
                                    .when(on, |d| d.bg(gpui::rgba((p.accent << 8) | 0x1f)))
                                    .cursor_pointer()
                                    .text_sm()
                                    .text_color(rgb(if on { p.accent } else { p.muted }))
                                    .child(if on { "\u{2713} Only matching" } else { "Only matching" })
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        let all = &mut this.extensions.pages.all_lines;
                                        if !all.remove(&k) {
                                            all.insert(k.clone());
                                        }
                                        this.extensions.pages.found.remove(&k);
                                        cx.notify();
                                    }))
                            })
                            // Room for "3 of 12" only while finding, so the hint beside it fits otherwise.
                            .when(!count.is_empty(), |d| d.child(div().flex_none().min_w(px(72.)).whitespace_nowrap().text_sm().text_color(rgb(p.muted)).child(count))),
                    )
                    // Kept to the right; too narrow, it ends in "…" rather than losing its start.
                    .child(
                        div().flex_1().min_w_0().flex().justify_end().child(
                            div().min_w_0().text_sm().truncate().text_color(rgb(if copied.is_empty() { p.muted } else { p.accent })).child(if copied.is_empty() { "Click or drag to copy".to_owned() } else { copied }),
                        ),
                    )
                    .child(icon_button(p, gpui::SharedString::from(format!("x-{}-copy-all", key.1)), Glyph::Copy, "Copy all", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let (all, n) = match &whole {
                            Some(t) => (t.clone(), t.lines().count()),
                            None => (copy_lines.iter().map(copy_line).collect::<Vec<_>>().join("\n"), copy_lines.len()),
                        };
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(all));
                        this.extensions.pages.copied.insert(copy_key.clone(), format!("Copied {n} lines"));
                        cx.notify();
                    })))
            }), None)
        };
        // Columns: time, level, source, message. Only the lines in view are drawn.
        // A time with its day takes two short lines (time over date), so the
        // message keeps most of the width.
        let time_w = rows.iter().map(|r| stamp_lines(&r.time).map(|s| s.chars().count()).max().unwrap_or(0)).max().filter(|n| *n > 0).map(|n| chars_width(n, 60., 160.));
        let level_w = rows.iter().any(|r| !r.level.is_empty()).then_some(56.);
        let source_w = rows.iter().take(2000).map(|r| source_parts(&r.source).map(|s| s.chars().count()).max().unwrap_or(0)).max().filter(|n| *n > 0).map(|n| chars_width(n, 60., 200.));
        let by_line = Rc::new(RefCell::new(by_line));
        let (list_rows, this, list_key) = (rows.clone(), cx.entity().downgrade(), key.clone());
        let (row_guides, row_comments) = (guides.clone(), comments.clone());
        let picked = pages.picked.get(key).copied();
        let pick_bg = gpui::rgba((p.accent << 8) | 0x55);
        let list_id = gpui::SharedString::from(format!("x-{}-log", key.1));
        let state = scroll.map_or_else(|| ListState::new(count_lines, ListAlignment::Bottom, px(600.)), |s| s.handle.clone());
        // Scrolled up to the first line: the extension is asked for older ones, once at a time.
        let (this_older, k_older, older) = (cx.entity().downgrade(), key.clone(), older.map(str::to_owned));
        // First line asks for them too: the list does not call its scroll handler for a jump.
        let top_older = (this_older.clone(), k_older.clone(), older.clone());
        state.set_scroll_handler(move |e, _, cx| {
            let Some(event) = older.clone().filter(|_| e.visible_range.start == 0) else { return };
            let _ = this_older.update(cx, |this, cx| {
                if this.extensions.pages.pages.get(&k_older).is_some_and(|p| p.calls == 0) {
                    this.call(k_older.clone(), Some((event, String::new())), true, cx);
                }
            });
        });
        // Too few lines to fill the box, there is nothing to scroll up to the top with:
        // older ones are asked for at once, until it is full or there are none.
        let shown = state.viewport_bounds().size.height;
        if let Some(event) = top_older.2.clone().filter(|_| shown > px(0.) && state.max_offset_for_scrollbar().height <= px(0.) && !rows.is_empty())
            && self.extensions.pages.older_asked.borrow_mut().insert(key.clone(), rows.len()) != Some(rows.len())
        {
            let (this, k) = (cx.entity().downgrade(), key.clone());
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.extensions.pages.pages.get(&k).is_some_and(|p| p.calls == 0) {
                        this.call(k, Some((event, String::new())), true, cx);
                    }
                });
            });
        }
        let (aim, aim_list, track) = (scroll.map(|s| s.aim.clone()), state.clone(), state.clone());
        // The list's width from the last frame: a line measured without it wraps less than
        // it draws, so a few lines came out taller than counted and the first was cut off.
        let row_w = Some(track.viewport_bounds().size.width).filter(|w| *w > px(0.));
        let list = list(state, move |ix, _, _| {
            let Some(line) = list_rows.get(ix) else {
                return div().h(px(room_h)).into_any_element();
            };
            let tone = line.status.map(|s| status_color(p, s));
            // The badge, the bar and the tint say the level; the message stays
            // readable. Without a badge, the colour is the only sign.
            let text_color = match (line.status, line.level.is_empty()) {
                (Some(Status::Error), true) => p.danger,
                (Some(Status::Warning), true) => p.amber,
                _ => p.text,
            };
            // An empty line still takes a line's height.
            // A line sent whole shows its first SHOWN characters; Copy line copies all.
            let message = match line.text.char_indices().nth(SHOWN) {
                _ if line.text.is_empty() => " ".to_owned(),
                Some((end, _)) => format!("{} \u{2026}", &line.text[..end]),
                None => line.text.clone(),
            };
            // Code keeps its indent apart, so a wrapped row starts under the line's text
            // rather than at the left edge; a row of only spaces keeps them as its text.
            let lead = if code { message.len() - message.trim_start_matches([' ', '\t']).len() } else { 0 };
            let lead = if lead == message.len() { 0 } else { lead };
            let (this_down, this_move, this_up) = (this.clone(), this.clone(), this.clone());
            let (k_down, k_move, k_up, all) = (list_key.clone(), list_key.clone(), list_key.clone(), list_rows.clone());
            // Several lines picked: whole rows; text in one line: just that text.
            let (on, text_pick) = match picked {
                Some((a, b)) if a.0 != b.0 => ((a.0.min(b.0)..=a.0.max(b.0)).contains(&ix), None),
                Some((a, b)) if a.0 == ix && a.1 != b.1 => (false, Some(a.1.min(b.1)..a.1.max(b.1).min(message.len()))),
                _ => (false, None),
            };
            let selecting_text = text_pick.is_some();
            let mut highlights = match text_pick {
                Some(r) => vec![(r, HighlightStyle { background_color: Some(pick_bg.into()), ..Default::default() })],
                None => by_line.borrow().get(&ix).cloned().unwrap_or_default(),
            };
            if code && !selecting_text {
                // A row inside a `/* … */` from a row above is muted up to where it closes.
                let from = row_comments.get(ix).copied().flatten().map_or(0, |end| end.min(message.len()));
                // Past a cut row's end, or inside its "…": the whole shown row is muted.
                let from = if message.is_char_boundary(from) && line.text.get(..from) == message.get(..from) { from } else { message.len() };
                if from > 0 {
                    highlights.push((0..from, HighlightStyle { color: Some(rgb(p.muted).into()), ..Default::default() }));
                }
                highlights.extend(code_highlights(&message[from..], p).into_iter().map(|(r, h)| (r.start + from..r.end + from, h)));
            }
            let highlights: Vec<_> = highlights
                .into_iter()
                .filter_map(|(r, h)| {
                    let r = r.start.max(lead) - lead..r.end.max(lead) - lead;
                    (!r.is_empty()).then_some((r, h))
                })
                .collect();
            let indent = (lead > 0).then(|| div().flex_none().child(message[..lead].to_owned()));
            let styled = StyledText::new(message[lead..].to_owned()).with_highlights(highlights);
            let layout = styled.layout().clone();
            let (at_down, at_move) = (layout.clone(), layout.clone());
            // The match to bring into view is in this line: once laid out, scroll
            // so its own row of text shows, with two rows above it.
            let aim_here = aim.clone().filter(|a| a.get().is_some_and(|(l, _)| l == ix));
            let aim_list = aim_list.clone();
            let len = message.len();
            let at = move |l: &gpui::TextLayout, pos| (l.index_for_position(pos).unwrap_or_else(|i| i) + lead).min(len);
            let hover = p.selected_soft;
            div()
                .id(gpui::SharedString::from(format!("{list_id}-{ix}")))
                .map(|d| match row_w {
                    Some(w) => d.w(w),
                    None => d.w_full(),
                })
                .flex()
                .when(code, |d| d.pr_2().line_height(px(20.)))
                .when(!code, |d| d.items_start().gap_3().pl_2().pr_3().py(px(4.)).line_height(px(18.)).border_l_2())
                .border_color(match line.status {
                    Some(Status::Error | Status::Warning) => rgb(tone.unwrap_or(p.border)),
                    _ => gpui::rgba(0),
                })
                .cursor_pointer()
                .when(line.status == Some(Status::Error), |d| d.bg(gpui::rgba((p.danger << 8) | 0x14)))
                // Code reads as one block: no alternate shading.
                .when(line.status != Some(Status::Error), |d| d.when(ix % 2 == 1 && !code, |d| d.bg(gpui::rgba((p.surface << 8) | 0x80))))
                .when(code, |d| {
                    // The body editor's gutter: same width, tint, number place and divider.
                    d.child(
                        div()
                            .w(px(crate::ui::text_input::GUTTER))
                            .flex_none()
                            .pr(px(12.))
                            .text_right()
                            .text_color(rgb(p.muted))
                            .bg(portix_ui::alpha(p.text, 0.05))
                            .border_r_1()
                            .border_color(rgb(crate::ui::form_widgets::INPUT_BORDER))
                            .child(format!("{}", ix + 1)),
                    )
                })
                .hover(move |h| h.bg(rgb(hover)))
                .when(on, |d| d.bg(rgb(p.selected)))
                .when_some(time_w, |d, w| {
                    let mut parts = stamp_lines(&line.time);
                    let first = parts.next().unwrap_or_default().to_owned();
                    let rest = parts.next().map(str::to_owned);
                    d.child(
                        div()
                            .w(px(w))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .whitespace_nowrap()
                            .child(div().text_color(rgb(p.text)).child(first))
                            .when_some(rest, |d, r| d.child(div().text_xs().text_color(rgb(p.muted)).child(r))),
                    )
                })
                .when_some(level_w, |d, w| {
                    d.child(div().w(px(w)).flex_none().flex().when(!line.level.is_empty(), |d| {
                        let c = tone.unwrap_or(p.muted);
                        d.child(div().px_1().rounded(px(3.)).bg(gpui::rgba((c << 8) | 0x24)).text_color(rgb(c)).child(line.level.clone()))
                    }))
                })
                // Pod over container, one line each as the time over its day: every row
                // keeps the same height however long the names, and the full one is a hover away.
                .when_some(source_w, |d, w| {
                    let fits = ((w - 8.) / 7.2) as usize;
                    let cut = source_parts(&line.source).any(|s| s.chars().count() > fits);
                    d.child(
                        div()
                            .id(("log-source", ix))
                            .w(px(w))
                            .flex_none()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .text_color(rgb(p.muted))
                            .children(source_parts(&line.source).map(|s| div().whitespace_nowrap().child(middle_cut(s, fits))))
                            .when(cut, |d| d.tooltip(portix_ui::tooltip(line.source.clone().into()))),
                    )
                })
                // The message wraps in the room left; a cut line says what is left under it.
                .child(div().flex_1().min_w_0().flex().flex_col().when(code, |d| d.pl(px(8.))).child(div().relative().cursor(gpui::CursorStyle::IBeam).text_color(rgb(text_color)).flex().children(guide_lines(&list_rows, row_guides.get(ix), p)).children(indent).child(div().flex_1().min_w_0().child(styled)).when_some(aim_here, |d, aim| {
                    d.on_children_prepainted(move |bounds, window, _| {
                        let (Some(text), Some((_, at))) = (bounds.first(), aim.take()) else { return };
                        let Some(pos) = layout.position_for_index(at.saturating_sub(lead)) else { return };
                        let down = pos.y - text.origin.y + px(4.) - px(36.);
                        // The list is mid-layout here and holds its state: scroll once it is done.
                        if down > px(0.) {
                            let list = aim_list.clone();
                            window.on_next_frame(move |window, _| {
                                list.scroll_to(gpui::ListOffset { item_ix: ix, offset_in_item: down });
                                window.refresh();
                            });
                        }
                    })
                })).when(line.total > 0, |d| d.child(long_line_bar(p, line, this.clone(), list_key.clone()))))
                // Press and drag within a line's text to pick some of it, or across
                // lines (or Shift+click) to pick them; letting go copies what is
                // picked, the whole line for a plain click.
                .on_mouse_down(gpui::MouseButton::Left, move |ev: &gpui::MouseDownEvent, _, cx: &mut gpui::App| {
                    let here = (ix, at(&at_down, ev.position));
                    let _ = this_down.update(cx, |this, cx| {
                        let pages = &mut this.extensions.pages;
                        let anchor = if ev.modifiers.shift { pages.picked.get(&k_down).map_or(here, |p| p.0) } else { here };
                        pages.picked.insert(k_down.clone(), (anchor, here));
                        pages.dragging = Some(k_down.clone());
                        cx.notify();
                    });
                })
                .on_mouse_move(move |ev: &gpui::MouseMoveEvent, _, cx: &mut gpui::App| {
                    if ev.pressed_button != Some(gpui::MouseButton::Left) {
                        return;
                    }
                    let here = (ix, at(&at_move, ev.position));
                    let _ = this_move.update(cx, |this, cx| {
                        let pages = &mut this.extensions.pages;
                        if pages.dragging.as_ref() == Some(&k_move) && let Some(p) = pages.picked.get_mut(&k_move) && p.1 != here {
                            p.1 = here;
                            cx.notify();
                        }
                    });
                })
                .on_mouse_up(gpui::MouseButton::Left, move |_: &gpui::MouseUpEvent, _, cx: &mut gpui::App| {
                    let picked = this_up.update(cx, |this, _| {
                        let pages = &mut this.extensions.pages;
                        pages.dragging.take()?;
                        pages.picked.get(&k_up).copied()
                    });
                    let Ok(Some((a, b))) = picked else { return };
                    let (copy, said) = picked_text(&all, a, b);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy));
                    let _ = this_up.update(cx, |this, cx| {
                        this.extensions.pages.copied.insert(k_up.clone(), said);
                        cx.notify();
                    });
                })
                .into_any_element()
        })
        // As tall as its lines, up to the room there is: a few lines (a search's)
        // sit at the top, not at the bottom under an empty space. With the empty row
        // past the end, it fills the box instead: inferred, it would grow by that row.
        .with_sizing_behavior(if room { gpui::ListSizingBehavior::Auto } else { gpui::ListSizingBehavior::Infer })
        .when(room, |l| l.flex_1())
        .flex_shrink()
        .min_h_0()
        .py_1();
        // Column headings, as wide as the columns below; only for a log in columns.
        let header = (time_w.is_some() || level_w.is_some() || source_w.is_some()).then(|| {
            let name = |i: usize| columns.get(i).cloned().unwrap_or_else(|| ["Time", "Level", "Source", "Message"][i].to_owned());
            let head = |w: f32, i: usize| div().w(px(w)).flex_none().child(name(i));
            div()
                .flex()
                .gap_3()
                .pl_2()
                .pr_3()
                .py(px(6.))
                .border_l_2()
                .border_color(gpui::rgba(0))
                .border_b_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface))
                .font_family(".SystemUIFont")
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.muted))
                .when_some(time_w, |d, w| d.child(head(w, 0)))
                .when_some(level_w, |d, w| d.child(head(w, 1)))
                .when_some(source_w, |d, w| d.child(head(w, 2)))
                .child(div().flex_1().child(name(3)))
        });
        if viewer {
            // A bar on the right to drag through a long log; the wheel moves it too.
            // Sizes come from the last frame: the wheel redraws the page, so it keeps up.
            let (max, view) = (track.max_offset_for_scrollbar().height, track.viewport_bounds().size.height);
            let thumb_of = |max: gpui::Pixels, view: gpui::Pixels| (view * (view / (view + max))).max(px(24.)).min(view);
            let scrollbar = (max > px(0.) && view > px(0.)).then(|| {
                let thumb = thumb_of(max, view);
                let top = (-track.scroll_px_offset_for_scrollbar().y / max).clamp(0., 1.) * (view - thumb);
                let (seek, (this, k, older)) = (track.clone(), top_older);
                div()
                    .id(gpui::SharedString::from(format!("x-{}-scrollbar", key.1)))
                    // Over the lines: a press here is not a press on the line under it, which would copy it.
                    .occlude()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(12.))
                    .group("log-bar")
                    .on_drag(DraggedBar(key.clone()), |v, _, _, cx| cx.new(|_| DraggedBar(v.0.clone())))
                    .on_drag_move::<DraggedBar>(move |e, window, cx| {
                        let (b, max) = (e.bounds, seek.max_offset_for_scrollbar().height);
                        let thumb = thumb_of(max, b.size.height);
                        let r = ((e.event.position.y - b.top() - thumb / 2.) / (b.size.height - thumb).max(px(1.))).clamp(0., 1.);
                        seek.set_offset_from_scrollbar(gpui::point(px(0.), max * r));
                        window.refresh();
                        // At the first line the extension is asked for older ones, as the wheel does.
                        if let Some(event) = older.clone().filter(|_| r == 0.) {
                            let _ = this.update(cx, |this, cx| {
                                if this.extensions.pages.pages.get(&k).is_some_and(|p| p.calls == 0) {
                                    this.call(k.clone(), Some((event, String::new())), true, cx);
                                }
                            });
                        }
                    })
                    .child(div().absolute().right(px(3.)).top(top).h(thumb).w(px(6.)).rounded(px(3.)).bg(rgb(p.border)).group_hover("log-bar", |s| s.bg(rgb(p.muted))))
            });
            let list = div().relative().flex().flex_col().when(room, |d| d.flex_1()).flex_shrink().min_h_0().child(list.w_full()).children(scrollbar);
            // Closed, only "Copied …" shows in the corner, and only once something was copied.
            let (strip, corner) = if finding { (find, None) } else { (None, find.filter(|_| !copied.is_empty())) };
            let code_title = div()
                .flex_none()
                .h(px(32.))
                .flex()
                .items_center()
                .justify_end()
                .px_3()
                .border_b_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface))
                .text_xs()
                .text_color(rgb(p.muted))
                // Every line, not just those find shows.
                .child(if total_rows == 1 { "1 line".to_owned() } else { format!("{total_rows} lines") });
            let body = div().relative().flex_1().min_h(px(240.)).flex().flex_col().rounded(px(6.)).border_1().border_color(rgb(p.border)).bg(rgb(p.surface_dark)).font_family(crate::ui::MONO).text_xs().overflow_hidden().when(code, |d| d.child(code_title)).children(strip).children(header).child(list).when(no_match, |d| {
                d.child(
                    div()
                        .p_4()
                        .font_family(".SystemUIFont")
                        .text_sm()
                        .text_color(rgb(p.muted))
                        .child(format!("No line matches. Find looks through the {total_rows} lines loaded; pick another time range to look through others.")),
                )
            });
            body.children(corner).into_any_element()
        } else {
            // First and last line, a click away in a long log (an hour, 2000 lines).
            let jump = (rows.len() > 1).then(|| {
                let (top, bottom, last) = (track.clone(), track, rows.len() - 1);
                let go = |id: &str, icon: Glyph, tip: &'static str| {
                    div()
                        .id(gpui::SharedString::from(format!("x-{}-{id}", key.1)))
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(p.surface_card)))
                        .tooltip(portix_ui::tooltip(tip.into()))
                        .child(gpui::img(crate::ui::icons::glyph(icon, p.text)).size(px(16.)))
                };
                div()
                    // Over the lines: a click here is not a click on the line under it, which would copy it.
                    .occlude()
                    .absolute()
                    .right(px(12.))
                    .bottom(px(12.))
                    .flex()
                    .flex_col()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.surface))
                    .overflow_hidden()
                    .font_family(".SystemUIFont")
                    .child(go("to-top", Glyph::ToTop, "First line").on_click(move |_: &ClickEvent, window, cx| {
                        top.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: px(0.) });
                        window.refresh();
                        let (this, k, older) = &top_older;
                        if let Some(event) = older.clone() {
                            let _ = this.update(cx, |this, cx| {
                                if this.extensions.pages.pages.get(k).is_some_and(|p| p.calls == 0) {
                                    this.call(k.clone(), Some((event, String::new())), true, cx);
                                }
                            });
                        }
                    }))
                    .child(go("to-bottom", Glyph::ToBottom, "Last line").border_t_1().border_color(rgb(p.border)).on_click(move |_: &ClickEvent, window, _| {
                        // The room past the end is not a line: the last one sits at the bottom.
                        if room { bottom.scroll_to_reveal_item(last) } else { bottom.scroll_to(gpui::ListOffset { item_ix: last + 1, offset_in_item: px(0.) }) }
                        window.refresh();
                    }))
            });
            let body = div().relative().flex_1().min_h(px(240.)).flex().flex_col().rounded(px(6.)).border_1().border_color(rgb(p.border)).bg(rgb(p.surface_dark)).font_family(crate::ui::MONO).text_xs().overflow_hidden().children(header).child(list).when(no_match, |d| {
                d.child(
                    div()
                        .p_4()
                        .font_family(".SystemUIFont")
                        .text_sm()
                        .text_color(rgb(p.muted))
                        .child(format!("No line matches. Find looks through the {total_rows} lines loaded; pick another time range to look through others.")),
                )
            }).children(jump);
            div().flex_1().min_h(px(240.)).flex().flex_col().gap_2().children(bar).child(body).into_any_element()
        }
    }
}

/// Steps in a row: a mark that says done, failed or waiting (in words as
/// well as color), the label, and what it found.
/// A column with steps in it is a connection being made: Portix shows it
/// in a card at the middle of the page, as its own connect screen.
/// A thin bar sliding along the top of the content while the extension works.
/// How long the call has been running, counting up, where a loading bar was.
fn busy_time(p: &'static Palette, since: Instant) -> impl IntoElement {
    use gpui::AnimationExt;
    div()
        .absolute()
        .top_0()
        .right_0()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.surface_card))
        .text_xs()
        .text_color(rgb(p.muted))
        .with_animation("ext-busy", gpui::Animation::new(Duration::from_secs(1)).repeat(), move |d, _| d.child(took(since.elapsed())))
}

/// A time as the API client writes it: ns, µs and ms, then s and m.
fn took(d: Duration) -> String {
    match d.as_nanos() {
        n if n < 1_000 => format!("{n} ns"),
        n if n < 1_000_000 => format!("{} \u{b5}s", n / 1_000),
        _ => match d.as_millis() {
            m if m < 1_000 => format!("{m} ms"),
            // Cut, not rounded, so 9999 ms stays under 10 s.
            m if m < 10_000 => format!("{}.{:02} s", m / 1000, m % 1000 / 10),
            m if m < 60_000 => format!("{}.{} s", m / 1000, m % 1000 / 100),
            m => format!("{} m {:02} s", m / 60_000, m / 1000 % 60),
        },
    }
}

fn connecting(n: &Node) -> bool {
    matches!(n, Node::Column { children } if children.iter().any(|c| matches!(c, Node::Steps { .. })))
}

fn steps_row(p: &'static Palette, steps: &[Step]) -> Div {
    div().flex().flex_wrap().gap_6().children(steps.iter().map(|s| {
        let (mark, color) = match s.state {
            StepState::Done => ("\u{2713}", p.green),
            StepState::Failed => ("\u{00D7}", p.danger),
            StepState::Waiting => ("\u{2022}", p.muted),
        };
        div()
            .w(px(220.))
            .flex()
            .gap_2()
            .child(div().size(px(22.)).flex_none().rounded_full().border_1().border_color(rgb(color)).text_color(rgb(color)).text_xs().flex().items_center().justify_center().child(mark))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(s.label.clone()))
                    .when(!s.detail.is_empty(), |d| d.child(div().text_xs().text_color(rgb(if s.state == StepState::Failed { p.danger } else { p.muted })).child(s.detail.clone()))),
            )
    }))
}

/// Ties an element's listener to Workspace callbacks the form widgets take.
trait IntoCallback {
    fn into_unit(self) -> impl Fn(&mut gpui::Window, &mut gpui::App) + 'static;
}

impl<F: Fn(&(), &mut gpui::Window, &mut gpui::App) + 'static> IntoCallback for F {
    fn into_unit(self) -> impl Fn(&mut gpui::Window, &mut gpui::App) + 'static {
        move |w, cx| self(&(), w, cx)
    }
}

trait IntoArg {
    fn into_arg(self) -> impl Fn(usize, &mut gpui::Window, &mut gpui::App) + 'static;
}

impl<F: Fn(&usize, &mut gpui::Window, &mut gpui::App) + 'static> IntoArg for F {
    fn into_arg(self) -> impl Fn(usize, &mut gpui::Window, &mut gpui::App) + 'static {
        move |ix, w, cx| self(&ix, w, cx)
    }
}

/// The ui crate's limits shown here are Portix's, not the extension's.
/// A file a `file` node with `read` picked, as text: at most 4 MB, UTF-8.
fn read_text(path: &std::path::Path) -> Result<String, String> {
    const MAX: u64 = 4 << 20;
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > MAX {
        return Err(format!("The file is larger than {} MB.", MAX >> 20));
    }
    String::from_utf8(std::fs::read(path).map_err(|e| e.to_string())?).map_err(|_| "The file is not text.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use portix_ui as ui;

    #[test]
    fn tab_finder_matches_any_case_and_empty_matches_all() {
        assert!(tab_matches("Query 1", "QUE"));
        assert!(tab_matches("Query 1", "y 1"));
        assert!(tab_matches("Query 1", ""));
        assert!(!tab_matches("Query 1", "orders"));
    }

    #[test]
    fn forms_and_pairs_inside_panes_are_found() {
        let tree = Node::Panes {
            left: vec![Node::Form { id: "f".into(), fields: vec![], submit: String::new(), inline: false, change: Some("f".into()) }],
            right: vec![Node::Pairs { id: "p".into(), rows: vec![], key_label: String::new(), value_label: String::new() }],
            below: false,
            movable: None,
        };
        let mut ids = Vec::new();
        each(&tree, &mut |n| match n {
            Node::Form { id, .. } | Node::Pairs { id, .. } => ids.push(id.clone()),
            _ => {}
        });
        assert_eq!(ids, ["f", "p"]);
    }

    #[test]
    fn another_action_can_be_sent_while_a_request_is_running() {
        let mut page = Page::default();
        page.started(Some(("send".into(), "{}".into())), false);
        page.started(Some(("code-panel".into(), String::new())), false);
        page.loud_since = Instant::now().checked_sub(BUSY_AFTER);
        assert!(page.sending.is_some(), "the in-flight selection remains visible");
        page.ended(false);
        page.ended(false);
        assert!(page.sending.is_none(), "nothing is shown as sent once both calls end");
    }

    #[test]
    fn a_quick_answer_shows_no_loading() {
        let mut page = Page { loud: 1, loud_since: Some(Instant::now()), ..Page::default() };
        assert!(!page.busy(), "a call just sent is not shown as loading");
        page.loud_since = Instant::now().checked_sub(BUSY_AFTER);
        assert!(page.busy(), "one still running after a moment is");
        assert!(page.busy_since().is_some());
        let times = [850, 420_500, 999_999, 7_000_000, 1_234_000_000, 12_345_000_000, 65_000_000_000].map(|n| took(Duration::from_nanos(n)));
        assert_eq!(times, ["850 ns", "420 \u{b5}s", "999 \u{b5}s", "7 ms", "1.23 s", "12.3 s", "1 m 05 s"]);
        page.loud = 0;
        assert!(!page.busy());
    }

    #[test]
    fn stopping_an_extension_forgets_what_its_boxes_were_given() {
        let key = |ext: &str| (ext.to_owned(), "main".to_owned());
        let mut pages = Pages::default();
        for ext in ["api", "other"] {
            pages.given.insert((key(ext), "tab".into(), "0:k".into()), "page".into());
            pages.live.insert((key(ext), "params".into()), Live::Text { event: "url".into() });
        }
        pages.stop("api");
        assert!(pages.given.keys().all(|k| k.0.0 == "other") && pages.given.len() == 1);
        assert!(pages.live.keys().all(|k| k.0.0 == "other") && pages.live.len() == 1);
    }

    #[test]
    fn a_tree_menu_names_the_item_and_the_action() {
        let v: serde_json::Value = serde_json::from_str(&tree_menu_value("0/2", "Delete")).unwrap();
        assert_eq!((v["item"].as_str(), v["action"].as_str()), (Some("0/2"), Some("Delete")));
    }

    #[test]
    fn stacked_panes_keep_each_side_at_least_120() {
        assert_eq!(pane_split_min(0.05, 600., 120.), 120.);
        assert_eq!(pane_split_min(0.95, 600., 120.), 480.);
        assert_eq!(pane_split_min(0.5, 200., 120.), 100.);
    }

    #[test]
    fn an_aside_keeps_260_and_leaves_the_page_320() {
        assert_eq!(split_width(300., 1200.), 300.);
        assert_eq!(split_width(90., 1200.), 180.);
        assert_eq!(split_width(1000., 1200.), 840.);
        assert_eq!(aside_width(400., 1200.), 400.);
        assert_eq!(aside_width(100., 1200.), 260.);
        assert_eq!(aside_width(1100., 1200.), 880.);
    }

    #[test]
    fn panes_keep_each_side_at_least_280() {
        assert_eq!(pane_split(0.5, 1000.), 500.);
        assert_eq!(pane_split(0.1, 1000.), 280.);
        assert_eq!(pane_split(0.95, 1000.), 720.);
        assert_eq!(pane_split(0.9, 500.), 250.);
    }

    #[test]
    fn a_long_source_keeps_both_ends() {
        assert_eq!(source_parts("web-7c69-dkfww/app").collect::<Vec<_>>(), ["web-7c69-dkfww", "app"]);
        assert_eq!(source_parts("node-1").collect::<Vec<_>>(), ["node-1"]);
        assert_eq!(middle_cut("channel-core-system-7c695d4bd8-dkfww", 15), "channel\u{2026}8-dkfww");
        assert_eq!(middle_cut("ledger-0", 15), "ledger-0");
        assert_eq!(end_cut("GET  Ping the health endpoint", 12), "GET  Ping t\u{2026}");
        assert_eq!(end_cut("GET  Ping the", 10), "GET  Ping\u{2026}");
        assert_eq!(end_cut("GET  Ping", 12), "GET  Ping");
    }

    #[test]
    fn a_compact_view_is_drawn_smaller() {
        let (big, small) = (sizes(false), sizes(true));
        assert_eq!((big.text, big.small, big.control, big.row), (14., 12., 32., 28.));
        assert_eq!((small.text, small.small, small.control, small.row), (13., 12., 28., 28.));
    }

    #[test]
    fn each_tile_and_tab_keeps_its_own_fields() {
        let tree = |tile: &str, tab: &str| {
            let tabs = Node::Tabs { id: "logs".into(), tabs: vec![], selected: Some(tab.into()), closable: false, add: None, menu: vec![], find: false, closed: vec![], dirty: vec![] };
            Node::Hotbar { id: "h".into(), items: vec![], selected: Some(tile.into()), add: true, main: Box::new(Node::Column { children: vec![tabs] }) }
        };
        let a = scope_of(&tree("dev", "1"));
        assert_eq!(a, scope_of(&tree("dev", "1")));
        assert_ne!(a, scope_of(&tree("prod", "1")));
        assert_ne!(a, scope_of(&tree("dev", "2")));
    }

    #[test]
    fn a_log_inside_a_hotbar_is_found() {
        let log = Node::Log { text: "a\nb\n".into(), lines: vec![], columns: vec![], follow: Some("tick".into()), older: None };
        let tree = Node::Hotbar { id: "h".into(), items: vec![], selected: None, add: true, main: Box::new(Node::Split { side: vec![], main: vec![log], toggle: None, icon: None }) };
        assert_eq!(log_of(&tree).map(|(_, f)| f), Some(Some("tick")));
        assert_eq!(tick_of(&tree).as_deref(), Some("tick"), "a live log ticks");
        let page = Node::Column { children: vec![Node::text("Rolling out", TextStyle::Body), Node::Refresh { event: "rollout".into() }] };
        assert_eq!(tick_of(&page).as_deref(), Some("rollout"), "a page that is changing ticks");
        assert_eq!(tick_of(&Node::text("still", TextStyle::Body)), None);
    }

    #[test]
    fn a_column_with_steps_is_a_connection_screen() {
        let steps = Node::Steps { steps: vec![], next: None };
        assert!(connecting(&Node::Column { children: vec![Node::text("Connecting", portix_extension::ui::TextStyle::Title), steps.clone()] }));
        assert!(!connecting(&Node::Column { children: vec![Node::text("x", portix_extension::ui::TextStyle::Body)] }));
        assert!(!connecting(&steps), "steps alone sit where they are put");
    }

    #[test]
    fn log_times_read_local_with_their_day_and_lines_copy_as_columns() {
        let t = local_time("2026-12-01T10:23:48.813727169+07:00");
        let want = chrono::DateTime::parse_from_rfc3339("2026-12-01T10:23:48.813+07:00").unwrap().with_timezone(&chrono::Local).format("%a %d %b %Y %H:%M:%S%.3f").to_string();
        assert_eq!(t, want);
        assert_eq!(t.len(), "Tue 01 Dec 2026 10:23:48.813".len());
        assert_eq!(local_time("12-04 10:00"), "12-04 10:00", "other text stays as it is");
        let l = LogLine { time: "x".into(), level: "ERROR".into(), source: "web-1/web".into(), text: "db down".into(), status: Some(Status::Error), ..LogLine::default() };
        assert_eq!(copy_line(&l), "x\tERROR\tweb-1/web\tdb down");
        assert_eq!(copy_line(&LogLine { time: "x".into(), text: "t".into(), ..LogLine::default() }), "x\t\t\tt", "an empty column keeps its place");
        assert_eq!(copy_line(&LogLine { text: "only".into(), ..LogLine::default() }), "only");
        let cut = LogLine { text: "long…".into(), open: "line:3".into(), ..LogLine::default() };
        assert_eq!(picked_text(&[cut], (0, 0), (0, 0)).1, "Copied the line, cut short: Copy line under it copies all of it");
        assert_eq!(stamp_lines("Fri 04 Dec 2026 03:14:00.001").collect::<Vec<_>>(), ["03:14:00.001", "Fri 04 Dec 2026"]);
        assert_eq!(stamp_lines("12-04 later").collect::<Vec<_>>(), ["12-04 later"], "no clock: one line");
    }

    #[test]
    fn a_long_select_keeps_the_options_holding_what_is_typed() {
        let o: Vec<String> = ["All namespaces", "default", "kube-system", "cattle-system"].map(String::from).to_vec();
        assert_eq!(matching_options(&o, " SYSTEM "), [(2, "kube-system".to_owned()), (3, "cattle-system".to_owned())]);
        assert_eq!(matching_options(&o, "").len(), 4);
        assert!(matching_options(&o, "nope").is_empty());
    }

    #[test]
    fn a_log_pick_copies_text_a_line_or_lines() {
        let l = |t: &str| LogLine { time: String::new(), level: "INFO".into(), source: String::new(), text: t.into(), status: None, ..LogLine::default() };
        let lines = [l("connected to db"), l("ready")];
        assert_eq!(picked_text(&lines, (0, 12), (0, 3)), ("nected to".to_owned(), "Copied 9 characters".to_owned()), "backwards drags work");
        assert_eq!(picked_text(&lines, (0, 4), (0, 4)).0, "\tINFO\t\tconnected to db", "a click copies the line");
        assert_eq!(picked_text(&lines, (1, 0), (0, 2)), ("\tINFO\t\tconnected to db\n\tINFO\t\tready".to_owned(), "Copied 2 lines".to_owned()));
        assert_eq!(picked_text(&lines, (5, 0), (9, 0)).0, "\tINFO\t\tready", "lines gone since are left out");
    }

    #[test]
    fn colors_name_each_state() {
        let p = &ui::DARK;
        assert_eq!(status_color(p, Status::Error), p.danger);
        assert_ne!(status_color(p, Status::Ok), status_color(p, Status::Warning));
    }

    #[test]
    fn long_text_lines_show_in_rows_and_find_sees_the_same_rows() {
        let long = "é".repeat(1500);
        let text = format!("a\n{long}\nb");
        let rows = text_rows(&text);
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.len() <= CHUNK));
        assert_eq!(rows[1..3].concat(), long, "cut at a character's edge, nothing lost");
        assert_eq!(find::find_in(&log_text(&text, &[]), "b")[0].0, 3);
    }

    #[test]
    fn character_counts_read_short() {
        assert_eq!([950, 3506, 12_400, 1_234_567].map(size), ["950", "3.5k", "12k", "1.2M"]);
    }
}

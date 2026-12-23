//! Parts an extension builds its own look from: `box`, `label`, `icon`,
//! `input` and `scroll`. Each draws only what its `style` asks for, so one
//! extension's look never changes another's, nor the ready-made nodes.

use super::*;
use gpui::{KeyDownEvent, ScrollHandle, UniformListScrollHandle};
use portix_extension::ui::{Direction, Key as Keystroke, Mark, Place, Style, TextSize, Token, TreeItem};

/// A theme colour by its token.
pub(super) fn color(p: &Palette, t: Token) -> u32 {
    match t {
        Token::Bg => p.bg,
        Token::Surface => p.surface,
        Token::SurfaceCard => p.surface_card,
        Token::SurfaceDark => p.surface_dark,
        Token::Border => p.border,
        Token::Text => p.text,
        Token::Muted => p.muted,
        Token::Accent => p.accent,
        Token::Amber => p.amber,
        Token::Danger => p.danger,
        Token::Selected => p.selected,
        Token::Cyan => p.cyan,
        // ponytail: the kit's palette has no purple yet; move it there when a second use comes.
        Token::Purple if p.bg == portix_ui::DARK.bg => 0xC084FC,
        Token::Purple => 0x7E22CE,
    }
}

/// Spacing and sizes within bounds, so a page cannot break the window.
fn space(n: f32) -> gpui::Pixels {
    px(n.clamp(0., 64.))
}

fn size(n: f32) -> gpui::Pixels {
    px(n.clamp(0., 4096.))
}

/// `d` as `s` says; what `s` leaves out is not applied.
fn styled(d: Div, s: &Style, p: &'static Palette) -> Div {
    let d = d.flex().map(|d| if s.direction == Direction::Row { d.flex_row() } else { d.flex_col() });
    let d = d.when(s.gap > 0., |d| d.gap(space(s.gap))).when(s.padding_x > 0., |d| d.px(space(s.padding_x))).when(s.padding_y > 0., |d| d.py(space(s.padding_y)));
    let d = match s.align {
        Some(Place::Start) => d.items_start(),
        Some(Place::Center) => d.items_center(),
        Some(Place::End) => d.items_end(),
        _ => d,
    };
    let d = match s.justify {
        Some(Place::Start) => d.justify_start(),
        Some(Place::Center) => d.justify_center(),
        Some(Place::End) => d.justify_end(),
        Some(Place::Between) => d.justify_between(),
        None => d,
    };
    let d = d.when(s.wrap, |d| d.flex_wrap()).when(s.grow, |d| d.flex_1().min_w_0().min_h_0());
    let d = d.when_some(s.width, |d, w| d.w(size(w)).flex_none()).when_some(s.height, |d, h| d.h(size(h))).when(s.full_width, |d| d.w_full()).when(s.full_height, |d| d.h_full());
    let d = d.when_some(s.min_width, |d, w| d.min_w(size(w))).when_some(s.max_width, |d, w| d.max_w(size(w))).when_some(s.min_height, |d, h| d.min_h(size(h))).when_some(s.max_height, |d, h| d.max_h(size(h)));
    let d = d.when_some(s.background, |d, t| d.bg(rgb(color(p, t)))).when_some(s.border, |d, t| d.border_1().border_color(rgb(color(p, t)))).when(s.radius > 0., |d| d.rounded(space(s.radius)));
    let d = d.when_some(s.text_color, |d, t| d.text_color(rgb(color(p, t)))).when(s.bold, |d| d.font_weight(FontWeight::SEMIBOLD)).when(s.mono, |d| d.font_family(crate::ui::MONO));
    let d = match s.text_size {
        Some(TextSize::Xs) => d.text_xs(),
        Some(TextSize::Sm) => d.text_sm(),
        Some(TextSize::Base) => d.text_base(),
        None => d,
    };
    let d = d.when_some(s.hover, |d, h| {
        d.hover(move |st| {
            let st = match h.background {
                Some(t) => st.bg(rgb(color(p, t))),
                None => st,
            };
            match h.text_color {
                Some(t) => st.text_color(rgb(color(p, t))),
                None => st,
            }
        })
    });
    d.when(s.absolute, |d| {
        d.absolute().when_some(s.top, |d, n| d.top(size(n))).when_some(s.right, |d, n| d.right(size(n))).when_some(s.bottom, |d, n| d.bottom(size(n))).when_some(s.left, |d, n| d.left(size(n)))
    })
}

/// A label's text with its marks coloured.
fn marked(text: String, marks: &[Mark], p: &'static Palette) -> StyledText {
    StyledText::new(text).with_highlights(marks.iter().map(|m| {
        let style = HighlightStyle { background_color: Some(rgb(color(p, m.background)).into()), color: m.text_color.map(|t| rgb(color(p, t)).into()), ..Default::default() };
        (m.start..m.end, style)
    }))
}

/// What a primitive scrollbar drags: the view and the `scroll` id.
struct DraggedScroll(Key, String);

impl Render for DraggedScroll {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The scroll handles of a view's `scroll` parts, made when the view is drawn.
pub(super) type Scrolls = HashMap<(Key, String), UniformListScrollHandle>;

impl Workspace {
    /// The text fields and scroll handles the primitives in `tree` need,
    /// made once and kept across redraws, as forms' are.
    pub(super) fn primitive_parts(tree: &Node, wanted: &mut Vec<Wanted>, live: &mut Vec<(String, Live)>, scrolls: &mut Vec<String>) {
        each(tree, &mut |n| match n {
            Node::Input { id, value, change, multiline, bare, .. } => {
                wanted.push((id.clone(), String::new(), false, value.clone(), (*multiline, false, false, *bare, false, 0, false)));
                if let Some(event) = change {
                    live.push((id.clone(), Live::Text { event: event.clone() }));
                }
            }
            Node::Scroll { id, .. } => scrolls.push(id.clone()),
            Node::Tree { id, items, .. } => {
                fn editing<'a>(items: &'a [TreeItem], out: &mut Option<&'a TreeItem>) {
                    for i in items {
                        if i.editing {
                            out.get_or_insert(i);
                        }
                        editing(&i.children, out);
                    }
                }
                let mut found = None;
                editing(items, &mut found);
                if let Some(item) = found {
                    wanted.push((format!("{id}-rename"), String::new(), false, item.label.clone(), (false, false, false, false, false, 0, false)));
                }
            }
            _ => {}
        });
    }

    /// Cmd+F on a page with a box that maps the find key: the box under the
    /// pointer gets it, the cursor going into the first input in it. With the
    /// pointer elsewhere, a log or viewer on the page opens its own find bar;
    /// on a page without one, the first such box gets it.
    pub(super) fn primitive_find(&mut self, key: &Key, window: &mut gpui::Window, cx: &mut Context<Self>) -> bool {
        let Some(Some(Ok(tree))) = self.extensions.pages.pages.get(key).map(|p| p.tree.as_ref()) else { return false };
        let (mut first, mut log) = (None, false);
        each(tree, &mut |n| match n {
            Node::Box { keys, .. } => first = first.take().or_else(|| find_key(keys).map(|k| k.event.clone())),
            Node::Log { .. } | Node::Viewer { .. } => log = true,
            _ => {}
        });
        let at = window.mouse_position();
        let over = self.extensions.pages.find_boxes.borrow().iter().find(|b| b.0 == *key && b.1.contains(&at)).map(|b| (b.2.clone(), b.3.clone()));
        let (event, input) = match (over, first) {
            (Some((event, input)), _) => (event, input),
            (None, Some(event)) if !log => (event, None),
            _ => return false,
        };
        if let Some(i) = input.and_then(|id| self.extensions.pages.inputs.get(&(key.clone(), self.extensions.pages.scoped(key, &id), String::new())).cloned()) {
            i.update(cx, |i, _| i.select_everything());
            window.focus(&i.read(cx).focus_handle(cx));
        }
        self.extension_call(key.clone(), Some((event, String::new())), cx);
        true
    }

    pub(super) fn primitive(&self, key: &Key, node: &Node, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Box { style, children, click, value, copy, tip, keys, pick } => {
                let d = styled(div().relative(), style, p).children(children.iter().map(|c| self.ext_node(key, c, p, cx)));
                if click.is_none() && copy.is_none() && tip.is_none() && keys.is_empty() {
                    return if style.float { gpui::deferred(d.occlude()).with_priority(1).into_any_element() } else { d.into_any_element() };
                }
                // Known by its place among the tree's boxes, which a redraw of the same shape keeps.
                let at = node as *const Node as usize;
                let place = self.extensions.pages.pages.get(key).and_then(|pg| pg.boxes.get(&at)).map_or_else(|| format!("{at:x}"), |n| n.to_string());
                let d = d.id(gpui::SharedString::from(format!("x-{}-box-{place}", key.1)));
                let pressable = click.is_some() || copy.is_some();
                let (k, click, value, copy, pick) = (key.clone(), click.clone(), value.clone(), copy.clone(), *pick);
                // A box with the find key keeps where it is drawn, so Cmd+F goes where the pointer is.
                let find = find_key(keys).map(|k| {
                    let mut input = None;
                    children.iter().for_each(|c| each(c, &mut |n| if let Node::Input { id, .. } = n { input.get_or_insert_with(|| id.clone()); }));
                    (key.clone(), k.event.clone(), input)
                });
                let keys: Vec<Keystroke> = keys.clone();
                let kk = key.clone();
                let said = copy.as_ref().filter(|_| click.is_none()).is_some_and(|t| {
                    matches!(&self.extensions.pages.copied_box, Some((ck, ct, at)) if ck == key && ct == t && at.elapsed() < COPIED_FOR)
                });
                // Over the whole box, so it never spills out; an icon box or a narrow one shows only the check.
                let narrow = style.width.or(style.max_width).is_some_and(|w| w < 80.) || children.iter().all(|c| matches!(c, Node::Icon { .. }));
                let d = d
                    .when(said, |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap_1()
                                .overflow_hidden()
                                .rounded(space(style.radius))
                                .bg(rgb(p.surface_dark))
                                .text_xs()
                                .text_color(rgb(p.accent))
                                .child(gpui::img(crate::ui::icons::glyph(Glyph::Check, p.accent)).size(px(12.)).flex_none())
                                .when(!narrow, |d| d.child("Copied")),
                        )
                    })
                    .when(pressable, |d| d.tab_index(0).cursor_pointer())
                    // An outlined button shows its focus as a button does; a box without a border keeps its look.
                    .when(pressable && style.border.is_some(), |d| d.focus(|f| f.border_color(rgb(p.text))))
                    .when_some(tip.clone(), |d, t| d.tooltip(portix_ui::tooltip(t.into())))
                    .when(pressable, |d| {
                        d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(text) = &copy {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                                this.extensions.pages.copied_box = Some((k.clone(), text.clone(), Instant::now()));
                                cx.notify();
                                // Redraw once it has expired, so the badge goes.
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor().timer(COPIED_FOR).await;
                                    let _ = this.update(cx, |_, cx| cx.notify());
                                })
                                .detach();
                            }
                            match (&click, pick) {
                                (Some(event), Some(pick)) => Self::pick_file(k.clone(), event.clone(), pick, None, cx),
                                (Some(event), None) => this.extension_call(k.clone(), Some((event.clone(), value.clone())), cx),
                                _ => {}
                            }
                        }))
                    })
                    .when_some(find, |d, (fk, event, input)| {
                        let boxes = self.extensions.pages.find_boxes.clone();
                        let store = gpui::canvas(
                            move |bounds, _, _| {
                                let mut b = boxes.borrow_mut();
                                b.retain(|x| !(x.0 == fk && x.2 == event));
                                b.push((fk.clone(), bounds, event.clone(), input.clone()));
                            },
                            |_, _, _, _| {},
                        );
                        d.child(store.absolute().top_0().left_0().size_full())
                    })
                    .when(!keys.is_empty(), |d| {
                        d.on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                            let typed = e.keystroke.unparse();
                            if let Some(k) = keys.iter().find(|k| k.keys == typed) {
                                cx.stop_propagation();
                                // A box that picks a file picks it on its keys too, as on its click.
                                if let Some(pick) = pick {
                                    return Self::pick_file(kk.clone(), k.event.clone(), pick, None, cx);
                                }
                                this.live_flush(&kk, cx);
                                this.extension_call(kk.clone(), Some((k.event.clone(), String::new())), cx);
                            }
                        }))
                    });
                // Floating over the page, as a dialog does: nothing under it takes the click. Not
                // deferred, so a select inside it can still open its own list over it.
                d.when(style.float, |d| d.occlude()).into_any_element()
            }
            Node::Label { text, style, marks } => {
                let d = styled(div(), style, p);
                if marks.is_empty() { d.child(text.clone()) } else { d.child(marked(text.clone(), marks, p)) }.into_any_element()
            }
            Node::Icon { name, color: tint, size: px_size } => {
                // "file:python" is a file icon of Portix's own, in its own colours, as a language's logo.
                let image = match name.strip_prefix("file:") {
                    Some(file) => crate::ui::icons::bundled(file),
                    None => Glyph::named(name).map(|g| crate::ui::icons::glyph(g, tint.map_or(p.text, |t| color(p, t)))),
                };
                match image {
                    Some(image) => gpui::img(image).size(px(px_size.unwrap_or(16.).clamp(8., 64.))).flex_none().into_any_element(),
                    None => div().into_any_element(),
                }
            }
            Node::Input { id, placeholder, style, submit, multiline, .. } => {
                let pages = &self.extensions.pages;
                let Some(input) = pages.inputs.get(&(key.clone(), pages.scoped(key, id), String::new())).cloned() else { return div().into_any_element() };
                let empty = input.read(cx).is_empty();
                let (k, submit, sent) = (key.clone(), submit.clone(), input.clone());
                styled(div().relative(), style, p)
                    // Its own context: Enter sends `submit`, and Escape reaches the box around it.
                    .when(!multiline, |d| d.key_context("ExtInput"))
                    .on_action(cx.listener(move |this, _: &PathGo, _, cx| {
                        if let Some(event) = &submit {
                            let text = sent.read(cx).text();
                            this.extension_call(k.clone(), Some((event.clone(), text)), cx);
                        }
                    }))
                    .child(input)
                    .when(empty && !placeholder.is_empty(), |d| d.child(div().absolute().top(px(7.)).left(px(11.)).text_sm().text_color(rgb(p.muted))
                        // One line in a narrow field: cut with an ellipsis, never wrapped over what is below.
                        .when(!multiline, |d| d.right(px(11.)).truncate())
                        .child(placeholder.clone())))
                    .into_any_element()
            }
            Node::Scroll { id, style, children, lazy } => self.scroll(key, id, style, children, *lazy, p, cx),
            other => self.ext_node(key, other, p, cx),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn scroll(&self, key: &Key, id: &str, style: &Style, children: &[Node], lazy: bool, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(handle) = self.extensions.pages.prim_scrolls.get(&(key.clone(), id.to_owned())).cloned() else { return div().into_any_element() };
        let base = handle.0.borrow().base_handle.clone();
        // The box and its size outside; the children's flow inside, where it scrolls.
        let outer = Style { direction: Direction::Column, gap: 0., padding_x: 0., padding_y: 0., align: None, justify: None, wrap: false, ..style.clone() };
        let inner = Style { direction: style.direction, gap: style.gap, padding_x: style.padding_x, padding_y: style.padding_y, align: style.align, justify: style.justify, wrap: style.wrap, ..Style::default() };
        let sid = gpui::SharedString::from(format!("x-{}-scroll-{id}", key.1));
        let body = if lazy {
            match children {
                // One label: its lines are drawn as they come into view.
                [Node::Label { text, style: ls, marks }] => {
                    let mut starts = vec![0];
                    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
                    let (text, marks, ls) = (Rc::new(text.clone()), Rc::new(marks.clone()), ls.clone());
                    let count = starts.len();
                    let starts = Rc::new(starts);
                    uniform_list(sid, count, move |range, _, _| {
                        range
                            .map(|ix| {
                                let (a, b) = (starts[ix], starts.get(ix + 1).map_or(text.len(), |e| e - 1));
                                let line = text[a..b].to_owned();
                                let here: Vec<Mark> = marks.iter().filter(|m| m.end > a && m.start < b.max(a + 1)).map(|m| Mark { start: m.start.max(a) - a, end: m.end.min(b) - a, ..*m }).filter(|m| m.start < m.end).collect();
                                let row = styled(div(), &ls, p).whitespace_nowrap().overflow_hidden();
                                // An empty line still takes a line's height.
                                if line.is_empty() { row.child(" ") } else if here.is_empty() { row.child(line) } else { row.child(marked(line, &here, p)) }
                            })
                            .collect()
                    })
                    .track_scroll(handle)
                    .flex_1()
                    .min_h_0()
                    .into_any_element()
                }
                _ => {
                    let (k, kids) = (key.clone(), Rc::new(children.to_vec()));
                    uniform_list(sid, children.len(), cx.processor(move |this, range: std::ops::Range<usize>, _, cx| range.map(|ix| this.ext_node(&k, &kids[ix], p, cx)).collect()))
                        .track_scroll(handle)
                        .flex_1()
                        .min_h_0()
                        .into_any_element()
                }
            }
        } else {
            styled(div(), &inner, p).id(sid).flex_1().min_h_0().overflow_y_scroll().track_scroll(&base).children(children.iter().map(|c| self.ext_node(key, c, p, cx))).into_any_element()
        };
        styled(div().relative(), &outer, p).min_h_0().child(body).children(self.scroll_bar(key, id, base, p)).into_any_element()
    }

    /// A bar on the right to drag through what scrolls; the wheel moves it too.
    fn scroll_bar(&self, key: &Key, id: &str, h: ScrollHandle, p: &'static Palette) -> Option<AnyElement> {
        let (max, view) = (h.max_offset().height, h.bounds().size.height);
        if max <= px(0.) || view <= px(0.) {
            return None;
        }
        let thumb_of = |max: gpui::Pixels, view: gpui::Pixels| (view * (view / (view + max))).max(px(24.)).min(view);
        let thumb = thumb_of(max, view);
        let top = (-h.offset().y / max).clamp(0., 1.) * (view - thumb);
        let (mine, group) = (id.to_owned(), gpui::SharedString::from(format!("x-{}-bar-{id}", key.1)));
        let refined = self.refined(key);
        Some(
            div()
                .id(gpui::SharedString::from(format!("x-{}-scrollbar-{id}", key.1)))
                .occlude()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(12.))
                .group(group.clone())
                .on_drag(DraggedScroll(key.clone(), id.to_owned()), |v, _, _, cx| cx.new(|_| DraggedScroll(v.0.clone(), v.1.clone())))
                .on_drag_move::<DraggedScroll>(move |e, window, cx| {
                    if e.drag(cx).1 != mine {
                        return;
                    }
                    let (b, max) = (e.bounds, h.max_offset().height);
                    let thumb = thumb_of(max, b.size.height);
                    let r = ((e.event.position.y - b.top() - thumb / 2.) / (b.size.height - thumb).max(px(1.))).clamp(0., 1.);
                    h.set_offset(gpui::point(px(0.), -(max * r)));
                    window.refresh();
                })
                // A page with a drawn split line gets a thumb set off from that line.
                .child(div().absolute().right(px(3.)).top(top).h(thumb).w(px(6.)).rounded(px(3.)).map(|d| if refined { d.bg(portix_ui::alpha(p.muted, 0.45)) } else { d.bg(rgb(p.border)) }).group_hover(group, |s| s.bg(rgb(p.muted))))
                .into_any_element(),
        )
    }
}

/// A box with the find key: its page, where it was drawn, its find event and its first input's id.
pub(super) type FindBox = (Key, gpui::Bounds<gpui::Pixels>, String, Option<String>);

/// The find keystroke (Cmd+F) among a box's keys.
fn find_key(keys: &[Keystroke]) -> Option<&Keystroke> {
    keys.iter().find(|k| matches!(k.keys.as_str(), "cmd-f" | "ctrl-f" | "secondary-f"))
}

//! A time range as Kibana picks one: a button with the range in use, a panel
//! of quick ranges, and a dialog for an absolute range, its start and end
//! each picked on a calendar with a time, in the computer's local time.

use super::*;
use chrono::{DateTime, Datelike, Duration as Days, Local, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Timelike};
use gpui::{MouseButton, MouseDownEvent, Window, deferred};

/// The absolute range being picked, for the time range `id` of a view.
pub struct RangeDialog {
    key: Key,
    id: String,
    start: NaiveDateTime,
    end: NaiveDateTime,
    editing_end: bool,
    /// The month the calendar shows, as its 1st.
    month: NaiveDate,
    /// The time of the card being edited, typed as `HH:MM`.
    time: Entity<TextInput>,
}

/// An RFC 3339 time in local time, to the minute.
fn local(rfc: &str) -> Option<NaiveDateTime> {
    DateTime::parse_from_rfc3339(rfc).ok().map(|t| t.with_timezone(&Local).naive_local()).and_then(|t| t.with_second(0)).and_then(|t| t.with_nanosecond(0))
}

/// A local time as RFC 3339 with this computer's offset.
fn rfc(t: NaiveDateTime) -> String {
    t.and_local_timezone(Local).earliest().map_or_else(String::new, |d| d.to_rfc3339_opts(SecondsFormat::Secs, false))
}

fn now() -> NaiveDateTime {
    let n = Local::now().naive_local();
    n.with_second(0).and_then(|t| t.with_nanosecond(0)).unwrap_or(n)
}

/// `HH:MM`, 24 hours.
fn parse_hhmm(text: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(text.trim(), "%H:%M").ok()
}

/// The 1st of the month `by` months from `month`'s.
fn shift_month(month: NaiveDate, by: i32) -> NaiveDate {
    let n = month.year() * 12 + month.month0() as i32 + by;
    NaiveDate::from_ymd_opt(n.div_euclid(12), n.rem_euclid(12) as u32 + 1, 1).unwrap_or(month)
}

/// Six weeks from the Sunday on or before the 1st: the days a month page shows.
fn month_days(month: NaiveDate) -> Vec<NaiveDate> {
    let first = month.with_day(1).unwrap_or(month);
    let start = first - Days::days(first.weekday().num_days_from_sunday() as i64);
    (0..42).map(|i| start + Days::days(i)).collect()
}

/// How long a range is: `1d 2h 30m`, `45m`; `0m` when not after the start.
fn duration(start: NaiveDateTime, end: NaiveDateTime) -> String {
    let m = (end - start).num_minutes().max(0);
    let parts: Vec<String> = [(m / 1440, "d"), (m / 60 % 24, "h"), (m % 60, "m")].iter().filter(|(n, _)| *n > 0).map(|(n, u)| format!("{n}{u}")).collect();
    if parts.is_empty() { "0m".into() } else { parts.join(" ") }
}

/// The range as the button says it: `05 Dec 15:04 → 05 Dec 16:04`.
fn absolute_label(from: &str, to: &str) -> Option<String> {
    let f = |t: NaiveDateTime| t.format("%d %b %H:%M").to_string();
    Some(format!("{} \u{2192} {}", f(local(from)?), f(local(to)?)))
}

/// The computer's offset from UTC: `UTC+07:00`.
fn zone() -> String {
    format!("Your time, UTC{}", Local::now().format("%:z"))
}

impl Workspace {
    /// The button; under it, the panel while open.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn time_range(&self, key: &Key, id: &str, ranges: &[String], selected: Option<&str>, from: &str, to: &str, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let open = self.extensions.pages.range_panel.as_ref() == Some(&(key.clone(), id.to_owned()));
        let absolute = selected.is_none().then(|| absolute_label(from, to)).flatten();
        let label = selected.map(str::to_owned).or_else(|| absolute.clone()).unwrap_or_else(|| "Pick a time range".into());
        let eid = format!("x-{}-{id}", key.1);
        let (k, i) = (key.clone(), id.to_owned());
        let toggle = cx.listener(move |this: &mut Workspace, _: &ClickEvent, _, cx| {
            let pages = &mut this.extensions.pages;
            let target = (k.clone(), i.clone());
            pages.range_panel = (pages.range_panel.as_ref() != Some(&target)).then_some(target);
            cx.notify();
        });
        let button = div()
            .id(gpui::SharedString::from(format!("{eid}-button")))
            .h(px(32.))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(if open { p.accent } else { p.border }))
            .bg(rgb(p.surface_dark))
            .cursor_pointer()
            .text_sm()
            .text_color(rgb(p.text))
            .child(gpui::img(crate::ui::icons::glyph(Glyph::Calendar, p.accent)).size(px(16.)))
            // As wide as the longest quick range in the font on screen, whatever
            // the system's font, so picking one does not move the row: each is
            // laid out unseen, at no height.
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(label)
                    .children(ranges.iter().map(|r| div().h_0().overflow_hidden().invisible().child(r.clone()))),
            )
            .child(crate::ui::icons::caret(open, p.muted))
            .on_click(toggle);
        div()
            .flex_none()
            .relative()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child("Time range"))
            .child(button)
            .when(open, |d| {
                let (k, i) = (key.clone(), id.to_owned());
                let cover = div()
                    .id(gpui::SharedString::from(format!("{eid}-cover")))
                    .absolute()
                    .top(px(-10_000.))
                    .left(px(-10_000.))
                    .size(px(30_000.))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        if this.extensions.pages.range_panel.as_ref() == Some(&(k.clone(), i.clone())) {
                            this.extensions.pages.range_panel = None;
                        }
                        cx.notify();
                    }));
                let panel = self.range_panel(key, id, &eid, ranges, selected, from, to, absolute, p, cx);
                // Under the button, moved left when the window's edge is near.
                let panel = gpui::anchored().snap_to_window_with_margin(px(8.)).child(panel.mt_1().occlude().shadow_lg());
                d.child(deferred(cover).with_priority(1)).child(div().absolute().top_full().left_0().child(deferred(panel).with_priority(2)))
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn range_panel(&self, key: &Key, id: &str, eid: &str, ranges: &[String], selected: Option<&str>, from: &str, to: &str, absolute: Option<String>, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let heading = |text: &'static str| div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(text);
        let chips = ranges.iter().enumerate().map(|(ix, r)| {
            let on = selected == Some(r.as_str());
            let (k, i, value) = (key.clone(), id.to_owned(), r.clone());
            div()
                .id(gpui::SharedString::from(format!("{eid}-quick-{ix}")))
                .px_3()
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(if on { p.accent } else { p.border }))
                .when(on, |d| d.bg(gpui::rgba((p.accent << 8) | 0x1f)).text_color(rgb(p.accent)))
                .when(!on, |d| d.hover(|h| h.bg(rgb(p.selected_soft))))
                .cursor_pointer()
                .text_sm()
                .child(r.strip_prefix("Last ").unwrap_or(r).to_owned())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.extensions.pages.range_panel = None;
                    this.extension_call(k.clone(), Some((i.clone(), value.clone())), cx);
                }))
        });
        let on = absolute.is_some();
        let (k, i, f, t) = (key.clone(), id.to_owned(), from.to_owned(), to.to_owned());
        let absolute_row = div()
            .id(gpui::SharedString::from(format!("{eid}-absolute")))
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py(px(11.))
            .cursor_pointer()
            .when(on, |d| d.bg(gpui::rgba((p.accent << 8) | 0x14)))
            .hover(|h| h.bg(rgb(p.selected_soft)))
            .child(gpui::img(crate::ui::icons::glyph(Glyph::Calendar, if on { p.accent } else { p.muted })).size(px(18.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_sm().text_color(rgb(if on { p.accent } else { p.text })).child("Absolute range"))
                    .child(div().text_xs().text_color(rgb(p.muted)).truncate().child(absolute.unwrap_or_else(|| "Pick a start and end date & time".into()))),
            )
            .child(div().text_color(rgb(p.muted)).child("\u{203a}"))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_range_dialog(&k, &i, &f, &t, window, cx)));
        div()
            .w(px(340.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_color(rgb(p.text))
            .overflow_hidden()
            .child(div().p_4().flex().flex_col().gap_2().child(heading("Commonly used")).child(div().flex().flex_wrap().gap(px(6.)).children(chips)))
            .child(div().h(px(1.)).bg(rgb(p.border)))
            .child(absolute_row)
    }

    fn open_range_dialog(&mut self, key: &Key, id: &str, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) {
        let end = local(to).unwrap_or_else(now);
        let start = local(from).filter(|s| *s < end).unwrap_or(end - Days::hours(1));
        let time = cx.new(|cx| {
            let mut i = TextInput::new(false, cx);
            i.set_text(&start.format("%H:%M").to_string());
            i
        });
        // A typed time moves the card being edited, once it reads as HH:MM.
        cx.observe(&time, |this, input, cx| {
            let Some(t) = parse_hhmm(&input.read(cx).text()) else { return cx.notify() };
            if let Some(d) = this.extensions.pages.range_dialog.as_mut() {
                let at = if d.editing_end { &mut d.end } else { &mut d.start };
                *at = at.date().and_time(t);
            }
            cx.notify();
        })
        .detach();
        window.focus(&time.focus_handle(cx));
        let pages = &mut self.extensions.pages;
        pages.range_panel = None;
        pages.range_dialog = Some(RangeDialog { key: key.clone(), id: id.to_owned(), start, end, editing_end: false, month: start.date().with_day(1).unwrap_or(start.date()), time });
        cx.notify();
    }

    /// Changes the card being edited, and writes its time into the box.
    fn set_range(&mut self, change: impl FnOnce(&mut RangeDialog), cx: &mut Context<Self>) {
        let Some(d) = self.extensions.pages.range_dialog.as_mut() else { return };
        change(d);
        let at = if d.editing_end { d.end } else { d.start };
        let text = at.format("%H:%M").to_string();
        d.time.update(cx, |i, cx| {
            if i.text() != text {
                i.set_text(&text);
                cx.notify();
            }
        });
        cx.notify();
    }

    /// The dialog over the page while an absolute range is picked.
    pub(super) fn range_dialog_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.extensions.pages.range_dialog.as_ref()?;
        let active = if d.editing_end { d.end } else { d.start };
        let today = Local::now().date_naive();
        let valid = d.start < d.end;
        let time_ok = parse_hhmm(&d.time.read(cx).text()).is_some();
        let small = |sid: &'static str, label: &'static str| {
            div()
                .id(sid)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(rgb(p.text))
                .hover(|h| h.bg(rgb(p.selected_soft)))
                .child(label)
        };
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.extensions.pages.range_dialog = None;
            cx.notify();
        });
        let head = div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().size(px(34.)).flex_none().flex().items_center().justify_center().rounded(px(8.)).bg(gpui::rgba((p.accent << 8) | 0x1f)).child(gpui::img(crate::ui::icons::glyph(Glyph::Calendar, p.accent)).size(px(18.))))
            .child(div().flex_1().flex().flex_col().child(div().font_weight(FontWeight::SEMIBOLD).child("Absolute time range")).child(div().text_xs().text_color(rgb(p.muted)).child(zone())))
            .child(small("range-close", "\u{2715}").text_color(rgb(p.muted)).on_click(close));
        let card = |sid: &'static str, label: &'static str, at: NaiveDateTime, on: bool, end: bool| {
            div()
                .id(sid)
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .px_3()
                .py_2()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(if on { p.accent } else { p.border }))
                .bg(if on { gpui::rgba((p.accent << 8) | 0x14) } else { rgb(p.surface_dark) })
                .cursor_pointer()
                .child(div().text_xs().text_color(rgb(if on { p.accent } else { p.muted })).child(label))
                .child(div().text_sm().child(at.format("%a %d %b %Y").to_string()))
                .child(div().text_lg().font_family(crate::ui::MONO).font_weight(FontWeight::SEMIBOLD).child(at.format("%H:%M").to_string()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_range(
                        |d| {
                            d.editing_end = end;
                            let at = if end { d.end } else { d.start };
                            d.month = at.date().with_day(1).unwrap_or(at.date());
                        },
                        cx,
                    )
                }))
        };
        let cards = div()
            .flex()
            .items_center()
            .gap_2()
            .child(card("range-start", "Start", d.start, !d.editing_end, false))
            .child(div().text_color(rgb(p.muted)).child("\u{2192}"))
            .child(card("range-end", "End", d.end, d.editing_end, true));
        // The calendar: a month of days; picking one keeps the card's time.
        let month_head = div()
            .flex()
            .items_center()
            .justify_between()
            .child(small("range-prev", "\u{2039}").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_range(|d| d.month = shift_month(d.month, -1), cx))))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(d.month.format("%B %Y").to_string()))
            .child(small("range-next", "\u{203a}").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_range(|d| d.month = shift_month(d.month, 1), cx))));
        let week = div().flex().children(["S", "M", "T", "W", "T", "F", "S"].map(|w| div().w(px(38.)).text_center().text_xs().text_color(rgb(p.muted)).child(w)));
        let days = month_days(d.month);
        let grid = div().flex().flex_col().children(days.chunks(7).map(|row| {
            div().flex().children(row.iter().map(|day| {
                let (day, on, here) = (*day, *day == active.date(), day.month() == d.month.month());
                div()
                    .id(gpui::SharedString::from(format!("range-day-{day}")))
                    .w(px(38.))
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(if on { p.bg } else if here { p.text } else { p.muted }))
                    .when(on, |c| c.bg(rgb(p.accent)).font_weight(FontWeight::SEMIBOLD))
                    .when(!on, |c| c.hover(|h| h.bg(rgb(p.selected_soft))))
                    .when(day == today && !on, |c| c.border_1().border_color(rgb(p.accent)))
                    .child(day.day().to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_range(
                            |d| {
                                let at = if d.editing_end { &mut d.end } else { &mut d.start };
                                *at = day.and_time(at.time());
                                d.month = day.with_day(1).unwrap_or(day);
                            },
                            cx,
                        )
                    }))
            }))
        }));
        let calendar = div().flex_1().p_3().flex().flex_col().gap_2().child(month_head).child(week).child(grid);
        // The time: typed, now, or a half hour from the list.
        let slots = (0..48).map(|i| {
            let t = NaiveTime::from_hms_opt(i / 2, i % 2 * 30, 0).unwrap_or_default();
            let on = active.time() == t;
            div()
                .id(("range-slot", i as usize))
                .px_3()
                .py(px(4.))
                .mx_1()
                .rounded(px(4.))
                .cursor_pointer()
                .font_family(crate::ui::MONO)
                .text_sm()
                .text_color(rgb(if on { p.bg } else { p.text }))
                .when(on, |s| s.bg(rgb(p.accent)))
                .when(!on, |s| s.hover(|h| h.bg(rgb(p.selected_soft))))
                .child(t.format("%H:%M").to_string())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_range(
                        |d| {
                            let at = if d.editing_end { &mut d.end } else { &mut d.start };
                            *at = at.date().and_time(t);
                        },
                        cx,
                    )
                }))
        });
        let times = div()
            .w(px(120.))
            .flex_none()
            .border_l_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .child(
                div()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(div().flex().flex_col().when(!time_ok, |c| c.rounded(px(6.)).border_1().border_color(rgb(p.danger))).child(d.time.clone()))
                    .child(button(p, "range-now", "Now", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let n = now();
                        this.set_range(
                            |d| {
                                if d.editing_end { d.end = n } else { d.start = n }
                                d.month = n.date().with_day(1).unwrap_or(n.date());
                            },
                            cx,
                        )
                    }))),
            )
            .child(div().id("range-slots").flex_1().min_h_0().overflow_y_scroll().py_1().flex().flex_col().children(slots));
        let body = div().h(px(330.)).flex().rounded(px(10.)).border_1().border_color(rgb(p.border)).bg(rgb(p.surface_dark)).overflow_hidden().child(calendar).child(times);
        let apply = {
            let (key, id, start, end) = (d.key.clone(), d.id.clone(), d.start, d.end);
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                if start >= end {
                    return;
                }
                this.extensions.pages.range_dialog = None;
                let value = serde_json::json!({ "from": rfc(start), "to": rfc(end) }).to_string();
                this.extension_call(key.clone(), Some((id.clone(), value)), cx);
            })
        };
        let foot = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(rgb(if valid { p.muted } else { p.danger }))
                    .child(if valid { format!("Duration  {}", duration(d.start, d.end)) } else { "Start must be before end.".into() }),
            )
            .child(button(p, "range-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.extensions.pages.range_dialog = None;
                cx.notify();
            })))
            .child(button(p, "range-apply", "Apply", true).when(!(valid && time_ok), |b| b.opacity(0.5)).on_click(apply));
        let card_box = div()
            .id("range-dialog")
            .occlude()
            .w(px(580.))
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_color(rgb(p.text))
            .shadow_lg()
            .child(head)
            .child(cards)
            .child(body)
            .child(foot);
        let overlay = div()
            .id("range-overlay")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(portix_ui::alpha(0x000000, 0.5))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.extensions.pages.range_dialog = None;
                cx.notify();
            }))
            .child(card_box.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()));
        Some(deferred(overlay).with_priority(3).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn a_month_page_starts_on_sunday_and_shows_six_weeks() {
        let days = month_days(d(2026, 12, 1));
        assert_eq!(days.len(), 42);
        assert_eq!(days[0], d(2026, 11, 29), "1 December 2026 is a Tuesday");
        assert_eq!(days[2], d(2026, 12, 1));
        assert_eq!(shift_month(d(2026, 12, 1), 1), d(2027, 1, 1));
        assert_eq!(shift_month(d(2026, 1, 1), -1), d(2025, 12, 1));
    }

    #[test]
    fn a_range_says_how_long_and_goes_with_its_offset() {
        let at = |h, m| d(2026, 12, 5).and_hms_opt(h, m, 0).unwrap();
        assert_eq!(duration(at(15, 4), at(16, 4)), "1h");
        assert_eq!(duration(at(0, 0), at(0, 0) + Days::minutes(1590)), "1d 2h 30m");
        assert_eq!(duration(at(16, 0), at(15, 0)), "0m");
        let sent = rfc(at(15, 4));
        assert_eq!(local(&sent), Some(at(15, 4)), "{sent} reads back as the same local time");
        assert_eq!(parse_hhmm(" 09:30 "), NaiveTime::from_hms_opt(9, 30, 0));
        assert_eq!(parse_hhmm("24:00"), None);
    }
}

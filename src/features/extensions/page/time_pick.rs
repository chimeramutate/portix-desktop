//! A form's time field picks its date from a month and its time with steps,
//! under the field; typing in the field still works.

use super::*;
use chrono::{Datelike, Duration as Days, Local, NaiveDate, NaiveDateTime, Timelike};
use gpui::{MouseButton, MouseDownEvent, deferred};

/// The field whose picker is open, the month it shows, and the time picked.
pub struct TimePick {
    key: Key,
    form: String,
    name: String,
    month: NaiveDate,
    at: NaiveDateTime,
}

/// What a time field holds, as typed: `2026-12-05 15:04`, seconds and a `T` optional.
pub fn parse_local(typed: &str) -> Option<NaiveDateTime> {
    let t = typed.trim().replacen('T', " ", 1);
    ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"].iter().find_map(|f| NaiveDateTime::parse_from_str(&t, f).ok())
}

/// The first of the month `by` months from `month`'s.
fn shift_month(month: NaiveDate, by: i32) -> NaiveDate {
    let n = month.year() * 12 + month.month0() as i32 + by;
    NaiveDate::from_ymd_opt(n.div_euclid(12), n.rem_euclid(12) as u32 + 1, 1).unwrap_or(month)
}

/// Six weeks from the Monday on or before the 1st: the days a month page shows.
fn month_days(month: NaiveDate) -> Vec<NaiveDate> {
    let first = month.with_day(1).unwrap_or(month);
    let start = first - Days::days(first.weekday().num_days_from_monday() as i64);
    (0..42).map(|i| start + Days::days(i)).collect()
}

/// Minutes step by five, landing on a multiple of five.
fn step_minute(m: u32, up: bool) -> u32 {
    if up { (m / 5 * 5 + 5) % 60 } else { (m.div_ceil(5) * 5 + 55) % 60 }
}

impl Workspace {
    /// Opens the picker for a field at what it holds (now when it holds no
    /// time), or closes it when it is open there.
    pub(super) fn toggle_time_pick(&mut self, key: &Key, form: &str, name: &str, cx: &mut Context<Self>) {
        let pages = &mut self.extensions.pages;
        if pages.time_pick.as_ref().is_some_and(|t| t.key == *key && t.form == form && t.name == name) {
            pages.time_pick = None;
        } else {
            let typed = pages.inputs.get(&(key.clone(), form.to_owned(), name.to_owned())).map(|i| i.read(cx).text()).unwrap_or_default();
            let now = Local::now().naive_local();
            let at = parse_local(&typed).unwrap_or_else(|| now.with_second(0).and_then(|t| t.with_nanosecond(0)).unwrap_or(now));
            pages.time_pick = Some(TimePick { key: key.clone(), form: form.to_owned(), name: name.to_owned(), month: at.date().with_day(1).unwrap_or(at.date()), at });
        }
        cx.notify();
    }

    /// Changes the picked time and writes it into the field.
    fn set_time_pick(&mut self, change: impl FnOnce(&mut TimePick), cx: &mut Context<Self>) {
        let pages = &mut self.extensions.pages;
        let Some(t) = pages.time_pick.as_mut() else { return };
        change(t);
        let text = t.at.format("%Y-%m-%d %H:%M").to_string();
        if let Some(input) = pages.inputs.get(&(t.key.clone(), t.form.clone(), t.name.clone())) {
            input.update(cx, |i, cx| {
                i.set_text(&text);
                cx.notify();
            });
        }
        cx.notify();
    }

    /// The field: what was typed or picked, a button that opens the picker,
    /// and the picker under them while open.
    pub(super) fn time_field(&self, key: &Key, form: &str, name: &str, input: Entity<TextInput>, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let open = self.extensions.pages.time_pick.as_ref().filter(|t| t.key == *key && t.form == form && t.name == name);
        let id = format!("x-{}-{form}-{name}-time", key.1);
        let (k, f, n) = (key.clone(), form.to_owned(), name.to_owned());
        let toggle = div()
            .id(gpui::SharedString::from(format!("{id}-open")))
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(if open.is_some() { p.accent } else { p.border }))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(p.surface_card)))
            .child(gpui::img(crate::ui::icons::glyph(Glyph::Calendar, if open.is_some() { p.accent } else { p.text })).size(px(16.)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_time_pick(&k, &f, &n, cx)));
        div()
            .relative()
            .flex()
            .gap_2()
            .child(div().flex_1().flex().flex_col().child(input))
            .child(toggle)
            .when_some(open, |d, t| {
                let (k, f, n) = (key.clone(), form.to_owned(), name.to_owned());
                // A press anywhere else closes it, as a menu does.
                let cover = div()
                    .id(gpui::SharedString::from(format!("{id}-cover")))
                    .absolute()
                    .top(px(-10_000.))
                    .left(px(-10_000.))
                    .size(px(30_000.))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| this.toggle_time_pick(&k, &f, &n, cx)));
                d.child(deferred(cover).with_priority(1)).child(deferred(self.time_panel(&id, t, p, cx).absolute().top_full().right_0().mt_1().occlude().shadow_lg()).with_priority(2))
            })
            .into_any_element()
    }

    fn time_panel(&self, id: &str, t: &TimePick, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let today = Local::now().date_naive();
        let small = |sid: String, label: &'static str| {
            div()
                .id(gpui::SharedString::from(sid))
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
        let month_head = div()
            .flex()
            .items_center()
            .justify_between()
            .child(small(format!("{id}-prev"), "\u{2039}").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(t) = this.extensions.pages.time_pick.as_mut() {
                    t.month = shift_month(t.month, -1);
                }
                cx.notify();
            })))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(t.month.format("%B %Y").to_string()))
            .child(small(format!("{id}-next"), "\u{203a}").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(t) = this.extensions.pages.time_pick.as_mut() {
                    t.month = shift_month(t.month, 1);
                }
                cx.notify();
            })));
        let week = div().flex().children(["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].map(|d| div().w(px(34.)).text_center().text_xs().text_color(rgb(p.muted)).child(d)));
        let days = month_days(t.month);
        let grid = div().flex().flex_col().children(days.chunks(7).map(|row| {
            div().flex().children(row.iter().map(|day| {
                let (day, on, here) = (*day, *day == t.at.date(), day.month() == t.month.month());
                div()
                    .id(gpui::SharedString::from(format!("{id}-{day}")))
                    .w(px(34.))
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(rgb(if on { p.bg } else if here { p.text } else { p.muted }))
                    .when(on, |d| d.bg(rgb(p.accent)).font_weight(FontWeight::SEMIBOLD))
                    .when(!on, |d| d.hover(|h| h.bg(rgb(p.selected_soft))))
                    .when(day == today && !on, |d| d.border_1().border_color(rgb(p.accent)))
                    .child(day.day().to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_time_pick(
                            |t| {
                                t.at = day.and_time(t.at.time());
                                t.month = day.with_day(1).unwrap_or(day);
                            },
                            cx,
                        )
                    }))
            }))
        }));
        // Hours and minutes, each with steps either side of it.
        let unit = |sid: &str, value: u32, down: Box<dyn Fn(&mut TimePick)>, up: Box<dyn Fn(&mut TimePick)>| {
            div()
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.border))
                .child(small(format!("{id}-{sid}-down"), "\u{2212}").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_time_pick(|t| down(t), cx))))
                .child(div().w(px(28.)).text_center().font_family("Menlo").child(format!("{value:02}")))
                .child(small(format!("{id}-{sid}-up"), "+").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_time_pick(|t| up(t), cx))))
        };
        let hour = |by: i64| -> Box<dyn Fn(&mut TimePick)> { Box::new(move |t: &mut TimePick| t.at = t.at.date().and_hms_opt(((t.at.hour() as i64 + by).rem_euclid(24)) as u32, t.at.minute(), 0).unwrap_or(t.at)) };
        let minute = |up: bool| -> Box<dyn Fn(&mut TimePick)> { Box::new(move |t: &mut TimePick| t.at = t.at.with_minute(step_minute(t.at.minute(), up)).unwrap_or(t.at)) };
        let time = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().text_sm().text_color(rgb(p.muted)).child("Time"))
            .child(unit("h", t.at.hour(), hour(-1), hour(1)))
            .child(":")
            .child(unit("m", t.at.minute(), minute(false), minute(true)));
        let foot = div()
            .flex()
            .justify_between()
            .child(button(p, gpui::SharedString::from(format!("{id}-now")), "Now", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                let now = Local::now().naive_local();
                this.set_time_pick(
                    |t| {
                        t.at = now.with_second(0).and_then(|n| n.with_nanosecond(0)).unwrap_or(now);
                        t.month = now.date().with_day(1).unwrap_or(now.date());
                    },
                    cx,
                )
            })))
            .child(button(p, gpui::SharedString::from(format!("{id}-done")), "Done", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                // Done writes what is shown, even when nothing was changed.
                this.set_time_pick(|_| {}, cx);
                this.extensions.pages.time_pick = None;
            })));
        div()
            .w(px(262.))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_sm()
            .text_color(rgb(p.text))
            .child(month_head)
            .child(week)
            .child(grid)
            .child(div().h(px(1.)).bg(rgb(p.border)))
            .child(time)
            .child(foot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn a_month_page_starts_on_monday_and_shows_six_weeks() {
        let days = month_days(d(2026, 12, 1));
        assert_eq!(days.len(), 42);
        assert_eq!(days[0], d(2026, 11, 30), "1 December 2026 is a Tuesday");
        assert_eq!(days[1], d(2026, 12, 1));
        assert_eq!(shift_month(d(2026, 12, 1), 1), d(2027, 1, 1));
        assert_eq!(shift_month(d(2026, 1, 1), -1), d(2025, 12, 1));
    }

    #[test]
    fn steps_and_typed_times() {
        assert_eq!((step_minute(0, true), step_minute(58, true), step_minute(7, false), step_minute(0, false), step_minute(10, false)), (5, 0, 5, 55, 5));
        assert_eq!(parse_local(" 2026-12-05T15:04 ").map(|t| t.to_string()), Some("2026-12-05 15:04:00".into()));
        assert_eq!(parse_local("tomorrow"), None);
    }
}

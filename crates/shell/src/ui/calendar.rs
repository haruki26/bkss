use std::rc::Rc;

use bkss_core::{RuntimeHandle, ShellError};
use bkss_integration::ClockState;
use bkss_ui::effects::{GlassState, MountedGlassDecoration};
use chrono::{Datelike, Local, NaiveDate};
use gpui::{
    App, AppContext, Context, DisplayId, Div, Entity, IntoElement, Render, Window, div, prelude::*,
    px, rgb, rgba,
};

use crate::calendar_model::{current_month, month_grid, shift_month};

use super::{
    desktop::{Desktop, Panel, PanelLifetime},
    icons::{self, Icon},
    live::Live,
    shared::{button, muted, row},
    theme::{self, DATA_FONT},
};

pub struct CalendarView {
    desktop: Rc<Desktop>,
    display: DisplayId,
    glass: MountedGlassDecoration,
    clock: Live<ClockState>,
    month: NaiveDate,
    selected: NaiveDate,
    _lifetime: PanelLifetime,
}

impl CalendarView {
    pub fn mount(
        desktop: Rc<Desktop>,
        display: DisplayId,
        runtime: &RuntimeHandle,
        cx: &mut App,
    ) -> Result<Entity<Self>, ShellError> {
        let clock = runtime.mount(&desktop.services.clock, cx)?;
        let today = Local::now().date_naive();
        Ok(cx.new(|cx| Self {
            display,
            glass: MountedGlassDecoration::new(desktop.calendar_style.clone(), cx),
            clock: Live::new(clock, cx),
            month: current_month(),
            selected: today,
            _lifetime: desktop.lifetime(Panel::Calendar, display),
            desktop,
        }))
    }

    fn select(&mut self, date: NaiveDate, cx: &mut Context<Self>) {
        self.selected = date;
        if date.month() != self.month.month() || date.year() != self.month.year() {
            self.month = date.with_day(1).unwrap_or(date);
        }
        cx.notify();
    }
}

impl Render for CalendarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let previous = entity.clone();
        let next = entity.clone();
        let today = entity.clone();
        let close = self.desktop.clone();
        let display = self.display;
        let time = self
            .clock
            .get(cx)
            .map(|clock| clock.time)
            .unwrap_or_else(|| "--:--:--".into());
        let now = Local::now().date_naive();
        let mut weeks = div().flex().flex_col().gap_1();
        for (week_index, week) in month_grid(self.month, now).into_iter().enumerate() {
            let mut days = row().gap_1();
            for (day_index, day) in week.into_iter().enumerate() {
                let entity = entity.clone();
                days = days.child(
                    button(
                        ("day", week_index * 7 + day_index),
                        day.date.format("%Y年%-m月%-d日").to_string(),
                        move |_, cx| entity.update(cx, |view, cx| view.select(day.date, cx)),
                    )
                    .flex_1()
                    .h(px(32.))
                    .px_0()
                    .rounded_md()
                    .text_size(px(13.))
                    .font_family(DATA_FONT)
                    .aria_selected(day.date == self.selected)
                    .text_color(rgb(match day_index {
                        0 => theme::DANGER,
                        6 => theme::BLUE,
                        _ => theme::TEXT,
                    }))
                    .when(day.is_other_month, |s| s.opacity(0.5))
                    .when(day.is_today, |s| {
                        s.bg(rgba(0xcba6f72e)).text_color(rgb(theme::PRIMARY))
                    })
                    .when(day.date == self.selected, |s| {
                        s.opacity(1.)
                            .bg(rgb(theme::PRIMARY))
                            .text_color(rgb(0x11111b))
                    })
                    .child(day.day.to_string()),
                );
            }
            weeks = weeks.child(days);
        }
        let weekdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
            .into_iter()
            .enumerate()
            .map(|(index, day)| {
                muted(day)
                    .flex_1()
                    .text_center()
                    .text_size(px(11.))
                    .text_color(rgb(match index {
                        0 => theme::DANGER,
                        6 => theme::BLUE,
                        _ => theme::TEXT,
                    }))
            });

        self.desktop
            .panel_root(Panel::Calendar, display, window)
            .child(
                self.glass
                    .element(GlassState::default(), cx)
                    .w(px(320.))
                    .max_w_full()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(calendar_header(time, move |_, cx| {
                        close.close(Panel::Calendar, display, cx);
                    }))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                button("today", "今日に戻る", move |_, cx| {
                                    today.update(cx, |view, cx| {
                                        view.select(Local::now().date_naive(), cx);
                                    })
                                })
                                .child(self.month.format("%B %Y").to_string()),
                            )
                            .child(
                                row()
                                    .gap_1()
                                    .child(
                                        button("previous-month", "前の月", move |_, cx| {
                                            previous.update(cx, |view, cx| {
                                                view.month = shift_month(view.month, -1);
                                                cx.notify();
                                            })
                                        })
                                        .child(icons::icon(Icon::Left)),
                                    )
                                    .child(
                                        button("next-month", "次の月", move |_, cx| {
                                            next.update(cx, |view, cx| {
                                                view.month = shift_month(view.month, 1);
                                                cx.notify();
                                            })
                                        })
                                        .child(icons::icon(Icon::Right)),
                                    ),
                            ),
                    )
                    .child(row().gap_1().children(weekdays))
                    .child(weeks),
            )
    }
}

fn calendar_header(time: String, close: impl Fn(&mut Window, &mut App) + 'static) -> Div {
    row()
        .relative()
        .justify_center()
        .pb_2()
        .border_b_1()
        .border_color(rgba(0x585b70e6))
        .child(
            div()
                .id("current-time")
                .role(gpui::Role::Label)
                .aria_label(format!("現在時刻 {time}"))
                .font_family(DATA_FONT)
                .text_center()
                .text_color(rgb(theme::PRIMARY))
                .text_size(px(28.))
                .line_height(px(36.))
                .child(time),
        )
        .child(
            button("close-calendar", "カレンダーを閉じる", close)
                .absolute()
                .right_0()
                .child(icons::icon(Icon::Close)),
        )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use gpui::{Bounds, Pixels, TestAppContext, size};

    #[gpui::test]
    fn calendar_header_centers_time_independently_of_close_button(cx: &mut TestAppContext) {
        struct Probe(Rc<Cell<Option<[Bounds<Pixels>; 2]>>>);

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let bounds = self.0.clone();
                let header = calendar_header("12:34:56".into(), |_, _| {});
                div().child(header.on_children_prepainted(move |children, _, _| {
                    bounds.set(Some(children.try_into().unwrap()));
                }))
            }
        }

        for width in [px(304.), px(216.)] {
            let bounds = Rc::new(Cell::new(None));
            cx.open_window(size(width, px(80.)), |_, _| Probe(bounds.clone()));
            cx.run_until_parked();

            let [time, close] = bounds.get().unwrap();
            assert!((time.center().x - width / 2.).abs() <= px(1.));
            assert!((time.center().y - close.center().y).abs() <= px(1.));
            assert_eq!(close.right(), width);
            assert!(time.right() < close.left());
            assert_eq!(close.size.width, px(32.));
            assert!(close.size.height >= px(28.));
        }
    }
}

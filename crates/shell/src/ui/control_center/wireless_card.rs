use std::time::Instant;

use gpui::{
    App, Div, Entity, FontWeight, SharedString, Stateful, Window, div, prelude::*, px, relative,
    rgba,
};

use crate::ui::{
    icons::Icon,
    shared::{button_with_hover, row},
    theme::MUTED,
};

use super::panel::{action_state, caption, column, disc_icon};

#[derive(Default)]
struct WirelessCardHover {
    hovered: bool,
    transition: Option<(f32, Instant)>,
}

impl WirelessCardHover {
    fn for_card(title: &'static str, window: &mut Window, cx: &mut App) -> Entity<Self> {
        window.use_keyed_state(
            (gpui::ElementId::from(title), "wireless-hover"),
            cx,
            |_, _| Self::default(),
        )
    }

    fn sample(&self, now: Instant, reduce_motion: bool) -> (f32, bool) {
        let target = f32::from(self.hovered);
        if !reduce_motion && let Some((from, started)) = self.transition {
            let progress = now.duration_since(started).as_secs_f32() / 0.12;
            if progress < 1. {
                return (
                    from + (target - from) * (1. - (1. - progress).powi(2)),
                    true,
                );
            }
        }
        (target, false)
    }
}

pub(super) fn wireless_card(
    title: &'static str,
    (status, icon, color): (String, Icon, u32),
    (target, apply_power): (Option<bool>, impl Fn(&mut Window, &mut App) + 'static),
    active: bool,
    open_details: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let status: SharedString = status.into();
    let is_wifi = title == "Wi-Fi";
    let hover = WirelessCardHover::for_card(title, window, cx);
    let (strength, animating) = hover.read(cx).sample(Instant::now(), cx.reduce_motion());
    if active && animating {
        window.request_animation_frame();
    }
    let strength = if active { strength } else { 0. };
    let details = button_with_hover(
        "details",
        format!("{title} の詳細を開く"),
        open_details,
        |s| s,
    )
    .tab_index(1)
    .when(active, |details| {
        details.on_hover(move |&hovered, _, cx| {
            let reduce_motion = cx.reduce_motion();
            hover.update(cx, |hover, cx| {
                let now = Instant::now();
                let (from, _) = hover.sample(now, reduce_motion);
                hover.transition = Some((from, now));
                hover.hovered = hovered;
                cx.notify();
            });
        })
    });
    let details = action_state(details, active)
        .flex_1()
        .min_w_0()
        .self_stretch()
        .pl(px(50.))
        .pr(px(10.))
        .justify_start()
        .rounded(px(15.))
        .border_1()
        .border_color(rgba(0xdce9ff18))
        .bg(rgba(0x35354f91).blend(rgba(0xffffff12).opacity(strength)))
        .aria_description(status.clone())
        .child(
            column()
                .flex_1()
                .gap_px()
                .child(div().truncate().font_weight(FontWeight::BOLD).child(title))
                .child(caption(status.clone())),
        )
        .child(Icon::Right.render(MUTED, 12.));
    // Keep the same focus handle and hitbox, but skip inert Wi-Fi in the Tab order.
    let power = button_with_hover(
        "power",
        match target {
            Some(true) => format!("{title} をオンにする"),
            Some(false) => format!("{title} をオフにする"),
            None => title.into(),
        },
        apply_power,
        |s| {
            if active && target.is_some() {
                s.bg(rgba(if color == MUTED {
                    0x303143d9
                } else {
                    (color << 8) | 0x46
                }))
            } else {
                s
            }
        },
    )
    .aria_description(status)
    .when(target.is_none(), |button| button.cursor_default());
    row()
        .id(title)
        .flex_1()
        .min_w_0()
        .min_h(px(66.))
        .relative()
        // Sibling tab groups need distinct indices, or GPUI interleaves their descendants.
        .tab_index(if is_wifi { 0 } else { 1 })
        .tab_stop(false)
        .tab_group()
        .child(details)
        // GPUI tests in reverse paint order. The front sibling excludes the button behind it
        // from pointer hit testing, but leaves the overview scroller reachable.
        .child(
            disc_icon(
                action_state(power, active && (!is_wifi || target.is_some())).p_0(),
                icon,
                color,
                color != MUTED,
            )
            // The Wi-Fi ink sits high and to the right despite the centered box.
            .when(is_wifi, |disc| disc.pt(px(2.)).pr(px(4.)))
            .absolute()
            .left(px(11.))
            .top(relative(0.5))
            .mt(px(-16.))
            .block_mouse_except_scroll(),
        )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use bkss_integration::{BluetoothAdapter, BluetoothState};
    use gpui::{
        Context, FocusHandle, IntoElement, Modifiers, MouseButton, TestAppContext,
        VisualTestContext, point, size,
    };

    use super::super::{bluetooth::bluetooth_summary, panel::bluetooth_power_target};
    use super::*;
    use crate::ui::{icons, theme::SECONDARY};

    fn adapter(path: &str, powered: bool) -> BluetoothAdapter {
        BluetoothAdapter {
            path: path.into(),
            address: None,
            name: None,
            powered,
            discoverable: false,
            discovering: false,
        }
    }

    #[gpui::test]
    fn overview_bluetooth_card_routes_pointer_and_keeps_keyboard_focus(cx: &mut TestAppContext) {
        struct CardProbe {
            state: Option<BluetoothState>,
            pending: bool,
            observed: Rc<Cell<(Option<bool>, usize, usize)>>,
        }

        impl Render for CardProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let probe = cx.entity();
                let toggle = move |_: &mut Window, cx: &mut App| {
                    let probe = probe.read(cx);
                    let (_, toggles, details) = probe.observed.get();
                    let power = probe.target();
                    probe.observed.set((power, toggles + 1, details));
                };
                let observed = self.observed.clone();
                div()
                    .id("probe-panel")
                    .tab_group()
                    .on_key_down(|event, window, cx| {
                        if event.keystroke.key.as_str() == "tab" {
                            cx.stop_propagation();
                            window.focus_next(cx);
                        }
                    })
                    .child(wireless_card(
                        "Bluetooth",
                        bluetooth_summary(self.state.as_ref()),
                        (self.target(), toggle),
                        true,
                        move |_, _| {
                            let (power, toggles, details) = observed.get();
                            observed.set((power, toggles, details + 1));
                        },
                        window,
                        cx,
                    ))
            }
        }
        impl CardProbe {
            fn target(&self) -> Option<bool> {
                self.state
                    .as_ref()
                    .and_then(bluetooth_power_target)
                    .filter(|_| !self.pending)
            }
        }

        let state = |powered: Option<bool>| {
            let mut state = BluetoothState::default();
            state
                .adapters
                .extend(powered.map(|powered| adapter("/hci0", powered)));
            state
        };
        let observed = Rc::new(Cell::new((None, 0, 0)));
        let window = cx.open_window(size(px(174.), px(66.)), |_, _| CardProbe {
            state: Some(state(Some(true))),
            pending: false,
            observed: observed.clone(),
        });
        cx.run_until_parked();
        VisualTestContext::from_window(window.into(), cx)
            .update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes(window.into(), "enter");
        assert_eq!(observed.get(), (Some(false), 1, 0));
        let focus = window
            .update(cx, |_, window, cx| window.focused(cx))
            .unwrap()
            .unwrap();

        let set_radio = |cx: &mut TestAppContext, state, pending| {
            window
                .update(cx, |probe, _, cx| {
                    probe.state = state;
                    probe.pending = pending;
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
        };
        set_radio(cx, Some(state(Some(false))), false);
        window
            .update(cx, |_, window, _| assert!(focus.is_focused(window)))
            .unwrap();
        cx.simulate_keystrokes(window.into(), "space");
        assert_eq!(observed.get(), (Some(true), 2, 0));
        cx.simulate_keystrokes(window.into(), "tab enter");
        assert_eq!(observed.get(), (Some(true), 2, 1));

        for (target, radio, pending) in [
            (Some(false), Some(state(Some(true))), false),
            (Some(true), Some(state(Some(false))), false),
            (None, Some(state(Some(true))), true),
            (None, Some(state(None)), false),
            (None, None, false),
        ] {
            set_radio(cx, radio, pending);
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            for (x, y, icon) in [
                (27., 33., true),
                (11., 33., true),
                (42.5, 33., true),
                (27., 17., true),
                (27., 48.5, true),
                (0.5, 0.5, false),
                (0.5, 65.5, false),
                (173.5, 0.5, false),
                (173.5, 65.5, false),
                (10.5, 33., false),
                (27., 16.5, false),
                (27., 49., false),
                (43., 33., false),
                (50.5, 33., false),
                (75., 33., false),
            ] {
                observed.set((None, 0, 0));
                visual.simulate_click(point(px(x), px(y)), Modifiers::none());
                assert_eq!(
                    observed.get(),
                    (
                        if icon { target } else { None },
                        usize::from(icon),
                        usize::from(!icon)
                    ),
                    "click at ({x}, {y}), target={target:?}",
                );
            }
        }

        set_radio(cx, Some(state(Some(true))), false);
        observed.set((None, 0, 0));
        let icon = point(px(27.), px(33.));
        let gap = point(px(47.), px(33.));
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        for (down, up) in [(icon, gap), (gap, icon)] {
            visual.simulate_mouse_down(down, MouseButton::Left, Modifiers::none());
            visual.simulate_mouse_up(up, MouseButton::Left, Modifiers::none());
            assert_eq!(observed.get(), (None, 0, 0));
        }
        visual.simulate_mouse_down(icon, MouseButton::Left, Modifiers::none());
        set_radio(cx, Some(state(Some(false))), false);
        VisualTestContext::from_window(window.into(), cx).simulate_mouse_up(
            icon,
            MouseButton::Left,
            Modifiers::none(),
        );
        assert_eq!(observed.get(), (Some(true), 1, 0));
    }

    #[gpui::test]
    fn wifi_card_routes_pointer_and_keyboard_and_keeps_hover_independent(cx: &mut TestAppContext) {
        struct CardProbe {
            status: &'static str,
            target: Option<bool>,
            counts: Rc<Cell<(usize, usize)>>,
            hovered: Rc<Cell<[bool; 2]>>,
            focus: FocusHandle,
        }

        impl Render for CardProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let turn_off = self.target == Some(false);
                let counts = self.counts.clone();
                let power = move |_: &mut Window, _: &mut App| {
                    if turn_off {
                        let (power, details) = counts.get();
                        counts.set((power + 1, details));
                    }
                };
                let counts = self.counts.clone();
                let cards = row()
                    .gap(px(8.))
                    .child(wireless_card(
                        "Wi-Fi",
                        if turn_off {
                            (self.status.into(), icons::wifi_glyph(Some(75)), SECONDARY)
                        } else {
                            (self.status.into(), Icon::WifiOff, MUTED)
                        },
                        (self.target, power),
                        true,
                        move |_, _| {
                            let (power, details) = counts.get();
                            counts.set((power, details + 1));
                        },
                        window,
                        cx,
                    ))
                    .child(wireless_card(
                        "Bluetooth",
                        bluetooth_summary(None),
                        (None, |_, _| {}),
                        true,
                        |_, _| {},
                        window,
                        cx,
                    ));
                self.hovered.set(["Wi-Fi", "Bluetooth"].map(|title| {
                    WirelessCardHover::for_card(title, window, cx)
                        .read(cx)
                        .hovered
                }));
                div()
                    .id("probe-panel")
                    .track_focus(&self.focus)
                    .tab_group()
                    .on_key_down(|event, window, cx| {
                        if event.keystroke.key.as_str() == "tab" {
                            cx.stop_propagation();
                            window.focus_next(cx);
                        }
                    })
                    .child(cards)
            }
        }

        for (status, target) in [
            ("接続済み", Some(false)),
            ("オフ", None),
            ("利用できません", None),
            ("取得中…", None),
        ] {
            let counts = Rc::new(Cell::new((0, 0)));
            let hovered = Rc::new(Cell::new([false; 2]));
            let window = cx.open_window(size(px(356.), px(66.)), |window, cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                CardProbe {
                    status,
                    target,
                    counts: counts.clone(),
                    hovered: hovered.clone(),
                    focus,
                }
            });
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            let can_turn_off = target == Some(false);
            visual.simulate_keystrokes("tab enter");
            if can_turn_off {
                assert_eq!(counts.get(), (1, 0));
                let power_focus = visual.update(|window, cx| window.focused(cx)).unwrap();
                window
                    .update(cx, |probe, _, cx| {
                        probe.status = "オフ";
                        probe.target = None;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), cx);
                visual.update(|window, _| assert!(power_focus.is_focused(window)));
                visual.simulate_keystrokes("enter");
                assert_eq!(counts.get(), (1, 0));
                visual.simulate_keystrokes("tab enter");
                assert_eq!(counts.get(), (1, 1));
                window
                    .update(cx, |probe, _, cx| {
                        probe.status = status;
                        probe.target = target;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
            } else {
                assert_eq!(counts.get(), (0, 1), "first Tab, Wi-Fi={status}");
            }

            let mut visual = VisualTestContext::from_window(window.into(), cx);
            for (x, y, icon) in [
                (27., 33., true),
                (11., 33., true),
                (42.5, 33., true),
                (0.5, 0.5, false),
                (173.5, 65.5, false),
                (27., 16.5, false),
                (27., 49., false),
                (47., 33., false),
                (75., 33., false),
            ] {
                counts.set((0, 0));
                visual.simulate_click(point(px(x), px(y)), Modifiers::none());
                assert_eq!(
                    counts.get(),
                    (usize::from(can_turn_off && icon), usize::from(!icon)),
                    "click at ({x}, {y}), Wi-Fi={status}",
                );
            }

            for (x, expected) in [
                (47., [true, false]),
                (229., [false, true]),
                (209., [false, false]),
                (47., [true, false]),
                (27., [false, false]),
            ] {
                visual.simulate_mouse_move(point(px(x), px(33.)), None, Modifiers::none());
                assert_eq!(hovered.get(), expected, "hover at x={x}, Wi-Fi={status}");
            }
        }
    }
}

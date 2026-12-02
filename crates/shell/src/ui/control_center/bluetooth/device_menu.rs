use std::{cell::Cell, rc::Rc};

use bkss_integration::BluetoothDevice;
use gpui::{
    App, AvailableSpace, Bounds, Context, DispatchPhase, Div, ElementId, FocusHandle, MouseButton,
    MouseUpEvent, Pixels, Stateful, Window, canvas, div, point, prelude::*, px, rgb, rgba, size,
};

use super::super::panel::{ControlCenter, Page, action, caption, column};
use super::controller::{bluetooth_name, current_device};
use crate::ui::{shared::row, theme::DANGER};

#[derive(Clone, Copy)]
pub(super) enum DeviceChoice {
    Connection { was_connected: bool },
    Delete,
    ConfirmDelete,
}

pub(super) struct DeviceMenu {
    pub(super) id: u64,
    pub(super) path: String,
    pub(super) trigger_focus: Option<FocusHandle>,
    pub(super) cancel_focus: Option<FocusHandle>,
}

impl ControlCenter {
    pub(in crate::ui::control_center) fn dismiss_bluetooth_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = self.bluetooth_control.menu.take() else {
            return false;
        };
        if let Some(focus) = menu.trigger_focus {
            window.focus(&focus, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn toggle_device_menu(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.device_actions_enabled() {
            return;
        }
        if self
            .bluetooth_control
            .menu
            .as_ref()
            .is_some_and(|menu| menu.path == path)
        {
            self.dismiss_bluetooth_menu(window, cx);
            return;
        }
        if self
            .bluetooth
            .get(cx)
            .is_some_and(|state| current_device(&state, path).is_some())
        {
            self.bluetooth_control.menu = Some(DeviceMenu {
                id: self.bluetooth_control.next(),
                path: path.into(),
                trigger_focus: window.focused(cx),
                cancel_focus: None,
            });
            cx.notify();
        }
    }

    fn device_actions_enabled(&self) -> bool {
        self.page == Page::Bluetooth
            && self.interaction_active()
            && !self.bluetooth_control.device_actions_pending()
    }

    fn choose_device_action(
        &mut self,
        path: &str,
        choice: DeviceChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.device_actions_enabled() {
            return;
        }
        let Some(menu) = self.bluetooth_control.menu.as_mut().filter(|menu| {
            menu.path == path
                && menu.cancel_focus.is_some() == matches!(choice, DeviceChoice::ConfirmDelete)
        }) else {
            return;
        };
        let Some(state) = self.bluetooth.get(cx) else {
            self.dismiss_bluetooth_menu(window, cx);
            return;
        };
        let Some((device, adapter)) = current_device(&state, path) else {
            self.dismiss_bluetooth_menu(window, cx);
            return;
        };
        if matches!(choice, DeviceChoice::Delete) {
            let focus = cx.focus_handle().tab_stop(true);
            window.focus(&focus, cx);
            menu.cancel_focus = Some(focus);
            cx.notify();
            return;
        }
        if matches!(choice, DeviceChoice::ConfirmDelete) {
            // A successful removal can unmount the trigger, so restore focus to the panel.
            self.bluetooth_control.menu = None;
            self.focus_pending = true;
            self.dispatch_device_command(
                path,
                state.remove_device(adapter, device.path.as_str()),
                "Bluetooth 機器を削除できません",
                cx,
            );
        } else {
            self.dismiss_bluetooth_menu(window, cx);
            if matches!(choice, DeviceChoice::Connection { was_connected } if was_connected == device.connected)
            {
                self.connect_bluetooth(&state, device, cx);
            }
        }
    }
}

pub(super) fn device_menu_anchor(anchor: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(move |bounds, _, _| anchor.set(bounds), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

pub(super) fn device_menu_overlay(
    anchor: Rc<Cell<Bounds<Pixels>>>,
    menu: Stateful<Div>,
    confirmation: bool,
    dismiss: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    canvas(
        move |_, window, cx| {
            let trigger = anchor.get();
            let viewport = window.content_mask().bounds;
            let visible_trigger = trigger.intersect(&viewport);
            if visible_trigger.is_empty() {
                // Skip prepaint so a detached menu registers neither hit targets nor focus stops.
                cx.defer(dismiss);
                return None;
            }
            let width = (viewport.size.width - px(8.)).max(px(0.));
            let mut menu = menu
                .max_w(width)
                .when(confirmation, |menu| menu.w(width))
                .block_mouse_except_scroll()
                .into_any_element();
            let menu_size = menu.layout_as_root(
                size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                window,
                cx,
            );
            let below = trigger.bottom() + px(4.);
            let bottom_limit = viewport.bottom() - menu_size.height;
            let y = if below <= bottom_limit {
                below
            } else {
                trigger.top() - px(4.) - menu_size.height
            };
            let origin = point(
                (trigger.right().min(viewport.right()) - menu_size.width).max(viewport.left()),
                y.min(bottom_limit).max(viewport.top()),
            );
            menu.prepaint_at(origin, window, cx);
            Some((
                menu,
                Bounds::new(origin, menu_size).intersect(&viewport),
                visible_trigger,
                dismiss,
            ))
        },
        |_, prepared, window, cx| {
            let Some((mut menu, menu_bounds, trigger, dismiss)) = prepared else {
                return;
            };
            menu.paint(window, cx);
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && !menu_bounds.contains(&event.position)
                    && !trigger.contains(&event.position)
                {
                    dismiss(cx);
                }
            });
        },
    )
    // Paint last within the scroller to keep its clipping and tab group without extending its layout.
    .absolute()
    .top_0()
    .left_0()
    .size_0()
}

pub(super) fn device_menu(
    cx: &Context<ControlCenter>,
    device: &BluetoothDevice,
    cancel_focus: Option<&FocusHandle>,
    tab_index: isize,
) -> Stateful<Div> {
    let action_for = |id, label, choice| {
        let path = device.path.clone();
        action(cx, true, id, label, move |panel, window, cx| {
            panel.choose_device_action(&path, choice, window, cx);
        })
        .tab_index(tab_index)
        .child(label)
    };
    let menu = column()
        .id(ElementId::Name(
            format!("bluetooth-menu-{}", device.path).into(),
        ))
        .p_1()
        .gap_1()
        .rounded_lg()
        .border_1()
        .border_color(rgba(0xdce9ff24))
        .bg(rgba(0x27283dfc));
    if let Some(focus) = cancel_focus {
        // Keep confirmation away from the right-aligned menu item so a double-click can't delete.
        menu.p_2()
            .child(div().child("この機器を削除しますか？"))
            .when(device.paired, |menu| {
                menu.child(caption("再接続するにはペアリングが必要です"))
            })
            .child(
                row()
                    .gap_1()
                    .child(
                        action(
                            cx,
                            true,
                            "cancel-delete",
                            "キャンセル",
                            |panel, window, cx| {
                                panel.dismiss_bluetooth_menu(window, cx);
                            },
                        )
                        .tab_index(tab_index)
                        .track_focus(focus)
                        .child("キャンセル"),
                    )
                    .child(
                        action_for("confirm-delete", "削除", DeviceChoice::ConfirmDelete)
                            .aria_label(format!("{} を削除", bluetooth_name(device)))
                            .bg(rgba(0xf38ba82c))
                            .text_color(rgb(DANGER)),
                    ),
            )
    } else {
        let connection = if device.connected { "切断" } else { "接続" };
        menu.min_w(px(104.))
            .child(
                action_for(
                    "change-device-connection",
                    connection,
                    DeviceChoice::Connection {
                        was_connected: device.connected,
                    },
                )
                .justify_start(),
            )
            .child(
                action_for("delete-device", "削除", DeviceChoice::Delete)
                    .justify_start()
                    .text_color(rgb(DANGER)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext};
    use std::rc::Rc;

    #[gpui::test]
    fn device_menu_overlays_rows_without_moving_them_or_scrolling(cx: &mut TestAppContext) {
        use crate::ui::shared::button;

        const TRIGGERS: [&str; 4] = ["trigger-1", "trigger-2", "trigger-3", "trigger-4"];

        #[derive(Default)]
        struct ProbeBounds {
            rows: [Rc<Cell<Bounds<Pixels>>>; 4],
            triggers: [Rc<Cell<Bounds<Pixels>>>; 4],
            menu: Rc<Cell<Bounds<Pixels>>>,
            choice: Rc<Cell<Bounds<Pixels>>>,
            choices: Cell<usize>,
        }

        struct MenuProbe {
            open: Option<(usize, bool)>,
            bounds: Rc<ProbeBounds>,
        }

        impl Render for MenuProbe {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let mut scroller = column().id("scroll").flex_1().gap_2().overflow_y_scroll();
                for (index, trigger) in TRIGGERS.into_iter().enumerate() {
                    let view = cx.entity();
                    scroller = scroller.child(
                        row()
                            .min_h(px(44.))
                            .flex_shrink_0()
                            .justify_end()
                            .pr_1()
                            .child(device_menu_anchor(self.bounds.rows[index].clone()))
                            .child(
                                button(trigger, trigger, move |_, cx| {
                                    view.update(cx, |probe, cx| {
                                        probe.open = match probe.open {
                                            Some((open, _)) if open == index => None,
                                            _ => Some((index, false)),
                                        };
                                        cx.notify();
                                    });
                                })
                                .tab_index(index as isize + 1)
                                .size(px(36.))
                                .child(device_menu_anchor(self.bounds.triggers[index].clone())),
                            ),
                    );
                }
                if let Some((index, confirmation)) = self.open {
                    let view = cx.entity();
                    let change = button("change", "Change", |_, _| {});
                    let choice = button("choice", "Delete", move |_, cx| {
                        view.update(cx, |probe, cx| {
                            probe.bounds.choices.set(probe.bounds.choices.get() + 1);
                            probe.open = (!confirmation).then_some((index, true));
                            cx.notify();
                        });
                    });
                    let menu = column()
                        .id("menu")
                        .min_w(px(104.))
                        .p_1()
                        .gap_1()
                        .child(device_menu_anchor(self.bounds.menu.clone()))
                        .when(!confirmation, |menu| {
                            menu.child(change.tab_index(index as isize + 1))
                        })
                        .child(
                            choice
                                .tab_index(index as isize + 1)
                                .child(device_menu_anchor(self.bounds.choice.clone())),
                        );
                    let view = cx.entity().downgrade();
                    scroller = scroller.child(device_menu_overlay(
                        self.bounds.triggers[index].clone(),
                        menu,
                        confirmation,
                        move |cx| {
                            let _ = view.update(cx, |probe, cx| {
                                probe.open = None;
                                cx.notify();
                            });
                        },
                    ));
                }
                column().size_full().tab_group().child(scroller)
            }
        }

        let bounds = Rc::new(ProbeBounds::default());
        let window = cx.open_window(size(px(240.), px(140.)), |_, _| MenuProbe {
            open: None,
            bounds: bounds.clone(),
        });
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        let rows = || std::array::from_fn::<_, 4, _>(|index| bounds.rows[index].get());
        let assert_menu = |cx: &mut TestAppContext, open| {
            window
                .update(cx, |probe, _, _| assert_eq!(probe.open, open))
                .unwrap();
        };
        let before = rows();
        let first = bounds.triggers[0].get();
        let second = bounds.triggers[1].get();
        visual.simulate_click(first.center(), Modifiers::none());
        assert_menu(cx, Some((0, false)));
        assert_eq!(rows(), before);
        let menu = bounds.menu.get();
        assert_eq!(menu.right(), first.right());
        assert_eq!(menu.top(), before[0].bottom());

        let choice = bounds.choice.get();
        let overlap = second.intersect(&choice);
        assert!(
            !overlap.is_empty(),
            "{second:?} does not overlap {choice:?}"
        );
        visual.simulate_click(overlap.center(), Modifiers::none());
        assert_menu(cx, Some((0, true)));
        assert_eq!(rows(), before);
        visual.simulate_click(first.center(), Modifiers::none());
        assert_menu(cx, None);

        visual.simulate_click(first.center(), Modifiers::none());
        visual.update(|window, cx| {
            window.focus_next(cx);
            window.focus_next(cx);
        });
        cx.simulate_keystrokes(window.into(), "enter");
        assert_menu(cx, Some((0, true)));
        visual.simulate_click(point(px(8.), px(30.)), Modifiers::none());
        assert_menu(cx, None);

        let scroll = |visual: &mut VisualTestContext, delta| {
            visual.simulate_event(ScrollWheelEvent {
                position: point(px(120.), px(80.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                ..Default::default()
            });
        };
        visual.simulate_click(first.center(), Modifiers::none());
        visual.simulate_click(bounds.choice.get().center(), Modifiers::none());
        assert_menu(cx, Some((0, true)));
        scroll(&mut visual, -20.);
        let clipped_trigger = bounds.triggers[0].get();
        assert!(clipped_trigger.top() < px(0.) && clipped_trigger.bottom() > px(0.));
        assert_menu(cx, Some((0, true)));
        let choice = bounds.choice.get().center();
        let old_clamped_choice = point(choice.x, choice.y - bounds.menu.get().top());
        let choices = bounds.choices.get();
        bounds.menu.set(Bounds::default());
        scroll(&mut visual, -200.);
        assert!(bounds.triggers[0].get().bottom() <= px(0.));
        assert!(
            bounds.menu.get().is_empty(),
            "hidden menu must skip prepaint"
        );
        assert_menu(cx, None);
        visual.simulate_click(old_clamped_choice, Modifiers::none());
        assert_eq!(bounds.choices.get(), choices);
        scroll(&mut visual, 200.);
        assert_eq!(rows(), before);
        assert_menu(cx, None);
        assert!(
            bounds.menu.get().is_empty(),
            "scrolling back must not reopen the menu"
        );

        scroll(&mut visual, -200.);
        let scrolled = rows();
        assert!(scrolled[0].top() < before[0].top());
        let last = bounds.triggers[3].get();
        visual.simulate_click(last.center(), Modifiers::none());
        assert_menu(cx, Some((3, false)));
        let menu = bounds.menu.get();
        assert!(menu.top() >= px(0.) && menu.bottom() < last.top());
        assert_eq!(rows(), scrolled);
        visual.simulate_click(bounds.choice.get().center(), Modifiers::none());
        assert_menu(cx, Some((3, true)));
        let confirmation = bounds.menu.get();
        assert!(confirmation.top() >= px(0.) && confirmation.bottom() < last.top());
        assert_eq!(rows(), scrolled);
        visual.simulate_click(point(px(8.), px(130.)), Modifiers::none());
        assert_menu(cx, None);
        assert_eq!(rows(), scrolled);
    }
}

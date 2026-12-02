use std::{cell::Cell, rc::Rc};

use bkss_core::SourceState;
use bkss_integration::{BluetoothAgentDisplay, BluetoothDevice, BluetoothState, DispatchError};
use gpui::{Bounds, Context, Div, ElementId, FontWeight, Stateful, div, prelude::*, px, rgba};

use super::super::{
    auth::{Prompt, Request},
    panel::{ControlCenter, Page, action, caption, column, empty, module},
};
use super::{
    device_menu::{device_menu, device_menu_anchor, device_menu_overlay},
    discovery::{ActiveDiscovery, BluetoothOperation, Discovery, DiscoveryOwner},
};
use crate::ui::{
    icons::Icon,
    shared::row,
    theme::{MUTED, PRIMARY, SECONDARY},
};

const BLUETOOTH_FAILED: &str = "Bluetooth 機器に接続できません。もう一度お試しください";

#[derive(Default)]
pub(in crate::ui::control_center) struct BluetoothControl {
    pub(super) bluetooth_attempt: Option<BluetoothAttempt>,
    pub(super) device_command: Option<String>,
    pub(super) discovery: Option<DiscoveryOwner>,
    pub(super) menu: Option<super::device_menu::DeviceMenu>,
    sequence: u64,
}

pub(super) struct BluetoothAttempt {
    id: u64,
    device: String,
    seen: u64,
    pairing: bool,
}

impl BluetoothControl {
    pub(super) fn device_actions_pending(&self) -> bool {
        self.bluetooth_attempt.is_some() || self.device_command.is_some()
    }
    pub(super) fn next(&mut self) -> u64 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }
    fn cancel_attempt(&mut self) -> Option<String> {
        self.bluetooth_attempt
            .take()
            .filter(|attempt| attempt.pairing)
            .map(|attempt| attempt.device)
    }
    fn stop_discovery(&mut self, after: Option<BluetoothOperation>) {
        if let Some(owner) = self.discovery.take() {
            owner.0.release_owner(after);
        }
    }
}

impl ControlCenter {
    fn cancel_pairing(&mut self, cx: &mut Context<Self>) -> Option<BluetoothOperation> {
        let device = self.bluetooth_control.cancel_attempt()?;
        self.bluetooth.get(cx)?.cancel_pairing(device).ok()
    }

    pub(in crate::ui::control_center) fn cancel_bluetooth_attempt(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let _ = self.cancel_pairing(cx);
    }

    pub(in crate::ui::control_center) fn leave_bluetooth(&mut self, cx: &mut Context<Self>) {
        self.bluetooth_control.menu = None;
        let cancel_pairing = self.cancel_pairing(cx);
        self.bluetooth_control.stop_discovery(cancel_pairing);
    }

    pub(super) fn dispatch_device_command(
        &mut self,
        path: &str,
        operation: Result<BluetoothOperation, DispatchError>,
        failure: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Ok(operation) = operation else {
            self.show_error(failure, cx);
            return;
        };
        self.bluetooth_control.device_command = Some(path.into());
        self.error = None;
        cx.spawn(async move |panel, cx| {
            let success = operation.await.is_ok();
            let _ = panel.update(cx, |panel, cx| {
                panel.bluetooth_control.device_command = None;
                if !success && panel.page == Page::Bluetooth && panel.interaction_active() {
                    panel.error = Some(failure);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn connect_bluetooth(
        &mut self,
        state: &BluetoothState,
        device: &BluetoothDevice,
        cx: &mut Context<Self>,
    ) {
        if device.connected {
            self.dispatch_device_command(
                &device.path,
                state.disconnect(device.path.as_str()),
                "Bluetooth 機器を切断できません",
                cx,
            );
            return;
        }
        let path = device.path.clone();
        let operation = if device.paired {
            state.connect(path.as_str())
        } else {
            state.pair(path.as_str())
        };
        let Ok(operation) = operation else {
            self.show_error(BLUETOOTH_FAILED, cx);
            return;
        };
        let pair = !device.paired;
        let id = self.bluetooth_control.next();
        let seen = state
            .authentication_requests
            .iter()
            .map(|request| request.id())
            .chain(state.agent_displays.iter().map(BluetoothAgentDisplay::id))
            .max()
            .unwrap_or(0);
        self.bluetooth_control.bluetooth_attempt = Some(BluetoothAttempt {
            id,
            device: path.clone(),
            seen,
            pairing: pair,
        });
        self.error = None;
        cx.spawn(async move |panel, cx| {
            let success = operation.await.is_ok();
            let followup = panel
                .update(cx, |panel, cx| {
                    let waiting = panel
                        .bluetooth_control
                        .bluetooth_attempt
                        .as_ref()
                        .is_some_and(|current| current.id == id);
                    if !waiting {
                        return None;
                    }
                    if pair && success {
                        let Some(state) = panel.bluetooth.get(cx) else {
                            panel.finish_bluetooth(id, false, cx);
                            return None;
                        };
                        if !state
                            .devices
                            .iter()
                            .any(|device| device.path == path && device.connected)
                        {
                            if let Ok(operation) = state.connect(path) {
                                if let Some(attempt) =
                                    &mut panel.bluetooth_control.bluetooth_attempt
                                {
                                    attempt.pairing = false;
                                }
                                if panel.prompt.as_ref().is_some_and(Prompt::is_display) {
                                    panel.close_prompt(cx);
                                    cx.notify();
                                }
                                return Some(operation);
                            }
                            panel.finish_bluetooth(id, false, cx);
                            return None;
                        }
                    }
                    panel.finish_bluetooth(id, success, cx);
                    None
                })
                .ok()
                .flatten();
            if let Some(followup) = followup {
                let success = followup.await.is_ok();
                let _ = panel.update(cx, |panel, cx| panel.finish_bluetooth(id, success, cx));
            }
        })
        .detach();
        cx.notify();
    }

    fn finish_bluetooth(&mut self, id: u64, success: bool, cx: &mut Context<Self>) {
        if self
            .bluetooth_control
            .bluetooth_attempt
            .as_ref()
            .is_some_and(|current| current.id == id)
        {
            self.bluetooth_control.bluetooth_attempt = None;
            self.close_prompt(cx);
            if !success {
                self.error = Some(BLUETOOTH_FAILED);
            }
            cx.notify();
        }
    }

    pub(in crate::ui::control_center) fn update_bluetooth(
        &mut self,
        state: &SourceState<BluetoothState>,
        cx: &mut Context<Self>,
    ) {
        if self
            .bluetooth_control
            .menu
            .as_ref()
            .is_some_and(|menu| match state {
                SourceState::Loading => true,
                SourceState::Ready(state) => current_device(state, &menu.path).is_none(),
            })
        {
            self.bluetooth_control.menu = None;
            self.focus_pending = true;
        }
        let SourceState::Ready(state) = state else {
            return;
        };
        if let Some(scan) = cx.try_global::<ActiveDiscovery>()
            && scan.0.adapter_unavailable(state)
        {
            scan.0.end();
        }
        if let Some(prompt) = &self.prompt
            && let Some(id) = prompt.bluetooth_request_id()
            && !state
                .authentication_requests
                .iter()
                .any(|request| request.id() == id)
        {
            self.close_prompt(cx);
        }
        let Some(attempt) = &mut self.bluetooth_control.bluetooth_attempt else {
            return;
        };
        let name = state
            .devices
            .iter()
            .find(|device| device.path == attempt.device)
            .map_or("Bluetooth 機器", bluetooth_name);
        let request = state
            .authentication_requests
            .iter()
            .find(|request| request.device() == attempt.device && request.id() > attempt.seen);
        if let Some(request) = request
            && self.prompt.as_ref().is_none_or(Prompt::is_display)
        {
            attempt.seen = request.id();
            self.prompt = Some(Prompt::new(
                Request::Bluetooth(request.clone(), name.into()),
                cx,
            ));
            self.focus_pending = true;
            return;
        }
        let display = state.agent_displays.iter().rev().find(|display| {
            let device = match display {
                BluetoothAgentDisplay::PinCode { device, .. }
                | BluetoothAgentDisplay::Passkey { device, .. } => device,
            };
            *device == attempt.device && display.id() > attempt.seen
        });
        if let Some(display) = display
            && self.prompt.as_ref().is_none_or(Prompt::is_display)
        {
            attempt.seen = display.id();
            self.prompt = Some(Prompt::new(
                Request::Display(display.clone(), name.into()),
                cx,
            ));
            self.focus_pending = true;
        }
    }

    pub(in crate::ui::control_center) fn bluetooth_page(
        &mut self,
        scroller: Stateful<Div>,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut content = scroller.flex().flex_col().gap_2();
        let Some(state) = self.bluetooth.get(cx) else {
            return content.child(empty("Bluetooth を取得中…"));
        };
        let discovery = cx
            .try_global::<ActiveDiscovery>()
            .map(|scan| scan.0.clone());
        // A reopened panel can first see a snapshot published while it was unmounted.
        if active
            && let Some(scan) = discovery
                .as_ref()
                .filter(|scan| scan.adapter_unavailable(&state))
        {
            let scan = scan.clone();
            cx.defer(move |_| scan.end());
        }
        if state.adapters.is_empty() {
            return content.child(empty("Bluetooth アダプターがありません"));
        }
        let attempt = self.bluetooth_control.bluetooth_attempt.as_ref();
        let enabled = active && !self.bluetooth_control.device_actions_pending();
        for adapter in &state.adapters {
            let name = adapter.name.as_deref().unwrap_or("Bluetooth").to_owned();
            let power = if adapter.powered {
                "オフにする"
            } else {
                "オンにする"
            };
            let owns_scan = self
                .bluetooth_control
                .discovery
                .as_ref()
                .is_some_and(|owner| owner.0.adapter == adapter.path);
            let scan = discovery
                .as_ref()
                .filter(|scan| scan.adapter == adapter.path);
            let retry = scan.is_some_and(|scan| scan.needs_retry());
            let stopping = !retry && scan.is_some_and(|scan| !owns_scan || scan.is_stopping());
            let scan_label = if retry {
                "停止を再試行"
            } else if stopping {
                "検索を停止中…"
            } else if owns_scan {
                "検索を停止"
            } else {
                "機器を検索"
            };
            let path = adapter.path.clone();
            let scan_path = path.clone();
            let powered = adapter.powered;
            content = content.child(
                module().flex_shrink_0().child(
                    row()
                        .gap_2()
                        .child(
                            column()
                                .flex_1()
                                .child(div().truncate().font_weight(FontWeight::BOLD).child(name))
                                .child(caption(if retry {
                                    "検索を停止できませんでした"
                                } else if owns_scan && !stopping {
                                    "検索中…"
                                } else if powered {
                                    "オン"
                                } else {
                                    "オフ"
                                })),
                        )
                        .when(powered && (discovery.is_none() || scan.is_some()), |row| {
                            row.child(
                                action(
                                    cx,
                                    enabled && !stopping,
                                    ElementId::Name(format!("scan-bluetooth-{scan_path}").into()),
                                    scan_label,
                                    move |panel, _, cx| {
                                        panel.toggle_discovery(&scan_path, cx);
                                    },
                                )
                                .child(scan_label),
                            )
                        })
                        .child(
                            action(
                                cx,
                                enabled,
                                ElementId::Name(format!("power-bluetooth-{path}").into()),
                                power,
                                move |panel, _, cx| {
                                    if let Some(state) = panel.bluetooth.get(cx)
                                        && let Some(adapter) = state
                                            .adapters
                                            .iter()
                                            .find(|adapter| adapter.path == path)
                                    {
                                        panel.dispatch(
                                            state.set_powered(path.as_str(), !adapter.powered),
                                            "Bluetooth のオン・オフを切り替えられません",
                                            cx,
                                        );
                                    }
                                },
                            )
                            .child(power),
                        ),
                ),
            );
        }
        let mut devices: Vec<_> = state
            .devices
            .iter()
            .filter(|device| powered_adapter(&state, device).is_some())
            .collect();
        devices.sort_by_key(|device| (!device.connected, !device.paired, bluetooth_name(device)));
        if devices.is_empty() {
            return content.child(empty(
                if state.adapters.iter().any(|adapter| adapter.powered) {
                    "機器が見つかりません。「機器を検索」をお試しください"
                } else {
                    "Bluetooth をオンにすると機器が表示されます"
                },
            ));
        }
        let mut overlay = None;
        for (index, device) in devices.into_iter().enumerate() {
            let path = device.path.clone();
            let trigger_path = path.clone();
            let name = bluetooth_name(device).to_owned();
            let battery = if device.connected {
                state.battery_percentage(&path)
            } else {
                None
            };
            let status = if attempt.is_some_and(|attempt| attempt.device == path) {
                Some("接続中…")
            } else if self.bluetooth_control.device_command.as_deref() == Some(path.as_str()) {
                Some("処理中…")
            } else {
                device.connected.then_some("接続済み")
            };
            let description = status.map(|status| {
                battery.map_or_else(
                    || status.into(),
                    |percentage| format!("{status}。バッテリー残量 {percentage}%"),
                )
            });
            let open_menu = self
                .bluetooth_control
                .menu
                .as_ref()
                .filter(|menu| enabled && menu.path == path);
            // The overlay paints after all rows; give its buttons the trigger's tab position.
            let tab_index = index as isize + 1;
            let anchor = open_menu.map(|_| Rc::new(Cell::new(Bounds::default())));
            let device_row = column()
                .id(ElementId::Name(format!("bluetooth-device-{path}").into()))
                .flex_shrink_0()
                .rounded_lg()
                .bg(rgba(0x35354f91))
                .child(
                    row()
                        .min_h(px(44.))
                        .gap_2()
                        .pl_2()
                        .pr_1()
                        .child(
                            bluetooth_device_icon(state.device_icon(&path))
                                .render(if device.connected { SECONDARY } else { MUTED }, 20.),
                        )
                        .child(
                            column()
                                .flex_1()
                                .child(div().truncate().child(name.clone()))
                                .children(status.map(caption)),
                        )
                        .when_some(battery, |line, percentage| {
                            line.child(
                                row()
                                    .gap_1()
                                    .flex_shrink_0()
                                    .child(battery_icon(percentage).render(MUTED, 14.))
                                    .child(caption(format!("{percentage}%"))),
                            )
                        })
                        .child(
                            action(
                                cx,
                                enabled,
                                "device-menu",
                                format!("{name} の操作"),
                                move |panel, window, cx| {
                                    panel.toggle_device_menu(&trigger_path, window, cx);
                                },
                            )
                            .tab_index(tab_index)
                            .tab_stop(enabled)
                            .when_some(description, |button, text| button.aria_description(text))
                            .aria_expanded(open_menu.is_some())
                            .flex_shrink_0()
                            .size(px(36.))
                            .p_0()
                            .when(!enabled, |button| button.opacity(0.45))
                            .when(open_menu.is_some(), |button| button.bg(rgba(0xffffff16)))
                            .child(
                                Icon::More
                                    .render(if open_menu.is_some() { PRIMARY } else { MUTED }, 20.),
                            )
                            .when_some(anchor.clone(), |button, anchor| {
                                button.child(device_menu_anchor(anchor))
                            }),
                        ),
                );
            if let Some((menu, anchor)) = open_menu.zip(anchor) {
                let panel = cx.entity().downgrade();
                let menu_id = menu.id;
                overlay = Some(device_menu_overlay(
                    anchor,
                    device_menu(cx, device, menu.cancel_focus.as_ref(), tab_index),
                    menu.cancel_focus.is_some(),
                    move |cx| {
                        let _ = panel.update(cx, |panel, cx| {
                            if panel
                                .bluetooth_control
                                .menu
                                .as_ref()
                                .is_some_and(|menu| menu.id == menu_id)
                            {
                                panel.bluetooth_control.menu = None;
                                cx.notify();
                            }
                        });
                    },
                ));
            }
            content = content.child(device_row);
        }
        content.children(overlay)
    }

    fn toggle_discovery(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(scan) = cx.try_global::<ActiveDiscovery>() {
            let owns_scan = self
                .bluetooth_control
                .discovery
                .as_ref()
                .is_some_and(|owner| Rc::ptr_eq(&owner.0, &scan.0));
            if scan.0.adapter == path && (owns_scan || scan.0.needs_retry()) {
                scan.0.request_stop(None);
                self.error = None;
                cx.notify();
            }
            return;
        }
        let Some(state) = self.bluetooth.get(cx) else {
            return;
        };
        let Ok(start) = state.start_discovery(path) else {
            self.show_error("機器を検索できません", cx);
            return;
        };
        self.error = None;
        let discovery = Rc::new(Discovery::new(path.into()));
        cx.set_global(ActiveDiscovery(discovery.clone()));
        self.bluetooth_control.discovery = Some(DiscoveryOwner(discovery.clone()));
        let executor = cx.background_executor().clone();
        cx.spawn(async move |panel, cx| {
            let error = discovery
                .run(
                    start,
                    || state.stop_discovery(discovery.adapter.as_str()),
                    |wait| executor.timer(wait),
                    || cx.refresh(),
                )
                .await;
            cx.update(|cx| {
                ActiveDiscovery::clear(&discovery, cx);
                let _ = panel.update(cx, |panel, cx| {
                    if panel
                        .bluetooth_control
                        .discovery
                        .as_ref()
                        .is_some_and(|owner| Rc::ptr_eq(&owner.0, &discovery))
                    {
                        panel.bluetooth_control.discovery = None;
                        if let Some(error) = error {
                            panel.error = Some(error);
                        }
                        cx.notify();
                    }
                });
            });
        })
        .detach();
        cx.notify();
    }
}

fn powered_adapter<'a>(state: &BluetoothState, device: &'a BluetoothDevice) -> Option<&'a str> {
    let path = device.adapter.as_deref()?;
    state
        .adapters
        .iter()
        .any(|adapter| adapter.powered && adapter.path == path)
        .then_some(path)
}

pub(super) fn current_device<'a>(
    state: &'a BluetoothState,
    path: &str,
) -> Option<(&'a BluetoothDevice, &'a str)> {
    let device = state.devices.iter().find(|device| device.path == path)?;
    Some((device, powered_adapter(state, device)?))
}

fn bluetooth_device_icon(icon_name: Option<&str>) -> Icon {
    match icon_name {
        Some("audio-headphones") => Icon::Headphones,
        Some("audio-headset") => Icon::Headset,
        Some("audio-card") => Icon::Speaker,
        Some("input-keyboard") => Icon::Keyboard,
        Some("input-mouse") => Icon::Mouse,
        Some("input-gaming") => Icon::Gamepad,
        Some("input-tablet") => Icon::Tablet,
        Some("phone") => Icon::Phone,
        Some("computer" | "video-display") => Icon::Monitor,
        _ => Icon::BluetoothOn,
    }
}

fn battery_icon(percentage: u8) -> Icon {
    match percentage {
        75.. => Icon::BatteryHigh,
        50.. => Icon::BatteryMedium,
        25.. => Icon::BatteryLow,
        _ => Icon::BatteryVeryLow,
    }
}

pub(super) fn bluetooth_name(device: &BluetoothDevice) -> &str {
    device
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(device.address.as_deref())
        .unwrap_or("名前のない機器")
}
pub(in crate::ui::control_center) fn bluetooth_summary(
    state: Option<&BluetoothState>,
) -> (String, Icon, u32) {
    let Some(state) = state else {
        return ("取得中…".into(), Icon::BluetoothOff, MUTED);
    };
    if state.adapters.is_empty() {
        return ("利用できません".into(), Icon::BluetoothOff, MUTED);
    }
    if !state.adapters.iter().any(|adapter| adapter.powered) {
        return ("オフ".into(), Icon::BluetoothOff, MUTED);
    }
    let mut devices = state.devices.iter().filter(|device| device.connected);
    let name = devices.next().map_or_else(
        || "未接続".into(),
        |device| {
            let more = devices.count();
            if more == 0 {
                bluetooth_name(device).into()
            } else {
                format!("{} +{more}", bluetooth_name(device))
            }
        },
    );
    (name, Icon::BluetoothOn, SECONDARY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkss_integration::BluetoothAdapter;

    #[test]
    fn device_actions_resolve_only_the_current_device_and_its_powered_owner() {
        let mut state = BluetoothState::default();
        state.adapters = ["/org/bluez/hci0", "/org/bluez/hci1"]
            .map(|path| BluetoothAdapter {
                path: path.into(),
                address: None,
                name: None,
                powered: true,
                discoverable: false,
                discovering: false,
            })
            .to_vec();
        let path = "/org/bluez/hci1/dev_00_11_22_33_44_55";
        state.devices.push(BluetoothDevice {
            path: path.into(),
            adapter: Some(state.adapters[1].path.clone()),
            address: None,
            name: Some("Headphones".into()),
            paired: true,
            connected: true,
            trusted: false,
        });

        assert_eq!(
            current_device(&state, path),
            Some((&state.devices[0], "/org/bluez/hci1"))
        );
        assert!(current_device(&state, "/missing").is_none());
        state.adapters[1].powered = false;
        assert!(current_device(&state, path).is_none());
        state.adapters.pop();
        assert!(current_device(&state, path).is_none());
        state.devices[0].adapter = None;
        assert!(current_device(&state, path).is_none());
        state.devices[0].adapter = Some(state.adapters[0].path.clone());
        state.devices.clear();
        assert!(current_device(&state, path).is_none());
    }

    #[test]
    fn bluetooth_device_icon_uses_recognized_device_types() {
        for (name, icon) in [
            (Some("audio-headphones"), Icon::Headphones),
            (Some("audio-headset"), Icon::Headset),
            (Some("audio-card"), Icon::Speaker),
            (Some("input-keyboard"), Icon::Keyboard),
            (Some("input-mouse"), Icon::Mouse),
            (Some("input-gaming"), Icon::Gamepad),
            (Some("input-tablet"), Icon::Tablet),
            (Some("phone"), Icon::Phone),
            (Some("computer"), Icon::Monitor),
            (Some("video-display"), Icon::Monitor),
            (Some("input-keyboard-unknown"), Icon::BluetoothOn),
            (None, Icon::BluetoothOn),
        ] {
            assert_eq!(bluetooth_device_icon(name), icon, "{name:?}");
        }
    }

    #[test]
    fn battery_icon_reflects_percentage_without_indicating_charging() {
        assert_eq!(battery_icon(0), Icon::BatteryVeryLow);
        assert_eq!(battery_icon(25), Icon::BatteryLow);
        assert_eq!(battery_icon(50), Icon::BatteryMedium);
        assert_eq!(battery_icon(75), Icon::BatteryHigh);
        assert_eq!(battery_icon(100), Icon::BatteryHigh);
    }
}

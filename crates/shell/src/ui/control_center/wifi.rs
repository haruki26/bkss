use std::{collections::HashMap, sync::Arc, time::Duration};

use bkss_integration::{
    WifiAccessPoint, WifiAuthRequest, WifiDevice, WifiDeviceState, WifiSecurity, WifiState,
};
use gpui::{Context, Div, ElementId, Task, div, prelude::*, px, rgba};

use crate::ui::{
    icons::{Icon, wifi_glyph},
    shared::row,
    theme::{MUTED, SECONDARY},
};

use super::{
    auth::{Prompt, Request},
    panel::{ControlCenter, Page, action, caption, column, empty, module},
};

const WIFI_FAILED: &str = "Wi-Fi に接続できません。もう一度お試しください";

#[derive(Default)]
pub(super) struct WifiControl {
    wifi_listener: Option<Task<()>>,
    wifi_attempt: Option<WifiAttempt>,
    sequence: u64,
}

impl WifiControl {
    fn next(&mut self) -> u64 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    pub(super) fn stop_listener(&mut self) {
        self.wifi_listener = None;
    }

    pub(super) fn finish_attempt(&mut self) {
        self.wifi_attempt = None;
        self.stop_listener();
    }
}

struct WifiAttempt {
    id: u64,
    name: String,
    auth_target: WifiAuthTarget,
    target: WifiTarget,
    active_before: Option<String>,
    tracked_device: Option<String>,
    _timeout: Task<()>,
}

#[derive(Clone)]
enum WifiTarget {
    AccessPoint {
        path: String,
        device: String,
    },
    Saved {
        path: String,
        ssid: Option<Arc<[u8]>>,
    },
}

enum WifiAuthTarget {
    SavedPath(String),
    TemporaryProfileId(String),
}

impl WifiAuthTarget {
    fn accepts(&self, connection_path: &str, profile_id: Option<&str>) -> bool {
        match self {
            Self::SavedPath(path) => path == connection_path,
            Self::TemporaryProfileId(id) => Some(id.as_str()) == profile_id,
        }
    }
}

impl WifiTarget {
    // A saved profile's SSID is only a status hint; it does not identify a credential recipient.
    fn matches_active_ap(&self, ap: &WifiAccessPoint) -> bool {
        match self {
            Self::AccessPoint { path, .. } => *path == ap.path,
            Self::Saved { ssid, .. } => ssid.as_ref() == Some(&ap.ssid),
        }
    }
}

impl ControlCenter {
    fn listen_for_wifi(&mut self, state: WifiState, cx: &mut Context<Self>) {
        if self.wifi_control.wifi_listener.is_none() {
            self.wifi_control.wifi_listener = Some(cx.spawn(async move |panel, cx| {
                while let Ok((request, path, profile_id)) =
                    state.next_identified_auth_request().await
                {
                    if panel
                        .update(cx, |panel, cx| {
                            panel.receive_wifi(request, &path, profile_id.as_deref(), cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn receive_wifi(
        &mut self,
        request: WifiAuthRequest,
        connection_path: &str,
        profile_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let relevant = self
            .wifi_control
            .wifi_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.auth_target.accepts(connection_path, profile_id));
        if self.page != Page::Wifi
            || !relevant
            || !request.is_pending()
            || self
                .prompt
                .as_ref()
                .is_some_and(|prompt| !prompt.is_invalidated_wifi())
        {
            // Cancelling would report that the user rejected a prompt we never showed.
            // Unclaimed requests stay under the agent's own cancellation and deadline.
            return;
        }
        self.close_prompt(cx);
        self.prompt = Some(Prompt::new(Request::Wifi(request), cx));
        self.focus_pending = true;
        cx.notify();
    }

    fn connect_wifi(&mut self, target: &WifiTarget, name: &str, cx: &mut Context<Self>) {
        if self.wifi_control.wifi_attempt.is_some() {
            return;
        }
        let Some(state) = self.wifi.get(cx).filter(wifi_ready) else {
            self.show_error("Wi-Fi を利用できません", cx);
            return;
        };
        let operation = match target {
            WifiTarget::AccessPoint { path, .. } => state
                .operations
                .connect_tagged(path.as_str())
                .map(|(id, operation)| (WifiAuthTarget::TemporaryProfileId(id), operation)),
            WifiTarget::Saved { path, .. } => state
                .operations
                .connect_saved(path.as_str())
                .map(|operation| (WifiAuthTarget::SavedPath(path.clone()), operation)),
        };
        let Ok((auth_target, operation)) = operation else {
            self.show_error(WIFI_FAILED, cx);
            return;
        };
        self.error = None;
        let id = self.wifi_control.next();
        let timer = cx.background_executor().timer(Duration::from_secs(125));
        self.wifi_control.wifi_attempt = Some(WifiAttempt {
            id,
            name: name.to_owned(),
            auth_target,
            target: target.clone(),
            active_before: state.active_connection.clone(),
            tracked_device: None,
            _timeout: cx.spawn(async move |panel, cx| {
                timer.await;
                let _ = panel.update(cx, |panel, cx| panel.wifi_failed(id, cx));
            }),
        });
        self.listen_for_wifi(state, cx);
        cx.spawn(async move |panel, cx| {
            if operation.await.is_err() {
                let _ = panel.update(cx, |panel, cx| panel.wifi_failed(id, cx));
            }
        })
        .detach();
        cx.notify();
    }

    fn wifi_failed(&mut self, id: u64, cx: &mut Context<Self>) {
        if self
            .wifi_control
            .wifi_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.id == id)
        {
            self.wifi_control.finish_attempt();
            self.close_prompt(cx);
            self.show_error(WIFI_FAILED, cx);
        }
    }

    pub(super) fn update_wifi(&mut self, state: &WifiState, cx: &mut Context<Self>) {
        let Some(attempt) = &mut self.wifi_control.wifi_attempt else {
            return;
        };
        let id = attempt.id;
        if !wifi_ready(state) {
            self.wifi_failed(id, cx);
            return;
        }
        let connection_changed = state
            .active_connection
            .as_ref()
            .is_some_and(|path| Some(path) != attempt.active_before.as_ref());
        for device in &state.devices {
            let selected_device = match &attempt.target {
                WifiTarget::AccessPoint { device: path, .. } if *path != device.path => continue,
                WifiTarget::AccessPoint { .. } => true,
                WifiTarget::Saved { .. } => false,
            };
            let active = active_ap(device);
            let target_is_active = active.is_some_and(|ap| attempt.target.matches_active_ap(ap));
            let tracked_device = attempt.tracked_device.as_ref() == Some(&device.path);
            let unknown_saved_ap = matches!(&attempt.target, WifiTarget::Saved { ssid: None, .. })
                || matches!(&attempt.target, WifiTarget::Saved { .. }) && active.is_none();
            if self.prompt.is_none()
                && device.state == WifiDeviceState::Activated
                && (selected_device || tracked_device || connection_changed)
                && (target_is_active || unknown_saved_ap && tracked_device)
            {
                self.wifi_control.finish_attempt();
                return;
            }
            if matches!(
                device.state,
                WifiDeviceState::Preparing
                    | WifiDeviceState::Configuring
                    | WifiDeviceState::NeedAuthentication
                    | WifiDeviceState::IpConfig
                    | WifiDeviceState::IpCheck
                    | WifiDeviceState::Secondaries
            ) && (target_is_active || selected_device || state.devices.len() == 1)
            {
                attempt.tracked_device = Some(device.path.clone());
            }
            if (tracked_device || selected_device && device.state == WifiDeviceState::Failed)
                && matches!(
                    device.state,
                    WifiDeviceState::Failed
                        | WifiDeviceState::Disconnected
                        | WifiDeviceState::Unavailable
                )
            {
                self.wifi_failed(id, cx);
                return;
            }
        }
    }

    pub(super) fn wifi_page(&self, active: bool, cx: &Context<Self>) -> Div {
        let Some(state) = self.wifi.get(cx) else {
            return empty("Wi-Fi を取得中…");
        };
        if state.devices.is_empty() {
            return empty("Wi-Fi アダプターがありません");
        }
        if !state.networking_enabled {
            return empty("ネットワークが無効です");
        }
        let attempt = self.wifi_control.wifi_attempt.as_ref();
        let enabled = active && attempt.is_none();
        let radio_label = if state.radio_enabled {
            "オフにする"
        } else {
            "オンにする"
        };
        let mut content = column().gap_2().child(
            module().child(
                row()
                    .justify_between()
                    .child(caption(if state.radio_enabled {
                        "Wi-Fi オン"
                    } else {
                        "Wi-Fi オフ"
                    }))
                    .child(
                        action(cx, enabled, "wifi-radio", radio_label, |panel, _, cx| {
                            if let Some(state) = panel.wifi.get(cx) {
                                let operation = if state.radio_enabled {
                                    state.operations.disable()
                                } else {
                                    state.operations.enable()
                                };
                                panel.dispatch(
                                    operation,
                                    "Wi-Fi のオン・オフを切り替えられません",
                                    cx,
                                );
                            }
                        })
                        .child(radio_label),
                    ),
            ),
        );
        if !state.radio_enabled {
            return content.child(empty("Wi-Fi をオンにするとネットワークが表示されます"));
        }
        if let Some(attempt) = attempt {
            content = content.child(module().child(caption(format!("{} に接続中…", attempt.name))));
        }
        let networks = wifi_networks(&state.devices);
        if networks.is_empty() && state.saved_connections.is_empty() {
            return content.child(empty("利用できるネットワークがありません"));
        }
        if !networks.is_empty() {
            content = content.child(caption("検出されたネットワーク").px_1());
        }
        for (device, ap) in networks {
            let connected = device.active_access_point.as_ref() == Some(&ap.path)
                && device.state == WifiDeviceState::Activated;
            let path = device.path.clone();
            let target = WifiTarget::AccessPoint {
                path: ap.path.clone(),
                device: path.clone(),
            };
            let name = ap.display_name.clone();
            let security = match ap.security {
                WifiSecurity::Open => "保護なし",
                WifiSecurity::Unknown => "未対応",
                _ => "保護あり",
            };
            let ui_label = if connected {
                format!("{name} を切断 · {security}")
            } else {
                format!("{name} に接続 · {security}")
            };
            content = content.child(
                action(
                    cx,
                    enabled && (connected || ap.security != WifiSecurity::Unknown),
                    ElementId::Name(format!("wifi-ap-{}", ap.path).into()),
                    ui_label,
                    {
                        let name = name.clone();
                        move |panel, _, cx| {
                            if connected {
                                if let Some(state) = panel.wifi.get(cx) {
                                    panel.dispatch(
                                        state.operations.disconnect(path.as_str()),
                                        "Wi-Fi を切断できません",
                                        cx,
                                    );
                                }
                            } else {
                                panel.connect_wifi(&target, &name, cx);
                            }
                        }
                    },
                )
                .min_h(px(44.))
                .justify_start()
                .bg(rgba(0x35354f91))
                .aria_selected(connected)
                .child(
                    wifi_glyph(Some(ap.strength))
                        .render(if connected { SECONDARY } else { MUTED }, 21.),
                )
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    column()
                        .items_end()
                        .flex_shrink_0()
                        .child(caption(security))
                        .when(connected, |status| status.child(caption("接続済み · 切断"))),
                ),
            );
        }
        if !state.saved_connections.is_empty() {
            content = content.child(caption("保存済みプロファイル").px_1());
        }
        for saved in &state.saved_connections {
            let name = saved.id.clone();
            let ssid_label = saved.display_name.as_ref().filter(|ssid| **ssid != name);
            let target = WifiTarget::Saved {
                path: saved.path.clone(),
                ssid: saved.ssid.clone(),
            };
            content = content.child(
                action(
                    cx,
                    enabled,
                    ElementId::Name(format!("saved-wifi-{}", saved.path).into()),
                    format!("保存済みプロファイル {name} に接続"),
                    {
                        let name = name.clone();
                        move |panel, _, cx| panel.connect_wifi(&target, &name, cx)
                    },
                )
                .min_h(px(44.))
                .justify_start()
                .bg(rgba(0x35354f91))
                .child(Icon::Wifi1.render(MUTED, 21.))
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(name))
                        .when_some(ssid_label, |row, ssid| row.child(caption(ssid.clone()))),
                ),
            );
        }
        content
    }
}

fn active_ap(device: &WifiDevice) -> Option<&WifiAccessPoint> {
    let active = device.active_access_point.as_ref()?;
    device.access_points.iter().find(|ap| ap.path == *active)
}

pub(super) fn wifi_ready(state: &WifiState) -> bool {
    state.networking_enabled && state.radio_enabled && !state.devices.is_empty()
}

fn wifi_networks(devices: &[WifiDevice]) -> Vec<(&WifiDevice, &WifiAccessPoint)> {
    let mut by_ssid = HashMap::new();
    for device in devices {
        for ap in device.access_points.iter().filter(|ap| !ap.ssid.is_empty()) {
            let key = (ap.ssid.as_ref(), ap.security as u8);
            let score = ap_score(device, ap);
            let current = by_ssid.entry(key).or_insert((device, ap));
            if score > ap_score(current.0, current.1) {
                *current = (device, ap);
            }
        }
    }
    let mut networks: Vec<_> = by_ssid.into_values().collect();
    networks.sort_by_key(|(device, ap)| {
        (
            std::cmp::Reverse(ap_score(device, ap)),
            ap.display_name.as_str(),
            &ap.path,
        )
    });
    networks
}

fn ap_score(device: &WifiDevice, ap: &WifiAccessPoint) -> (bool, u8) {
    (
        device.active_access_point.as_ref() == Some(&ap.path),
        ap.strength,
    )
}
pub(super) fn wifi_summary(state: Option<&WifiState>) -> (String, Icon, u32) {
    let (message, active) = match state {
        None => ("取得中…", None),
        Some(state) if state.devices.is_empty() => ("利用できません", None),
        Some(state) if !wifi_ready(state) => ("オフ", None),
        Some(state) => (
            "未接続",
            state
                .devices
                .iter()
                .filter(|device| device.state == WifiDeviceState::Activated)
                .find_map(active_ap),
        ),
    };
    match active {
        Some(ap) => (
            ap.display_name.clone(),
            wifi_glyph(Some(ap.strength)),
            SECONDARY,
        ),
        None => (message.into(), Icon::WifiOff, MUTED),
    }
}
#[cfg(test)]
mod tests {
    use super::{WifiAccessPoint, WifiAuthTarget, WifiSecurity, WifiTarget, wifi_networks};
    use bkss_integration::{WifiDevice, WifiDeviceState};
    use std::sync::Arc;

    #[test]
    fn matching_ssid_is_not_a_match_for_wifi_credentials() {
        let ap = WifiAccessPoint {
            path: "/ap/1".into(),
            ssid: Arc::from(b"shared".as_slice()),
            display_name: "shared".into(),
            strength: 85,
            frequency_mhz: 2412,
            security: WifiSecurity::Wpa2,
        };
        let selected = WifiTarget::Saved {
            path: "/saved/1".into(),
            ssid: Some(ap.ssid.clone()),
        };
        assert!(selected.matches_active_ap(&ap));
        let saved = WifiAuthTarget::SavedPath("/saved/1".into());
        assert!(!saved.accepts("/saved/2", Some(&ap.display_name)));
        assert!(saved.accepts("/saved/1", None));

        let temporary = WifiAuthTarget::TemporaryProfileId("temporary-1".into());
        assert!(!temporary.accepts("/saved/1", Some(&ap.display_name)));
        assert!(!temporary.accepts("/temporary/1", Some("temporary-2")));
        assert!(!temporary.accepts("/temporary/1", None));
        assert!(temporary.accepts("/temporary/1", Some("temporary-1")));
    }

    #[test]
    fn wifi_keeps_a_connected_access_point_over_a_stronger_duplicate() {
        let ap = |path: &str, strength, security| WifiAccessPoint {
            path: path.into(),
            ssid: Arc::from(b"same".as_slice()),
            display_name: "same".into(),
            strength,
            frequency_mhz: 2412,
            security,
        };
        let devices = [WifiDevice {
            path: "device".into(),
            interface: "wifi".into(),
            state: WifiDeviceState::Activated,
            active_access_point: Some("connected".into()),
            access_points: vec![
                ap("connected", 30, WifiSecurity::Wpa2),
                ap("stronger", 99, WifiSecurity::Wpa2),
                ap("other-security", 91, WifiSecurity::Open),
            ],
        }];
        let list = wifi_networks(&devices);
        assert_eq!(
            list.iter()
                .map(|(_, ap)| ap.path.as_str())
                .collect::<Vec<_>>(),
            ["connected", "other-security"]
        );
    }
}

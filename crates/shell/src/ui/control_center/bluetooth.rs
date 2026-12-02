use std::{
    cell::{Cell, RefCell},
    future::{Future, poll_fn},
    rc::Rc,
    task::{Poll, Waker},
    time::Duration,
};

use bkss_integration::{
    BluetoothAgentDisplay, BluetoothDevice, BluetoothError, BluetoothState, DispatchError,
    Operation, OperationError,
};
use gpui::{App, Context, Div, ElementId, FontWeight, Global, div, prelude::*, px, rgba};

use crate::ui::{
    icons::Icon,
    shared::row,
    theme::{MUTED, SECONDARY},
};

use super::{
    auth::{Prompt, Request},
    panel::{ControlCenter, action, caption, column, empty, module},
};

const BLUETOOTH_FAILED: &str = "Bluetooth 機器に接続できません。もう一度お試しください";

#[derive(Default)]
pub(super) struct BluetoothControl {
    bluetooth_attempt: Option<BluetoothAttempt>,
    discovery: Option<DiscoveryOwner>,
    sequence: u64,
}

impl BluetoothControl {
    fn next(&mut self) -> u64 {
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
            // If already queued, pairing cancellation owns the one command slot.
            owner.0.release_owner(after);
        }
    }
}

struct BluetoothAttempt {
    id: u64,
    device: String,
    seen: u64,
    pairing: bool,
}

type BluetoothOperation = Operation<(), BluetoothError>;

// BlueZ discovery sessions are shared by this shell's panels on every output.
struct ActiveDiscovery(Rc<Discovery>);

impl Global for ActiveDiscovery {}

impl ActiveDiscovery {
    fn clear(discovery: &Rc<Discovery>, cx: &mut App) {
        if cx
            .try_global::<Self>()
            .is_some_and(|current| Rc::ptr_eq(&current.0, discovery))
        {
            cx.remove_global::<Self>();
            cx.refresh_windows();
        }
    }
}

struct DiscoveryOwner(Rc<Discovery>);

impl Drop for DiscoveryOwner {
    fn drop(&mut self) {
        self.0.release_owner(None);
    }
}

struct Discovery {
    adapter: String,
    started: Cell<bool>,
    release: RefCell<DiscoveryRelease>,
}

enum DiscoveryRelease {
    Held(Option<Waker>),
    Requested(Option<BluetoothOperation>),
    Retry(Option<Waker>),
    Ended,
}

impl Discovery {
    fn new(adapter: String) -> Self {
        Self {
            adapter,
            started: Cell::new(false),
            release: RefCell::new(DiscoveryRelease::Held(None)),
        }
    }

    fn is_stopping(&self) -> bool {
        matches!(*self.release.borrow(), DiscoveryRelease::Requested(_))
    }

    fn needs_retry(&self) -> bool {
        matches!(*self.release.borrow(), DiscoveryRelease::Retry(_))
    }

    fn is_ended(&self) -> bool {
        matches!(*self.release.borrow(), DiscoveryRelease::Ended)
    }

    fn release_owner(&self, after: Option<BluetoothOperation>) {
        if matches!(*self.release.borrow(), DiscoveryRelease::Held(_)) {
            self.request_stop(after);
        }
    }

    fn request_stop(&self, after: Option<BluetoothOperation>) {
        let mut release = self.release.borrow_mut();
        if let DiscoveryRelease::Held(waiter) | DiscoveryRelease::Retry(waiter) = &mut *release {
            let waiter = waiter.take();
            *release = DiscoveryRelease::Requested(after);
            drop(release);
            if let Some(waiter) = waiter {
                waiter.wake();
            }
        }
    }

    fn adapter_unavailable(&self, state: &BluetoothState) -> bool {
        // Discovering is shared by all clients; a snapshot does not identify our session.
        self.started.get()
            && !self.is_ended()
            && !state
                .adapters
                .iter()
                .any(|adapter| adapter.path == self.adapter && adapter.powered)
    }

    fn end(&self) {
        match self.release.replace(DiscoveryRelease::Ended) {
            DiscoveryRelease::Held(Some(waiter)) | DiscoveryRelease::Retry(Some(waiter)) => {
                waiter.wake()
            }
            _ => {}
        }
    }

    async fn run<T: Future<Output = ()>>(
        &self,
        start: BluetoothOperation,
        mut stop: impl FnMut() -> Result<BluetoothOperation, DispatchError>,
        mut delay: impl FnMut(Duration) -> T,
        mut retry_needed: impl FnMut(),
    ) -> Option<&'static str> {
        if start.await.is_err() {
            return Some("機器を検索できません");
        }
        self.started.set(true);
        // Do not attempt a Stop until Start has actually completed, even if the panel is gone.
        loop {
            let after = poll_fn(|cx| match &mut *self.release.borrow_mut() {
                DiscoveryRelease::Held(waiter) | DiscoveryRelease::Retry(waiter) => {
                    *waiter = Some(cx.waker().clone());
                    Poll::Pending
                }
                DiscoveryRelease::Requested(after) => Poll::Ready(Some(after.take())),
                DiscoveryRelease::Ended => Poll::Ready(None),
            })
            .await?;
            if let Some(after) = after {
                let _ = after.await;
            }
            let mut backoff = [20, 50, 100, 200, 400].into_iter();
            while !self.is_ended() {
                match stop() {
                    Ok(operation) => match operation.await {
                        Ok(())
                        | Err(
                            OperationError::Inactive
                            | OperationError::Backend(BluetoothError::Inactive),
                        ) => return None,
                        Err(OperationError::Backend(_)) => break,
                    },
                    Err(DispatchError::Busy) => {
                        let Some(wait) = backoff.next() else { break };
                        delay(Duration::from_millis(wait)).await;
                    }
                    Err(DispatchError::Inactive) => return None,
                }
            }
            if self.is_ended() {
                return None;
            }
            *self.release.borrow_mut() = DiscoveryRelease::Retry(None);
            retry_needed();
        }
    }
}

impl ControlCenter {
    fn cancel_pairing(&mut self, cx: &mut Context<Self>) -> Option<BluetoothOperation> {
        let device = self.bluetooth_control.cancel_attempt()?;
        self.bluetooth.get(cx)?.cancel_pairing(device).ok()
    }

    pub(super) fn cancel_bluetooth_attempt(&mut self, cx: &mut Context<Self>) {
        let _ = self.cancel_pairing(cx);
    }

    pub(super) fn leave_bluetooth(&mut self, cx: &mut Context<Self>) {
        let cancel_pairing = self.cancel_pairing(cx);
        self.bluetooth_control.stop_discovery(cancel_pairing);
    }

    fn connect_bluetooth(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.bluetooth_control.bluetooth_attempt.is_some() {
            return;
        }
        let Some(state) = self.bluetooth.get(cx) else {
            return;
        };
        let Some(device) = state.devices.iter().find(|device| device.path == path) else {
            self.show_error("Bluetooth 機器が見つかりません", cx);
            return;
        };
        let path = device.path.clone();
        if device.connected {
            self.dispatch(state.disconnect(path), "Bluetooth 機器を切断できません", cx);
            return;
        }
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

    pub(super) fn update_bluetooth(&mut self, state: &BluetoothState, cx: &mut Context<Self>) {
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

    pub(super) fn bluetooth_page(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let Some(state) = self.bluetooth.get(cx) else {
            return empty("Bluetooth を取得中…");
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
            return empty("Bluetooth アダプターがありません");
        }
        let attempt = self.bluetooth_control.bluetooth_attempt.as_ref();
        let enabled = active && attempt.is_none();
        let mut content = column().gap_2();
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
                module().child(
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
            .filter(|device| {
                state.adapters.iter().any(|adapter| {
                    adapter.powered && device.adapter.as_ref() == Some(&adapter.path)
                })
            })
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
        for device in devices {
            let path = device.path.clone();
            let name = bluetooth_name(device).to_owned();
            let battery = if device.connected {
                state.battery_percentage(&path)
            } else {
                None
            };
            let pending = attempt.is_some_and(|attempt| attempt.device == path);
            let status = if pending {
                "接続中…"
            } else if device.connected {
                "接続済み · 切断"
            } else if device.paired {
                "接続"
            } else {
                "ペアリング"
            };
            content = content.child(
                action(
                    cx,
                    enabled,
                    ElementId::Name(format!("bluetooth-device-{path}").into()),
                    format!("{name} · {status}"),
                    move |panel, _, cx| {
                        panel.connect_bluetooth(&path, cx);
                    },
                )
                .min_h(px(44.))
                .justify_start()
                .aria_selected(device.connected)
                .bg(rgba(0x35354f91))
                .child(
                    Icon::BluetoothOn.render(if device.connected { SECONDARY } else { MUTED }, 20.),
                )
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when_some(battery, |button, percentage| {
                    button
                        .aria_description(format!("バッテリー残量 {percentage}%"))
                        .child(
                            row()
                                .gap_1()
                                .flex_shrink_0()
                                .child(battery_icon(percentage).render(MUTED, 14.))
                                .child(caption(format!("{percentage}%"))),
                        )
                })
                .child(caption(status).flex_shrink_0()),
            );
        }
        content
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

fn battery_icon(percentage: u8) -> Icon {
    match percentage {
        75.. => Icon::BatteryHigh,
        50.. => Icon::BatteryMedium,
        25.. => Icon::BatteryLow,
        _ => Icon::BatteryVeryLow,
    }
}

fn bluetooth_name(device: &BluetoothDevice) -> &str {
    device
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(device.address.as_deref())
        .unwrap_or("名前のない機器")
}
pub(super) fn bluetooth_summary(state: Option<&BluetoothState>) -> (String, Icon, u32) {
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
    use std::sync::Arc;

    #[test]
    fn battery_icon_reflects_percentage_without_indicating_charging() {
        assert_eq!(battery_icon(0), Icon::BatteryVeryLow);
        assert_eq!(battery_icon(25), Icon::BatteryLow);
        assert_eq!(battery_icon(50), Icon::BatteryMedium);
        assert_eq!(battery_icon(75), Icon::BatteryHigh);
        assert_eq!(battery_icon(100), Icon::BatteryHigh);
    }

    #[gpui::test]
    fn closing_during_queued_discovery_waits_for_start_and_reserves_until_cleanup(
        cx: &mut gpui::TestAppContext,
    ) {
        use futures_lite::future::{block_on, poll_once};
        use std::{
            cell::Cell,
            pin::pin,
            sync::atomic::{AtomicBool, Ordering},
        };

        let scan = Rc::new(Discovery::new("/adapter".into()));
        let owner = DiscoveryOwner(scan.clone());
        cx.update(|cx| cx.set_global(ActiveDiscovery(scan.clone())));
        let started = Arc::new(AtomicBool::new(false));
        let start_gate = started.clone();
        let admitted = Arc::new(AtomicBool::new(false));
        let stop_calls = Cell::new(0);
        let mut task = pin!(scan.run(
            Box::pin(poll_fn(move |_| {
                if start_gate.load(Ordering::Relaxed) {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            })),
            || {
                let calls = stop_calls.get();
                stop_calls.set(calls + 1);
                if calls == 0 {
                    return Err(DispatchError::Busy);
                }
                let stop_gate = admitted.clone();
                Ok(Box::pin(poll_fn(move |_| {
                    if stop_gate.load(Ordering::Relaxed) {
                        Poll::Ready(Ok(()))
                    } else {
                        Poll::Pending
                    }
                })))
            },
            |_| std::future::ready(()),
            || panic!("a transient Busy should not need a manual retry"),
        ));

        drop(owner);
        block_on(async {
            assert!(poll_once(task.as_mut()).await.is_none());
            assert_eq!(
                stop_calls.get(),
                0,
                "Stop must not queue before Start replies"
            );
            assert!(cx.update(|cx| cx.has_global::<ActiveDiscovery>()));

            started.store(true, Ordering::Relaxed);
            assert!(poll_once(task.as_mut()).await.is_none());
            assert_eq!(stop_calls.get(), 2, "Stop retries admission after Busy");
            assert!(cx.update(|cx| cx.has_global::<ActiveDiscovery>()));

            admitted.store(true, Ordering::Relaxed);
            assert_eq!(poll_once(task.as_mut()).await, Some(None));
        });
        cx.update(|cx| {
            ActiveDiscovery::clear(&scan, cx);
            assert!(!cx.has_global::<ActiveDiscovery>());
            let replacement = Rc::new(Discovery::new("/adapter".into()));
            cx.set_global(ActiveDiscovery(replacement.clone()));
            ActiveDiscovery::clear(&scan, cx);
            assert!(Rc::ptr_eq(&cx.global::<ActiveDiscovery>().0, &replacement));
        });
    }

    #[gpui::test]
    fn failed_discovery_cleanup_keeps_ownership_until_an_explicit_retry(
        cx: &mut gpui::TestAppContext,
    ) {
        use futures_lite::future::{block_on, poll_once};
        use std::{future::ready, pin::pin};

        for busy in [false, true] {
            let discovery = Rc::new(Discovery::new("/adapter".into()));
            let owner = DiscoveryOwner(discovery.clone());
            cx.update(|cx| cx.set_global(ActiveDiscovery(discovery.clone())));
            let stop_calls = Cell::new(0);
            let retry_needed = Cell::new(0);
            let can_stop = Cell::new(false);
            let mut task = pin!(discovery.run(
                Box::pin(ready(Ok(()))),
                || {
                    stop_calls.set(stop_calls.get() + 1);
                    if can_stop.get() {
                        Ok(Box::pin(ready(Ok(()))))
                    } else if busy {
                        Err(DispatchError::Busy)
                    } else {
                        Ok(Box::pin(ready(Err(OperationError::Backend(
                            BluetoothError::Bus {
                                operation: "test stop",
                                source: Box::new(zbus::Error::Failure("test stop failed".into())),
                            },
                        )))))
                    }
                },
                |_| ready(()),
                || retry_needed.set(retry_needed.get() + 1),
            ));
            discovery.request_stop(None);
            block_on(async {
                assert!(poll_once(task.as_mut()).await.is_none());
                assert_eq!(retry_needed.get(), 1);
                let failed_calls = if busy { 6 } else { 1 };
                assert_eq!(stop_calls.get(), failed_calls);

                drop(owner);
                assert!(poll_once(task.as_mut()).await.is_none());
                assert_eq!(
                    stop_calls.get(),
                    failed_calls,
                    "closing does not spin on failure"
                );
                let reopened = cx.update(|cx| cx.global::<ActiveDiscovery>().0.clone());
                assert!(Rc::ptr_eq(&reopened, &discovery));
                assert!(reopened.needs_retry());

                can_stop.set(true);
                reopened.request_stop(None);
                assert_eq!(poll_once(task.as_mut()).await, Some(None));
                assert_eq!(stop_calls.get(), failed_calls + 1);
            });
            cx.update(|cx| {
                ActiveDiscovery::clear(&discovery, cx);
                assert!(!cx.has_global::<ActiveDiscovery>());
            });
        }
    }
}

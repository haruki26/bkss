use std::{
    future::Future,
    rc::Rc,
    time::{Duration, Instant},
};

use bkss_core::{RuntimeHandle, ShellError, SourceState};
use bkss_integration::{AudioDeviceState, AudioState, BacklightState, BluetoothState, WifiState};
use bkss_ui::effects::{GlassState, MountedGlassDecoration};
use gpui::{
    App, Context, DisplayId, Div, Entity, FocusHandle, FontWeight, IntoElement, Stateful,
    WeakEntity, Window, div, prelude::*, px, rgb, rgba,
};

use crate::ui::{
    desktop::{Desktop, Panel, PanelLifetime},
    icons::{self, Icon},
    live::Live,
    shared::{button, button_with_hover, row},
    theme::{ACCENT, BLUE, DANGER, FONT, MUTED, PRIMARY, SECONDARY, TEXT},
};

use super::{
    auth::Prompt,
    bluetooth::{BluetoothControl, bluetooth_summary},
    slider::{LevelSlider, LevelTarget},
    wifi::{WifiControl, wifi_ready, wifi_summary},
    wireless_card::wireless_card,
};

pub(crate) const CONTROL_WIDTH: f32 = 396.;
pub(crate) const CONTROL_HEIGHT: f32 = 420.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Overview,
    Wifi,
    Bluetooth,
    Audio(AudioDirection),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioDirection {
    Output,
    Input,
}

impl AudioDirection {
    fn default_device(self, state: &AudioState) -> Option<&AudioDeviceState> {
        match self {
            Self::Output => state.default_sink.as_ref(),
            Self::Input => state.default_source.as_ref(),
        }
    }
}

pub(crate) struct ControlCenter {
    desktop: Rc<Desktop>,
    display: DisplayId,
    glass: MountedGlassDecoration,
    focus: FocusHandle,
    pub(super) focus_pending: bool,
    pub(super) page: Page,
    motion: Option<(Page, Instant)>,
    pub(super) error: Option<&'static str>,
    pub(super) wifi: Live<WifiState>,
    pub(super) bluetooth: Live<BluetoothState>,
    backlight: Live<BacklightState>,
    audio: Live<AudioState>,
    brightness: LevelSlider,
    speaker_volume: LevelSlider,
    mic_volume: LevelSlider,
    pub(super) wifi_control: WifiControl,
    pub(super) bluetooth_control: BluetoothControl,
    bluetooth_pending_power: Option<bool>,
    pub(super) prompt: Option<Prompt>,
    _lifetime: PanelLifetime,
}

impl ControlCenter {
    pub(crate) fn mount(
        desktop: Rc<Desktop>,
        display: DisplayId,
        runtime: &RuntimeHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, ShellError> {
        let wifi = runtime.mount(&desktop.services.wifi, cx)?;
        let bluetooth = runtime.mount(&desktop.services.bluetooth, cx)?;
        let backlight = runtime.mount(&desktop.services.backlight, cx)?;
        let audio = runtime.mount(&desktop.services.audio, cx)?;
        Ok(cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Self {
                display,
                focus,
                focus_pending: false,
                page: Page::Overview,
                motion: None,
                error: None,
                glass: MountedGlassDecoration::new(desktop.panel_style.clone(), cx),
                wifi: Live::observe(wifi, cx, |panel: &mut Self, state, cx| {
                    if let SourceState::Ready(state) = state {
                        panel.update_wifi(state, cx);
                    }
                }),
                bluetooth: Live::observe(bluetooth, cx, |panel: &mut Self, state, cx| {
                    panel.update_bluetooth(state, cx);
                }),
                backlight: Live::new(backlight, cx),
                audio: Live::new(audio, cx),
                brightness: LevelSlider::new(cx),
                speaker_volume: LevelSlider::new(cx),
                mic_volume: LevelSlider::new(cx),
                wifi_control: WifiControl::default(),
                bluetooth_control: BluetoothControl::default(),
                bluetooth_pending_power: None,
                prompt: None,
                _lifetime: desktop.lifetime(Panel::ControlCenter, display),
                desktop,
            }
        }))
    }

    pub(crate) fn prepare_close(&mut self, cx: &mut Context<Self>) {
        self.leave_wireless(cx);
        self.wifi_control.stop_listener();
        self.brightness.reset();
        self.speaker_volume.reset();
        self.mic_volume.reset();
        self.motion = None;
        self.error = None;
        self.focus_pending = false;
        cx.notify();
    }

    pub(crate) fn prepare_open(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Overview;
        self.motion = None;
        self.focus_pending = true;
        cx.notify();
    }

    pub(super) fn navigate(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        self.leave_wireless(cx);
        self.brightness.reset();
        self.speaker_volume.reset();
        self.mic_volume.reset();
        self.motion = Some((self.page, Instant::now()));
        self.page = page;
        self.error = None;
        self.focus_pending = true;
        cx.notify();
    }

    pub(super) fn show_error(&mut self, message: &'static str, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }

    pub(super) fn interaction_active(&self) -> bool {
        self.prompt.is_none() && self.desktop.is_open(Panel::ControlCenter, self.display)
    }

    pub(super) fn dispatch<F, E, D>(
        &mut self,
        operation: Result<F, D>,
        failure: &'static str,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<(), E>> + 'static,
    {
        self.error = None;
        cx.notify();
        match operation {
            Err(_) => self.show_error(failure, cx),
            Ok(operation) => {
                cx.spawn(async move |panel, cx| {
                    if operation.await.is_err() {
                        let _ = panel.update(cx, |panel, cx| panel.show_error(failure, cx));
                    }
                })
                .detach();
            }
        }
    }

    fn quick_wifi_off(&mut self, cx: &mut Context<Self>) {
        if self.page == Page::Overview
            && self.interaction_active()
            && let Some(state) = self.wifi.get(cx).filter(wifi_ready)
        {
            self.dispatch(state.operations.disable(), "Wi-Fi をオフにできません", cx);
        }
    }

    fn quick_bluetooth_toggle(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Overview
            || !self.interaction_active()
            || self.bluetooth_pending_power.is_some()
        {
            return;
        }
        let Some(state) = self.bluetooth.get(cx) else {
            return;
        };
        let Some(powered) = bluetooth_power_target(&state) else {
            return;
        };
        self.bluetooth_pending_power = Some(powered);
        self.error = None;
        cx.notify();
        cx.spawn(async move |panel, cx| {
            let success = set_adapter_power(&state, powered, async |path, powered| {
                match state.set_powered(path, powered) {
                    Ok(operation) => operation.await.is_ok(),
                    Err(_) => false,
                }
            })
            .await;
            let _ = panel.update(cx, |panel, cx| {
                panel.bluetooth_pending_power = None;
                if !success && panel.interaction_active() {
                    panel.show_error(
                        if powered {
                            "Bluetooth をオンにできません"
                        } else {
                            "Bluetooth をオフにできません"
                        },
                        cx,
                    );
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn leave_wireless(&mut self, cx: &mut Context<Self>) {
        self.close_prompt(cx);
        self.wifi_control.finish_attempt();
        self.leave_bluetooth(cx);
    }

    pub(super) fn dismiss_prompt(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(page) = self.close_prompt(cx) else {
            return false;
        };
        match page {
            Page::Wifi => self.wifi_control.finish_attempt(),
            Page::Bluetooth => self.cancel_bluetooth_attempt(cx),
            _ => {}
        }
        cx.notify();
        true
    }

    fn render_page(
        &mut self,
        page: Page,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let title = match page {
            Page::Overview => "コントロール",
            Page::Wifi => "Wi-Fi",
            Page::Bluetooth => "Bluetooth",
            Page::Audio(AudioDirection::Output) => "音声出力",
            Page::Audio(AudioDirection::Input) => "入力機器",
        };
        let back = (page != Page::Overview).then(|| {
            action(cx, active, "back", "戻る", |panel, _, cx| {
                panel.navigate(Page::Overview, cx);
            })
        });
        let desktop = self.desktop.clone();
        let display = self.display;
        // Closing updates this entity during cleanup, so dispatch from the App directly.
        let header = page_header(title, back, active, move |cx| {
            desktop.close(Panel::ControlCenter, display, cx);
        });
        let scroller = div()
            .id("page-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let content = match page {
            Page::Overview => scroller.child(self.overview(active, window, cx)),
            Page::Wifi => scroller.child(self.wifi_page(active, cx)),
            Page::Bluetooth => self.bluetooth_page(scroller, active, cx),
            Page::Audio(direction) => scroller.child(self.audio_page(direction, active, cx)),
        };
        div()
            .id(match page {
                Page::Overview => "overview-page",
                Page::Wifi => "wifi-page",
                Page::Bluetooth => "bluetooth-page",
                Page::Audio(AudioDirection::Output) => "sound-page",
                Page::Audio(AudioDirection::Input) => "sound-input-page",
            })
            .size_full()
            .absolute()
            .top_0()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(header)
            .when_some(self.error.filter(|_| page == self.page), |page, error| {
                page.child(
                    row()
                        .gap_2()
                        .px_2()
                        .rounded_lg()
                        .bg(rgba(0xf38ba824))
                        .text_color(rgb(DANGER))
                        .child(div().flex_1().min_w_0().child(error))
                        .child(
                            action(
                                cx,
                                active,
                                "dismiss-control-error",
                                "エラーを閉じる",
                                |panel, _, cx| {
                                    panel.error = None;
                                    cx.notify();
                                },
                            )
                            .child(Icon::Close.render(DANGER, 14.)),
                        ),
                )
            })
            .child(content)
    }

    fn overview(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let wifi = self.wifi.get(cx);
        let bluetooth = self.bluetooth.get(cx);
        let backlight = self.backlight.get(cx);
        let audio = self.audio.get(cx);
        let sink = audio.as_ref().and_then(|state| state.default_sink.as_ref());
        let source = audio
            .as_ref()
            .and_then(|state| state.default_source.as_ref());
        let display_brightness = backlight
            .as_ref()
            .and_then(|state| state.devices.iter().find(|device| device.maximum > 0));
        let brightness_level = display_brightness
            .map(|device| (device.brightness as f64 / device.maximum as f64) as f32);
        let speaker_volume = sink.and_then(device_volume);
        let mic_volume = source.and_then(device_volume);
        let (mut bluetooth_status, bluetooth_icon, bluetooth_color) =
            bluetooth_summary(bluetooth.as_ref());
        if let Some(powered) = self.bluetooth_pending_power {
            bluetooth_status = if powered {
                "オンに切替中…"
            } else {
                "オフに切替中…"
            }
            .into();
        }
        let bluetooth_target = bluetooth
            .as_ref()
            .and_then(bluetooth_power_target)
            .filter(|_| self.bluetooth_pending_power.is_none());
        let panel = cx.entity().downgrade();
        let open_details = |page| {
            action_handler(panel.clone(), active, move |panel, _, cx| {
                if panel.page == Page::Overview && panel.interaction_active() {
                    panel.navigate(page, cx);
                }
            })
        };
        let cards = row()
            .gap(px(8.))
            .child(wireless_card(
                "Wi-Fi",
                wifi_summary(wifi.as_ref()),
                (
                    wifi.as_ref().is_some_and(wifi_ready).then_some(false),
                    action_handler(panel.clone(), active, |panel, _, cx| {
                        panel.quick_wifi_off(cx);
                    }),
                ),
                active,
                open_details(Page::Wifi),
                window,
                cx,
            ))
            .child(wireless_card(
                "Bluetooth",
                (bluetooth_status, bluetooth_icon, bluetooth_color),
                (
                    bluetooth_target,
                    action_handler(panel.clone(), active, |panel, _, cx| {
                        panel.quick_bluetooth_toggle(cx);
                    }),
                ),
                active,
                open_details(Page::Bluetooth),
                window,
                cx,
            ));
        let muted = sink.is_some_and(|device| device.muted);
        let mic_muted = source.is_some_and(|device| device.muted);
        let audio_name = sink.map_or("出力機器がありません", |device| {
            display_name(&device.description, &device.name)
        });
        let mic_name = source.map_or("入力機器がありません", |device| {
            display_name(&device.description, &device.name)
        });
        let speaker_icon = icons::volume_glyph(speaker_volume.unwrap_or_default(), muted);
        let mic_icon = if mic_muted { Icon::MicOff } else { Icon::MicOn };
        column()
            .gap(px(8.))
            .child(cards)
            .child(
                module().child(
                    row()
                        .gap_2()
                        .child(disc(
                            Icon::Sun,
                            if brightness_level.is_some() {
                                ACCENT
                            } else {
                                MUTED
                            },
                            brightness_level.is_some(),
                        ))
                        .child(div().flex_1().min_w_0().child(
                            self.brightness.element(
                                "明るさ",
                                brightness_level,
                                active,
                                ACCENT,
                                display_brightness.zip(backlight.as_ref()).map(
                                    |(device, state)| {
                                        LevelTarget::Brightness(state.clone(), device.clone())
                                    },
                                ),
                                cx,
                            ),
                        )),
                ),
            )
            .child(
                module()
                    .gap_1()
                    .child(
                        row()
                            .gap_2()
                            .when_else(
                                sink.is_some(),
                                |row| {
                                    row.child(mute_disc(
                                        action(
                                            cx,
                                            active,
                                            "speaker-mute",
                                            "スピーカーのミュート",
                                            |panel, _, cx| {
                                                if let Some(state) = panel.audio.get(cx)
                                                    && let Some(sink) = state.default_sink
                                                {
                                                    panel.dispatch(
                                                        state.control.set_output_muted(!sink.muted),
                                                        "スピーカーのミュートを切り替えられません",
                                                        cx,
                                                    );
                                                }
                                            },
                                        ),
                                        speaker_icon,
                                        BLUE,
                                        muted,
                                    ))
                                },
                                |row| row.child(disc(speaker_icon, MUTED, false)),
                            )
                            .child(div().flex_1().min_w_0().child(
                                self.speaker_volume.element(
                                    "スピーカー",
                                    speaker_volume,
                                    active,
                                    BLUE,
                                    audio.as_ref().map(|audio| {
                                        LevelTarget::OutputVolume(audio.control.clone())
                                    }),
                                    cx,
                                ),
                            )),
                    )
                    .child(audio_picker(AudioDirection::Output, audio_name, active, cx)),
            )
            .child(
                module()
                    .gap_1()
                    .child(
                        row()
                            .when_else(
                                source.is_some(),
                                |row| {
                                    row.child(mute_disc(
                                        action(
                                            cx,
                                            active,
                                            "mic-mute",
                                            "マイクのミュート",
                                            |panel, _, cx| {
                                                if let Some(state) = panel.audio.get(cx)
                                                    && let Some(source) = state.default_source
                                                {
                                                    panel.dispatch(
                                                        state
                                                            .control
                                                            .set_input_muted(!source.muted),
                                                        "マイクのミュートを切り替えられません",
                                                        cx,
                                                    );
                                                }
                                            },
                                        ),
                                        mic_icon,
                                        SECONDARY,
                                        mic_muted,
                                    ))
                                },
                                |row| row.child(disc(mic_icon, MUTED, false)),
                            )
                            .child(div().flex_1().min_w_0().child(
                                self.mic_volume.element(
                                    "マイク",
                                    mic_volume,
                                    active,
                                    SECONDARY,
                                    audio.as_ref().map(|audio| {
                                        LevelTarget::InputVolume(audio.control.clone())
                                    }),
                                    cx,
                                ),
                            )),
                    )
                    .child(audio_picker(AudioDirection::Input, mic_name, active, cx)),
            )
    }

    fn audio_page(&self, direction: AudioDirection, active: bool, cx: &mut Context<Self>) -> Div {
        let Some(state) = self.audio.get(cx) else {
            return empty(match direction {
                AudioDirection::Output => "音声出力を取得中…",
                AudioDirection::Input => "入力機器を取得中…",
            });
        };
        let (devices, kind, icon, empty_message) = match direction {
            AudioDirection::Output => (
                &state.available_sinks,
                "output",
                Icon::VolumeLow,
                "出力機器がありません",
            ),
            AudioDirection::Input => (
                &state.available_sources,
                "input",
                Icon::MicOn,
                "入力機器がありません",
            ),
        };
        if devices.is_empty() {
            return empty(empty_message);
        }
        let default = direction
            .default_device(&state)
            .map(|device| device.name.as_str());
        column().gap_1().children(devices.iter().map(|device| {
            let name = device.name.clone();
            let selected = default == Some(name.as_str());
            let title = display_name(&device.description, &name).to_owned();
            action(
                cx,
                active,
                gpui::ElementId::Name(format!("{kind}-{name}").into()),
                title.clone(),
                move |panel, _, cx| {
                    if let Some(state) = panel.audio.get(cx)
                        && direction
                            .default_device(&state)
                            .is_none_or(|device| device.name != name)
                    {
                        let (operation, failure) = match direction {
                            AudioDirection::Output => (
                                state.control.set_default_sink(name.as_str()),
                                "音声出力を切り替えられません",
                            ),
                            AudioDirection::Input => (
                                state.control.set_default_source(name.as_str()),
                                "入力機器を切り替えられません",
                            ),
                        };
                        panel.dispatch(operation, failure, cx);
                    }
                },
            )
            .min_h(px(46.))
            .justify_start()
            .bg(if selected {
                rgba(0x89b4fa28)
            } else {
                rgba(0x35354f91)
            })
            .aria_selected(selected)
            .child(icon.render(if selected { BLUE } else { MUTED }, 19.))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when(selected, |el| el.child(caption("使用中").flex_shrink_0()))
        }))
    }
}

impl Render for ControlCenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_pending {
            self.focus_pending = false;
            if let Some(prompt) = &self.prompt {
                prompt.focus(window, cx);
            } else {
                window.focus(&self.focus, cx);
            }
        }
        let width = window.viewport_size().width;
        let active = self.interaction_active();
        let mut clipped = div()
            .size_full()
            .relative()
            .rounded(px(22.))
            .overflow_hidden();
        let progress = self.motion.and_then(|(previous, started)| {
            let fraction =
                started.elapsed().as_secs_f32() / Duration::from_millis(180).as_secs_f32();
            (!cx.reduce_motion() && fraction < 1.)
                .then_some((previous, 1. - (1. - fraction).powi(3)))
        });
        let mut offset = px(0.);
        if let Some((previous, fraction)) = progress {
            let direction = if self.page == Page::Overview { -1. } else { 1. };
            offset = width * (direction * (1. - fraction));
            clipped = clipped.child(
                self.render_page(previous, false, window, cx)
                    .left(width * (-direction * fraction)),
            );
            window.request_animation_frame();
        } else {
            self.motion = None;
        }
        clipped = clipped
            .child(self.render_page(self.page, active, window, cx).left(offset))
            .children(self.prompt.as_ref().map(|prompt| prompt.render(cx)));

        let desktop = self.desktop.clone();
        let display = self.display;
        let view = cx.entity().downgrade();
        div()
            .id("control-center-root")
            .w(width)
            .h(window.viewport_size().height)
            .font_family(FONT)
            .text_color(rgb(TEXT))
            .text_size(px(12.))
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(
                move |event, window, cx| match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        let dismissed = view.upgrade().is_some_and(|panel| {
                            panel.update(cx, |panel, cx| {
                                panel.dismiss_prompt(cx) || panel.dismiss_bluetooth_menu(window, cx)
                            })
                        });
                        if !dismissed {
                            desktop.close(Panel::ControlCenter, display, cx);
                        }
                    }
                    "tab" => {
                        cx.stop_propagation();
                        if event.keystroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                    }
                    _ => {}
                },
            )
            .child(
                self.glass
                    .element(GlassState::default(), cx)
                    .size_full()
                    .child(clipped),
            )
    }
}

pub(super) fn bluetooth_power_target(state: &BluetoothState) -> Option<bool> {
    (!state.adapters.is_empty()).then(|| !state.adapters.iter().any(|adapter| adapter.powered))
}

async fn set_adapter_power(
    state: &BluetoothState,
    powered: bool,
    mut set_powered: impl AsyncFnMut(&str, bool) -> bool,
) -> bool {
    let mut success = true;
    // BlueZ's command queue is bounded; await each result before submitting the next.
    for adapter in state
        .adapters
        .iter()
        .filter(|adapter| adapter.powered != powered)
    {
        success &= set_powered(adapter.path.as_str(), powered).await;
    }
    success
}

fn device_volume(device: &AudioDeviceState) -> Option<f32> {
    let channels = &device.volume;
    (!channels.is_empty()).then(|| channels.iter().sum::<f32>() / channels.len() as f32)
}

fn audio_picker(
    direction: AudioDirection,
    device_name: &str,
    active: bool,
    cx: &Context<ControlCenter>,
) -> Stateful<Div> {
    let (id, label) = match direction {
        AudioDirection::Output => ("sound-output", "音声出力を選ぶ"),
        AudioDirection::Input => ("sound-input", "入力機器を選ぶ"),
    };
    let device_name: gpui::SharedString = device_name.to_owned().into();
    action_state(
        button_with_hover(
            id,
            label,
            action_handler(cx.entity().downgrade(), active, move |panel, _, cx| {
                panel.navigate(Page::Audio(direction), cx);
            }),
            |style| style.bg(rgba(0x0c0d1894)),
        ),
        active,
    )
    .min_w_0()
    .w_full()
    .justify_start()
    .px_2()
    .bg(rgba(0xffffff16))
    .aria_description(device_name.clone())
    .child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(rgb(MUTED))
            .child(device_name),
    )
    .child(Icon::Right.render(MUTED, 14.))
}

fn page_header(
    title: &'static str,
    back: Option<Stateful<Div>>,
    active: bool,
    close: impl Fn(&mut App) + 'static,
) -> Div {
    row()
        .flex_shrink_0()
        .min_h(px(30.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(18.))
                .font_weight(FontWeight::BOLD)
                .child(title),
        )
        .children(back.map(|back| {
            back.flex_shrink_0()
                .px_1()
                .gap_1()
                .child(Icon::Left.render(PRIMARY, 16.))
                .child("戻る")
        }))
        .child(
            action_state(
                button(
                    "close-control-center",
                    "コントロールを閉じる",
                    move |_, cx| {
                        if active {
                            close(cx);
                        }
                    },
                ),
                active,
            )
            .flex_shrink_0()
            .size(px(28.))
            .p_0()
            .child(Icon::Close.render(MUTED, 17.)),
        )
}

pub(super) fn column() -> Div {
    div().flex().flex_col().min_w_0()
}

pub(super) fn module() -> Div {
    column()
        .rounded(px(15.))
        .border_1()
        .border_color(rgba(0xdce9ff18))
        .bg(rgba(0x35354f91))
        .p(px(9.))
}

pub(super) fn caption(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(11.))
        .text_color(rgb(MUTED))
        .child(text.into())
}

pub(super) fn disc(icon: Icon, color: u32, highlighted: bool) -> Div {
    disc_icon(div(), icon, color, highlighted)
}

fn mute_disc(button: Stateful<Div>, icon: Icon, color: u32, muted: bool) -> Stateful<Div> {
    disc_icon(
        button.p_0().aria_toggled(muted.into()),
        icon,
        if muted { MUTED } else { color },
        !muted,
    )
}

pub(super) fn disc_icon<E: Styled + ParentElement>(
    el: E,
    icon: Icon,
    color: u32,
    highlighted: bool,
) -> E {
    el.size(px(32.))
        .flex_shrink_0()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(if highlighted {
            (color << 8) | 0x30
        } else {
            0x16172499
        }))
        .child(icon.render(color, 19.))
}

pub(super) fn empty(message: &'static str) -> Div {
    module()
        .min_h(px(64.))
        .justify_center()
        .px_3()
        .text_color(rgb(MUTED))
        .child(message)
}

pub(super) fn action(
    cx: &Context<ControlCenter>,
    active: bool,
    id: impl Into<gpui::ElementId>,
    accessible: impl Into<gpui::SharedString>,
    handler: impl Fn(&mut ControlCenter, &mut Window, &mut Context<ControlCenter>) + 'static,
) -> Stateful<Div> {
    action_state(
        button(
            id,
            accessible,
            action_handler(cx.entity().downgrade(), active, handler),
        ),
        active,
    )
}

fn action_handler(
    panel: WeakEntity<ControlCenter>,
    active: bool,
    handler: impl Fn(&mut ControlCenter, &mut Window, &mut Context<ControlCenter>) + 'static,
) -> impl Fn(&mut Window, &mut App) + 'static {
    move |window, cx| {
        if active && let Some(panel) = panel.upgrade() {
            panel.update(cx, |panel, cx| handler(panel, window, cx));
        }
    }
}

pub(super) fn action_state(button: Stateful<Div>, active: bool) -> Stateful<Div> {
    button
        .tab_stop(active)
        .when(!active, |element| element.cursor_default())
}

pub(super) fn display_name<'a>(description: &'a str, fallback: &'a str) -> &'a str {
    if description.trim().is_empty() {
        fallback
    } else {
        description
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use bkss_integration::BluetoothAdapter;
    use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, size};

    use super::*;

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

    #[test]
    fn bluetooth_toggle_attempts_all_adapters_that_need_to_change_even_after_failure() {
        let mut state = BluetoothState::default();
        assert_eq!(bluetooth_power_target(&state), None);
        state.adapters = vec![
            adapter("/hci0", true),
            adapter("/hci1", false),
            adapter("/hci2", true),
        ];
        let check = |state: &BluetoothState, expected_power, expected_paths: &[&str]| {
            let powered = bluetooth_power_target(state).unwrap();
            assert_eq!(powered, expected_power);
            let mut calls = Vec::new();
            let success = futures_lite::future::block_on(set_adapter_power(
                state,
                powered,
                async |path, powered| {
                    assert_eq!(powered, expected_power);
                    calls.push(path.to_owned());
                    path != "/hci0"
                },
            ));
            assert!(!success);
            assert_eq!(calls, expected_paths);
        };
        check(&state, false, &["/hci0", "/hci2"]);
        state
            .adapters
            .iter_mut()
            .for_each(|adapter| adapter.powered = false);
        check(&state, true, &["/hci0", "/hci1", "/hci2"]);
    }

    #[test]
    fn device_volume_averages_channels_and_distinguishes_silence_from_missing_volume() {
        let mut device = AudioDeviceState {
            name: "mic".into(),
            description: "Microphone".into(),
            volume: vec![],
            muted: false,
        };
        assert_eq!(device_volume(&device), None);
        device.volume = vec![0.];
        assert_eq!(device_volume(&device), Some(0.));
        device.volume = vec![0.25, 0.75];
        device.muted = true;
        assert_eq!(device_volume(&device), Some(0.5));
    }

    #[gpui::test]
    fn panel_header_close_is_rightmost_and_separate_from_back(cx: &mut TestAppContext) {
        struct HeaderProbe {
            show_back: bool,
            bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
            back_count: Rc<Cell<usize>>,
            close_count: Rc<Cell<usize>>,
        }

        impl Render for HeaderProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let back_count = self.back_count.clone();
                let back = self.show_back.then(|| {
                    button("back", "戻る", move |_, _| {
                        back_count.set(back_count.get() + 1);
                    })
                });
                let close_count = self.close_count.clone();
                let bounds = self.bounds.clone();
                page_header("コントロール", back, true, move |_| {
                    close_count.set(close_count.get() + 1);
                })
                .on_children_prepainted(move |children, _, _| {
                    bounds.replace(children.to_vec());
                })
            }
        }

        for show_back in [false, true] {
            let bounds = Rc::new(RefCell::new(Vec::new()));
            let back_count = Rc::new(Cell::new(0));
            let close_count = Rc::new(Cell::new(0));
            let window = cx.open_window(size(px(240.), px(32.)), |_, _| HeaderProbe {
                show_back,
                bounds: bounds.clone(),
                back_count: back_count.clone(),
                close_count: close_count.clone(),
            });
            cx.run_until_parked();
            let controls = bounds.borrow().clone();
            assert_eq!(controls.len(), if show_back { 3 } else { 2 });
            let close = controls.last().unwrap();
            assert_eq!(close.right(), px(240.));

            let mut visual = VisualTestContext::from_window(window.into(), cx);
            visual.update(|window, cx| {
                if show_back {
                    window.focus_next(cx);
                }
                window.focus_next(cx);
            });
            cx.simulate_keystrokes(window.into(), "enter");
            assert_eq!(close_count.get(), 1);
            assert_eq!(back_count.get(), 0);

            if show_back {
                let back = controls[1];
                assert!(back.right() < close.left());
                visual.simulate_click(back.center(), Modifiers::none());
                assert_eq!(back_count.get(), 1);
                assert_eq!(close_count.get(), 1);
            }
            visual.simulate_click(close.center(), Modifiers::none());
            assert_eq!(close_count.get(), 2);
        }
    }

    #[gpui::test]
    fn mute_icon_is_a_keyboard_and_pointer_target(cx: &mut TestAppContext) {
        struct MuteProbe(Rc<Cell<bool>>);

        impl Render for MuteProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let muted = self.0.get();
                let state = self.0.clone();
                row().child(mute_disc(
                    button("mic-mute", "マイクのミュート", move |_, _| {
                        state.set(!state.get());
                    }),
                    if muted { Icon::MicOff } else { Icon::MicOn },
                    SECONDARY,
                    muted,
                ))
            }
        }

        let muted = Rc::new(Cell::new(false));
        let window = cx.open_window(size(px(100.), px(32.)), |_, _| MuteProbe(muted.clone()));
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes(window.into(), "space");
        assert!(muted.get());
        cx.simulate_keystrokes(window.into(), "enter");
        assert!(!muted.get());
        visual.simulate_click(point(px(16.), px(16.)), Modifiers::none());
        assert!(muted.get());
    }
}

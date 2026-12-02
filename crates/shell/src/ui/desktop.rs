use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io,
    rc::{Rc, Weak},
    time::Duration,
};

use bkss_core::{RuntimeHandle, Shell, ShellError};
use bkss_integration::{TrayItem, TrayItemId};
use bkss_ui::{
    Anchor, Bar, DisplaySelection, KeyboardInteractivity, Overlay, Placement, SurfaceHandle,
    Thickness, Transition, effects::GlassStyle,
};
use gpui::{
    AnyElement, App, AppContext, DisplayId, Div, Edges, Entity, Stateful, WeakEntity, Window, div,
    img, point, prelude::*, px, rgb, size,
};

use crate::{actions::Actions, services::Services};

use super::{
    bars::{BottomBar, TopBar},
    calendar::CalendarView,
    commands::CommandListener,
    control_center::{CONTROL_HEIGHT, CONTROL_WIDTH, ControlCenter},
    external_icon::IconIndex,
    feedback::{self, Feedback},
    icons::{self, Icon},
    notification::{NotificationFeed, NotificationView, notification_panel_limit},
    power::PowerView,
    theme,
    tray::TrayView,
    weather::{WEATHER_WIDTH, WeatherView},
};

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub enum Panel {
    Notifications,
    Banners,
    Calendar,
    Weather,
    Power,
    Tray,
    ControlCenter,
}

impl Panel {
    const ALL: [Self; 7] = [
        Self::Notifications,
        Self::Banners,
        Self::Calendar,
        Self::Weather,
        Self::Power,
        Self::Tray,
        Self::ControlCenter,
    ];

    const fn namespace(self) -> &'static str {
        match self {
            Self::Notifications => "bkss-notifications",
            Self::Banners => "bkss-banners",
            Self::Calendar => "bkss-calendar",
            Self::Weather => "bkss-weather",
            Self::Power => "bkss-power",
            Self::Tray => "bkss-tray",
            Self::ControlCenter => "bkss-control-center",
        }
    }
}

pub struct Desktop {
    pub services: Services,
    pub actions: Actions,
    pub feedback: Entity<Feedback>,
    pub bar_style: GlassStyle,
    pub panel_style: GlassStyle,
    pub calendar_style: GlassStyle,
    pub power_style: GlassStyle,
    icons: IconIndex,
    handles: RefCell<HashMap<(DisplayId, Panel), SurfaceHandle>>,
    open: RefCell<HashSet<(DisplayId, Panel)>>,
    feeds: RefCell<HashMap<DisplayId, Entity<NotificationFeed>>>,
    commands: RefCell<Option<Entity<CommandListener>>>,
    control_centers: RefCell<HashMap<DisplayId, WeakEntity<ControlCenter>>>,
    pub selected_tray: RefCell<HashMap<DisplayId, TrayItemId>>,
}

pub struct PanelLifetime {
    desktop: Weak<Desktop>,
    panel: Panel,
    display: DisplayId,
}

impl Drop for PanelLifetime {
    fn drop(&mut self) {
        if let Some(desktop) = self.desktop.upgrade() {
            desktop
                .open
                .borrow_mut()
                .remove(&(self.display, self.panel));
        }
    }
}

impl Desktop {
    fn ensure_panels(
        self: &Rc<Self>,
        display: DisplayId,
        runtime: &RuntimeHandle,
        cx: &mut App,
    ) -> Result<(), ShellError> {
        let missing = {
            let handles = self.handles.borrow();
            missing_panels(|panel| handles.contains_key(&(display, panel)))
        };
        for panel in missing {
            register_panel(self, panel, display, runtime, cx)?;
        }
        Ok(())
    }

    pub fn lifetime(self: &Rc<Self>, panel: Panel, display: DisplayId) -> PanelLifetime {
        PanelLifetime {
            desktop: Rc::downgrade(self),
            panel,
            display,
        }
    }

    pub fn is_open(&self, panel: Panel, display: DisplayId) -> bool {
        self.open.borrow().contains(&(display, panel))
    }

    pub fn toggle(self: &Rc<Self>, panel: Panel, display: DisplayId, cx: &mut App) {
        if self.is_open(panel, display) {
            self.close(panel, display, cx);
        } else {
            self.show(panel, display, cx);
        }
    }

    pub fn toggle_power_on_outputs(self: &Rc<Self>, cx: &mut App) -> io::Result<()> {
        let outputs = ready_power_outputs(self.handles.borrow().keys().copied())?;
        let close = outputs
            .iter()
            .any(|display| self.is_open(Panel::Power, *display));
        for display in outputs {
            if close {
                self.close(Panel::Power, display, cx);
            } else {
                self.show(Panel::Power, display, cx);
            }
        }
        Ok(())
    }

    pub fn show(self: &Rc<Self>, panel: Panel, display: DisplayId, cx: &mut App) {
        if panel != Panel::Banners {
            for other in Panel::ALL {
                if other != panel && other != Panel::Banners {
                    self.close(other, display, cx);
                }
            }
        }
        if panel == Panel::ControlCenter {
            // The Wi-Fi agent stream is shared, not broadcast.
            let previous = self.open.borrow().iter().find_map(|&(output, panel)| {
                (panel == Panel::ControlCenter && output != display).then_some(output)
            });
            if let Some(output) = previous {
                self.close(panel, output, cx);
            }
        }
        if panel == Panel::Notifications {
            let feed = self.feeds.borrow().get(&display).cloned();
            if let Some(feed) = feed {
                feed.update(cx, |feed, cx| feed.hide_all_banners(cx));
            }
        }
        if let Some(handle) = self.handles.borrow().get(&(display, panel)).cloned() {
            match handle.show(display, cx) {
                Ok(()) => {
                    self.open.borrow_mut().insert((display, panel));
                    if panel == Panel::ControlCenter
                        && let Some(control) = self
                            .control_centers
                            .borrow()
                            .get(&display)
                            .and_then(WeakEntity::upgrade)
                    {
                        control.update(cx, ControlCenter::prepare_open);
                    }
                    self.feedback.update(cx, |_, cx| cx.notify());
                }
                Err(error) => {
                    feedback::fail(&self.feedback, format!("画面を開けません: {error}"), cx)
                }
            }
        }
    }

    pub fn close(&self, panel: Panel, display: DisplayId, cx: &mut App) {
        let was_open = self.open.borrow_mut().remove(&(display, panel));
        if was_open
            && panel == Panel::ControlCenter
            && let Some(control) = self
                .control_centers
                .borrow()
                .get(&display)
                .and_then(WeakEntity::upgrade)
        {
            control.update(cx, ControlCenter::prepare_close);
        }
        self.feedback.update(cx, |_, cx| cx.notify());
        if let Some(handle) = self.handles.borrow().get(&(display, panel)).cloned()
            && let Err(error) = handle.hide(display, cx)
        {
            feedback::fail(&self.feedback, format!("画面を閉じられません: {error}"), cx);
        }
    }

    pub fn panel_root(
        self: &Rc<Self>,
        panel: Panel,
        display: DisplayId,
        window: &Window,
    ) -> Stateful<Div> {
        let desktop = self.clone();
        let width = match panel {
            Panel::Calendar => 320.,
            Panel::Weather => WEATHER_WIDTH,
            Panel::Power => 420.,
            Panel::Tray => 300.,
            Panel::ControlCenter => CONTROL_WIDTH,
            Panel::Notifications | Panel::Banners => theme::PANEL_WIDTH,
        };
        div()
            .id("panel-root")
            // BKSS measures with MaxContent; percentage-only roots leave
            // their children's percentage max-width circular.
            .w(px(width).min((window.viewport_size().width - px(24.)).max(px(1.))))
            .max_h(
                (window.viewport_size().height - px(24.))
                    .max(px(1.))
                    .min(px(theme::PANEL_MAX_HEIGHT)),
            )
            .overflow_y_scroll()
            .font_family(theme::FONT)
            .text_size(px(12.))
            .text_color(rgb(theme::TEXT))
            .on_key_down(move |event, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    desktop.close(panel, display, cx);
                }
            })
    }

    pub fn icon_path(&self, name: &str) -> Option<std::path::PathBuf> {
        self.icons.path(name)
    }

    pub fn app_icon(&self, name: &str, size: f32) -> AnyElement {
        if let Some(path) = self.icons.path(name) {
            img(path)
                .size(px(size))
                .flex_shrink_0()
                .with_fallback(move || icons::icon(Icon::App).size(px(size)).into_any_element())
                .into_any_element()
        } else {
            icons::icon(Icon::App).size(px(size)).into_any_element()
        }
    }

    pub fn app_icon_for_class(&self, class: &str, size: f32) -> AnyElement {
        self.app_icon(self.icons.app_icon_name(class), size)
    }

    pub fn switch_workspace(&self, name: &str, cx: &mut App) {
        feedback::dispatch(
            self.actions.switch_workspace(name),
            "ワークスペースを切り替えられません",
            &self.feedback,
            cx,
        );
    }

    pub fn lock(&self, cx: &mut App) {
        feedback::dispatch(
            Ok::<_, io::Error>(self.actions.lock()),
            "画面をロックできません",
            &self.feedback,
            cx,
        );
    }

    pub fn reboot(&self, cx: &mut App) {
        feedback::dispatch(
            Ok::<_, io::Error>(self.actions.reboot()),
            "再起動できません",
            &self.feedback,
            cx,
        );
    }

    pub fn poweroff(&self, cx: &mut App) {
        feedback::dispatch(
            Ok::<_, io::Error>(self.actions.poweroff()),
            "終了できません",
            &self.feedback,
            cx,
        );
    }

    pub fn open_tray(self: &Rc<Self>, display: DisplayId, item: TrayItem, cx: &mut App) {
        if item.menu_path.is_none() {
            feedback::dispatch(
                item.context_menu(0, 0),
                "メニューを開けません",
                &self.feedback,
                cx,
            );
            return;
        }
        self.selected_tray
            .borrow_mut()
            .insert(display, item.id.clone());
        let feedback = self.feedback.clone();
        super::tray::refresh_menu(&item, 0, &feedback, cx);
        self.show(Panel::Tray, display, cx);
        cx.refresh_windows();
    }

    fn feed(
        self: &Rc<Self>,
        display: DisplayId,
        runtime: &RuntimeHandle,
        cx: &mut App,
    ) -> Result<Entity<NotificationFeed>, ShellError> {
        if let Some(feed) = self.feeds.borrow().get(&display) {
            return Ok(feed.clone());
        }
        let feed = NotificationFeed::mount(self, display, runtime, cx)?;
        self.feeds.borrow_mut().insert(display, feed.clone());
        Ok(feed)
    }

    pub fn command_listener(
        self: &Rc<Self>,
        runtime: &RuntimeHandle,
        cx: &mut App,
    ) -> Result<Entity<CommandListener>, ShellError> {
        if let Some(listener) = self.commands.borrow().as_ref() {
            return Ok(listener.clone());
        }
        // CommandIpcState clones share a consuming stream, not a broadcast stream.
        let binding = runtime.mount(&self.services.power_menu_requests, cx)?;
        let listener = CommandListener::new(self, binding, cx);
        self.commands.borrow_mut().replace(listener.clone());
        Ok(listener)
    }
}

pub fn run() -> Result<(), ShellError> {
    Shell::run(move |runtime, cx| {
        let services = Services::new().map_err(ShellError::setup)?;
        let actions = Actions::new(services.hyprland_socket_dir.clone());
        let icons = IconIndex::load();
        let bar_style = theme::glass_style(20.).map_err(ShellError::setup)?;
        let panel_style = theme::glass_style(22.).map_err(ShellError::setup)?;
        let calendar_style = theme::glass_style(10.).map_err(ShellError::setup)?;
        let power_style = theme::glass_style(14.).map_err(ShellError::setup)?;
        let desktop = Rc::new(Desktop {
            services,
            actions,
            feedback: cx.new(|_| Feedback::default()),
            bar_style,
            panel_style,
            calendar_style,
            power_style,
            icons,
            handles: RefCell::new(HashMap::new()),
            open: RefCell::new(HashSet::new()),
            feeds: RefCell::new(HashMap::new()),
            commands: RefCell::new(None),
            control_centers: RefCell::new(HashMap::new()),
            selected_tray: RefCell::new(HashMap::new()),
        });
        // Wayland display discovery can still be empty here; ready bars own panel registration.
        let top = desktop.clone();
        top_bar_declaration()?.mount(
            &runtime,
            move |instance, weak, _, cx| {
                let runtime = weak.upgrade().ok_or_else(stopped)?;
                let display = instance.display_id();
                top.ensure_panels(display, &runtime, cx)?;
                TopBar::mount(top.clone(), display, &runtime, cx)
            },
            cx,
        )?;
        let bottom = desktop.clone();
        bottom_bar_declaration()?.mount(
            &runtime,
            move |instance, weak, _, cx| {
                let runtime = weak.upgrade().ok_or_else(stopped)?;
                let display = instance.display_id();
                bottom.ensure_panels(display, &runtime, cx)?;
                let feed = bottom.feed(display, &runtime, cx)?;
                BottomBar::mount(bottom.clone(), display, feed, &runtime, cx)
            },
            cx,
        )?;
        Ok(())
    })
}

fn top_bar_declaration() -> Result<Bar, ShellError> {
    Ok(
        Bar::new(Thickness::new(px(theme::BAR_HEIGHT)).map_err(ShellError::setup)?)
            .namespace("bkss-top")
            .edge(Anchor::TOP)
            .full_length()
            .px_0()
            .margins(Edges {
                top: px(theme::MARGIN),
                bottom: px(theme::MARGIN),
                left: px(16.),
                right: px(16.),
            })
            .outputs(DisplaySelection::AllConnected)
            .glass()
            .no_native_animation(),
    )
}

fn bottom_bar_declaration() -> Result<Bar, ShellError> {
    Ok(
        Bar::new(Thickness::new(px(theme::BAR_HEIGHT)).map_err(ShellError::setup)?)
            .namespace("bkss-bottom")
            .edge(Anchor::BOTTOM)
            .full_length()
            .px_0()
            .margins(Edges {
                top: px(theme::MARGIN),
                bottom: px(theme::MARGIN),
                left: px(20.),
                right: px(20.),
            })
            .outputs(DisplaySelection::AllConnected)
            .glass()
            .no_native_animation(),
    )
}

pub fn hyprland_config() -> Result<String, Box<dyn std::error::Error>> {
    let top = top_bar_declaration()?;
    let bottom = bottom_bar_declaration()?;
    let panels = Panel::ALL.map(panel_declaration);
    let mut config = bkss_ui::shell::hyprland_config(
        [top.as_ref(), bottom.as_ref()]
            .into_iter()
            .chain(panels.iter().map(AsRef::as_ref)),
    )?;
    for panel in [Panel::Notifications, Panel::ControlCenter] {
        config.push_str(&format!(
            "hl.layer_rule({{\n    match = {{ namespace = \"^{}$\" }},\n    blur = true,\n    ignore_alpha = 0.0,\n    no_anim = true,\n}})\n",
            panel.namespace()
        ));
    }
    Ok(config)
}

fn ready_power_outputs(
    registered: impl IntoIterator<Item = (DisplayId, Panel)>,
) -> io::Result<Vec<DisplayId>> {
    let outputs: Vec<_> = registered
        .into_iter()
        .filter_map(|(display, panel)| (panel == Panel::Power).then_some(display))
        .collect();
    if outputs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "power menu output is not ready",
        ));
    }
    Ok(outputs)
}

fn missing_panels(mut is_registered: impl FnMut(Panel) -> bool) -> Vec<Panel> {
    Panel::ALL
        .into_iter()
        .filter(|panel| !is_registered(*panel))
        .collect()
}

fn stopped() -> ShellError {
    ShellError::setup(io::Error::other("shell runtime stopped"))
}

fn register_panel(
    desktop: &Rc<Desktop>,
    panel: Panel,
    display: DisplayId,
    runtime: &RuntimeHandle,
    cx: &mut App,
) -> Result<(), ShellError> {
    const BOTTOM_PANEL_RIGHT_MARGIN: f32 = 12.;
    let placement = match panel {
        Panel::Calendar | Panel::Weather => Placement::Anchor {
            edges: Anchor::BOTTOM | Anchor::RIGHT,
            offset: point(px(-BOTTOM_PANEL_RIGHT_MARGIN), px(-12.)),
        },
        Panel::Power => Placement::Center,
        _ => Placement::Anchor {
            edges: Anchor::TOP | Anchor::RIGHT,
            offset: point(px(-12.), px(12.)),
        },
    };
    let declaration = panel_declaration(panel)
        .output(display)
        .placement(placement);
    let declaration = match panel {
        Panel::Notifications => {
            let display = cx.find_display(display).ok_or_else(|| {
                ShellError::setup(io::Error::new(
                    io::ErrorKind::NotFound,
                    "notification display unavailable",
                ))
            })?;
            declaration
                .surface_size(notification_panel_limit(display.bounds().size))
                .anchor(Anchor::TOP | Anchor::RIGHT)
                .margin(Edges {
                    top: px(12.),
                    right: px(12.),
                    bottom: px(0.),
                    left: px(0.),
                })
                .placement(Placement::Anchor {
                    edges: Anchor::TOP | Anchor::LEFT,
                    offset: point(px(0.), px(0.)),
                })
                .enter_transition(Transition::slide_left().duration(Duration::from_millis(260)))
                .exit_transition(Transition::slide_left().duration(Duration::from_millis(220)))
        }
        Panel::ControlCenter => {
            let output = cx.find_display(display).ok_or_else(|| {
                ShellError::setup(io::Error::new(
                    io::ErrorKind::NotFound,
                    "control panel display unavailable",
                ))
            })?;
            let bounds = output.bounds().size;
            let panel_size = size(
                px(CONTROL_WIDTH).min((bounds.width - px(24.)).max(px(1.))),
                px(CONTROL_HEIGHT).min((bounds.height - px(84.)).max(px(1.))),
            );
            let declaration = declaration
                .surface_size(panel_size)
                .anchor(Anchor::TOP | Anchor::RIGHT)
                .margin(Edges {
                    top: px(12.),
                    right: px(12.),
                    bottom: px(0.),
                    left: px(0.),
                })
                .placement(Placement::Anchor {
                    edges: Anchor::TOP | Anchor::LEFT,
                    offset: point(px(0.), px(0.)),
                });
            control_center_motion(declaration, cx.reduce_motion())
        }
        Panel::Calendar => declaration
            .enter_transition(Transition::slide_left().duration(Duration::from_millis(260)))
            .exit_transition(Transition::slide_left().duration(Duration::from_millis(220))),
        Panel::Weather => declaration.transition(
            Transition::slide_left()
                .distance(WEATHER_WIDTH + BOTTOM_PANEL_RIGHT_MARGIN)
                .duration(Duration::from_millis(220)),
        ),
        // Each banner owns its own motion; the surface must not animate the stack.
        Panel::Banners => declaration,
        Panel::Power => declaration.transition(
            Transition::slide_up()
                .distance(8.)
                .duration(Duration::from_millis(190)),
        ),
        Panel::Tray => declaration.transition(
            Transition::slide_left()
                .distance(18.)
                .duration(Duration::from_millis(190)),
        ),
    };
    let captured = desktop.clone();
    let handle = match panel {
        Panel::Notifications | Panel::Banners => declaration.mount(
            runtime,
            move |_, weak, window, cx| {
                let runtime = weak.upgrade().ok_or_else(stopped)?;
                let feed = captured.feed(display, &runtime, cx)?;
                Ok(cx.new(|cx| {
                    NotificationView::new(
                        captured.clone(),
                        display,
                        feed,
                        panel == Panel::Banners,
                        window,
                        cx,
                    )
                }))
            },
            cx,
        )?,
        Panel::Calendar => declaration.mount(
            runtime,
            move |_, weak, _, cx| {
                let runtime = weak.upgrade().ok_or_else(stopped)?;
                CalendarView::mount(captured.clone(), display, &runtime, cx)
            },
            cx,
        )?,
        Panel::Weather => declaration.mount(
            runtime,
            move |instance, weak, _, cx| {
                let runtime = weak.upgrade().ok_or_else(stopped)?;
                WeatherView::mount(captured.clone(), instance.display_id(), &runtime, cx)
            },
            cx,
        )?,
        Panel::Power => declaration.mount(
            runtime,
            move |_, _, _, cx| Ok(cx.new(|cx| PowerView::new(captured.clone(), display, cx))),
            cx,
        )?,
        Panel::Tray => declaration.mount(
            runtime,
            move |_, weak, _, cx| {
                let runtime = weak.upgrade().ok_or_else(stopped)?;
                TrayView::mount(captured.clone(), display, &runtime, cx)
            },
            cx,
        )?,
        Panel::ControlCenter => declaration.mount(
            runtime,
            move |_, weak, window, cx| {
                let runtime = weak.upgrade().ok_or_else(stopped)?;
                let control =
                    ControlCenter::mount(captured.clone(), display, &runtime, window, cx)?;
                captured
                    .control_centers
                    .borrow_mut()
                    .insert(display, control.downgrade());
                Ok(control)
            },
            cx,
        )?,
    };
    desktop
        .handles
        .borrow_mut()
        .insert((display, panel), handle);
    Ok(())
}

fn control_center_motion(declaration: Overlay, reduce_motion: bool) -> Overlay {
    if reduce_motion {
        return declaration;
    }
    // Slide presets are named for their enter direction; exit runs the preset in reverse.
    declaration
        .enter_transition(Transition::slide_left().duration(Duration::from_millis(240)))
        .exit_transition(Transition::slide_left().duration(Duration::from_millis(200)))
}

fn panel_declaration(panel: Panel) -> Overlay {
    let declaration = Overlay::new()
        .namespace(panel.namespace())
        .content_limit(size(px(440.), px(theme::PANEL_MAX_HEIGHT)))
        .keyboard_interactivity(if panel == Panel::Banners {
            KeyboardInteractivity::None
        } else {
            KeyboardInteractivity::OnDemand
        });
    match panel {
        Panel::Banners | Panel::Calendar | Panel::Weather | Panel::Power | Panel::Tray => {
            declaration.glass().no_native_animation()
        }
        Panel::Notifications | Panel::ControlCenter => declaration,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Render, TestAppContext, VisualTestContext};

    use super::*;

    #[test]
    fn hyprland_export_covers_all_panels_with_only_selected_effects() {
        let config = hyprland_config().unwrap();

        assert_eq!(config.matches("hg.layer(").count(), 7);
        assert_eq!(
            config
                .matches("hg.config({ layers = { enabled = true } })")
                .count(),
            1
        );
        let namespaces = [
            "bkss-top",
            "bkss-bottom",
            "bkss-banners",
            "bkss-calendar",
            "bkss-weather",
            "bkss-power",
            "bkss-tray",
            "bkss-notifications",
            "bkss-control-center",
        ];
        for namespace in namespaces {
            let selector = format!("namespace = \"^{namespace}$\"");
            assert_eq!(config.matches(&selector).count(), 1, "selector {namespace}");
            let rule = config
                .split_once(&selector)
                .and_then(|(_, rest)| rest.split_once("})\n").map(|(rule, _)| rule))
                .expect("namespace selector belongs to a layer rule");
            assert!(
                rule.contains("no_anim = true"),
                "missing native animation rule for {namespace}"
            );
        }
        for namespace in [
            "bkss-top",
            "bkss-bottom",
            "bkss-banners",
            "bkss-calendar",
            "bkss-weather",
            "bkss-power",
            "bkss-tray",
        ] {
            assert!(
                config.contains(&format!("hg.layer(\"{namespace}\"")),
                "missing {namespace}"
            );
        }

        for panel in [Panel::Notifications, Panel::ControlCenter] {
            let namespace = panel.namespace();
            let rule = format!(
                "hl.layer_rule({{\n    match = {{ namespace = \"^{namespace}$\" }},\n    blur = true,\n    ignore_alpha = 0.0,\n    no_anim = true,\n}})\n"
            );
            assert!(
                config.contains(&rule),
                "missing standard blur rule for {namespace}"
            );
            assert_eq!(config.matches(&rule).count(), 1);
            assert!(!config.contains(&format!("hg.layer(\"{namespace}\"")));
        }
        assert_eq!(config.matches("hl.layer_rule({").count(), 9);
    }

    #[test]
    fn control_center_enters_from_the_right_and_closes_to_the_right() {
        struct Probe;

        impl Render for Probe {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                div().w(px(100.)).h(px(60.))
            }
        }

        let cx = TestAppContext::single();
        let runtime = cx.update(|cx| Shell::attach(cx, |_, _| Ok(())).unwrap());
        let output = cx.update(|cx| cx.displays()[0].id());
        let mounted = Rc::new(RefCell::new(None));
        let captured = mounted.clone();
        let handle = cx.update(|cx| {
            let declaration = Overlay::new()
                .output(output)
                .surface_size(size(px(100.), px(60.)));
            control_center_motion(declaration, false)
                .mount(
                    &runtime,
                    move |instance, _, window, cx| {
                        captured.replace(Some((instance, window.window_handle())));
                        Ok(cx.new(|_| Probe))
                    },
                    cx,
                )
                .unwrap()
        });
        cx.update(|cx| handle.show(output, cx).unwrap());
        cx.run_until_parked();
        let (instance, window) = mounted.borrow_mut().take().unwrap();
        cx.simulate_window_resize(window, size(px(100.), px(60.)));
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window, &cx);
        assert!(instance.animation_sample().translation_x.unwrap() > 0.);

        cx.executor().advance_clock(Duration::from_millis(240));
        visual.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert_eq!(instance.animation_sample().translation_x, Some(0.));

        cx.update(|cx| handle.hide(output, cx).unwrap());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(100));
        visual.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        let exit_x = instance.animation_sample().translation_x.unwrap();
        assert!(0. < exit_x && exit_x < 100.);

        cx.executor().advance_clock(Duration::from_millis(100));
        visual.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert!(instance.animation_sample().translation_x.is_none());
        cx.update(|cx| runtime.shutdown(cx));
    }

    #[test]
    fn ready_bar_registers_panels_after_an_empty_startup_display_snapshot() {
        let mut registered = HashSet::new();
        assert_eq!(
            ready_power_outputs(registered.iter().copied())
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected
        );
        let first_ready = DisplayId::new(7);
        let pending = missing_panels(|panel| registered.contains(&(first_ready, panel)));
        assert_eq!(pending.len(), 7);
        assert!(pending.contains(&Panel::Power));
        assert!(pending.contains(&Panel::Weather));
        assert!(pending.contains(&Panel::ControlCenter));

        registered.insert((first_ready, Panel::Notifications));
        assert!(ready_power_outputs(registered.iter().copied()).is_err());
        assert_eq!(
            missing_panels(|panel| registered.contains(&(first_ready, panel))).len(),
            6
        );
        for panel in pending {
            registered.insert((first_ready, panel));
        }
        assert_eq!(registered.len(), 7);
        assert_eq!(
            ready_power_outputs(registered.iter().copied()).unwrap(),
            [first_ready]
        );
        assert!(missing_panels(|panel| registered.contains(&(first_ready, panel))).is_empty());

        let second_ready = DisplayId::new(8);
        let pending = missing_panels(|panel| registered.contains(&(second_ready, panel)));
        assert_eq!(pending.len(), 7);
        assert!(pending.contains(&Panel::Weather));
    }
}

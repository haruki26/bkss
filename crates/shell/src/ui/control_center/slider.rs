use std::{cell::Cell, rc::Rc};

use bkss_integration::{AudioControl, Backlight, BacklightState};
use gpui::{
    App, Bounds, ContentMask, Context, DispatchPhase, Div, FocusHandle, FontWeight, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Role, canvas, div, fill, prelude::*, px, relative, rgb,
    rgba,
};

use crate::ui::{shared::row, theme::MUTED};

use super::panel::{ControlCenter, caption, column};

const TRACK_HEIGHT: f32 = 12.;
const KEY_STEP: f32 = 0.05;

#[derive(Clone)]
pub(super) enum LevelTarget {
    Brightness(BacklightState, Backlight),
    OutputVolume(AudioControl),
    InputVolume(AudioControl),
}

impl LevelTarget {
    fn apply(&self, level: f32, panel: &mut ControlCenter, cx: &mut Context<ControlCenter>) {
        match self {
            Self::Brightness(state, device) => panel.dispatch(
                state.set_brightness(
                    device.name.as_str(),
                    (f64::from(level) * device.maximum as f64).round() as u64,
                ),
                "明るさを変えられません",
                cx,
            ),
            Self::OutputVolume(control) => {
                panel.dispatch(control.set_output_volume(level), "音量を変えられません", cx)
            }
            Self::InputVolume(control) => panel.dispatch(
                control.set_input_volume(level),
                "マイクの入力音量を変えられません",
                cx,
            ),
        }
    }
}

pub(super) struct LevelSlider {
    focus: FocusHandle,
    preview: Rc<Cell<Option<f32>>>,
}

impl LevelSlider {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle(),
            preview: Rc::new(Cell::new(None)),
        }
    }

    pub(super) fn reset(&self) {
        self.preview.set(None);
    }

    pub(super) fn element(
        &self,
        label: &'static str,
        value: Option<f32>,
        active: bool,
        color: u32,
        target: Option<LevelTarget>,
        cx: &Context<ControlCenter>,
    ) -> Div {
        let input_volume = matches!(target, Some(LevelTarget::InputVolume(_)));
        let value = slider_value(value, input_volume);
        if value.is_none() {
            self.reset();
        }
        let mut slider = div()
            .id(label)
            .h(px(22.))
            .rounded_md()
            .flex()
            .items_center();
        let value_text = self
            .preview
            .get()
            .or(value)
            .map(|value| format!("{:.0}%", value * 100.));
        if let Some((value, target)) = value.zip(target) {
            let level = self.preview.get().unwrap_or(value).clamp(0., 1.);
            let mut track = track(level, color);
            if active {
                let view = cx.entity().downgrade();
                let mouse_view = view.clone();
                let bounds = Rc::new(Cell::new(Bounds::default()));
                let hit_bounds = bounds.clone();
                let preview = self.preview.clone();
                let mouse_preview = preview.clone();
                let key_target = target.clone();
                let focus = self.focus.clone();
                track = track.child(
                    canvas(
                        move |area, _, _| bounds.set(area),
                        move |area, (), window, _| {
                            let moving = mouse_preview.clone();
                            let view = mouse_view.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture && moving.get().is_some() {
                                    let next = slider_level(event.position.x, area);
                                    if moving.replace(Some(next)) != Some(next)
                                        && let Some(view) = view.upgrade()
                                    {
                                        view.update(cx, |_, cx| cx.notify());
                                    }
                                }
                            });
                            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                    && mouse_preview.take().is_some()
                                    && let Some(view) = mouse_view.upgrade()
                                {
                                    view.update(cx, |panel, cx| {
                                        target.apply(
                                            slider_level(event.position.x, area),
                                            panel,
                                            cx,
                                        );
                                    });
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_full(),
                );
                let click_view = view.clone();
                slider = slider
                    .role(Role::Slider)
                    .aria_label(label)
                    .aria_value(value_text.clone().unwrap_or_default())
                    .aria_numeric_value(f64::from(level) * 100.)
                    .aria_min_numeric_value(0.)
                    .aria_max_numeric_value(100.)
                    .aria_numeric_value_step(5.)
                    .track_focus(&self.focus)
                    .tab_stop(true)
                    .cursor_pointer()
                    .focus_visible(|style| style.bg(rgba(0xcba6f736)))
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        cx.stop_propagation();
                        window.focus(&focus, cx);
                        preview.set(Some(slider_level(event.position.x, hit_bounds.get())));
                        if let Some(view) = click_view.upgrade() {
                            view.update(cx, |_, cx| cx.notify());
                        }
                    })
                    .on_key_down(move |event, _, cx| {
                        let requested = match event.keystroke.key.as_str() {
                            "left" | "down" => value - KEY_STEP,
                            "right" | "up" => value + KEY_STEP,
                            "home" => 0.,
                            "end" => 1.,
                            _ => return,
                        };
                        cx.stop_propagation();
                        if let Some(level) = keyboard_change(value, requested, input_volume)
                            && let Some(view) = view.upgrade()
                        {
                            view.update(cx, |panel, cx| key_target.apply(level, panel, cx));
                        }
                    });
            }
            slider = slider.child(track);
        } else {
            slider = slider.child(track(0., MUTED).opacity(0.45));
        }

        column()
            .child(
                row()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::BOLD)
                            .child(label),
                    )
                    .child(
                        caption(value_text.unwrap_or_else(|| "利用できません".into()))
                            .flex_shrink_0(),
                    ),
            )
            .child(slider)
    }
}

fn slider_value(value: Option<f32>, input_volume: bool) -> Option<f32> {
    value.filter(|value| value.is_finite()).map(|value| {
        if input_volume {
            value.clamp(0., 1.)
        } else {
            value
        }
    })
}

fn keyboard_change(value: f32, requested: f32, input_volume: bool) -> Option<f32> {
    let level = requested.clamp(0., 1.);
    // An unchanged displayed input level can still be boosted at the backend.
    (!input_volume || level != value).then_some(level)
}

fn track(level: f32, color: u32) -> Div {
    let thumb_radius = px(TRACK_HEIGHT / 2.);
    div()
        .relative()
        .w_full()
        .h(px(TRACK_HEIGHT))
        .rounded_full()
        .overflow_hidden()
        .bg(rgba(0x11121eb8))
        .when(level > 0., |track| {
            track.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let mut reveal = bounds;
                        reveal.origin.x = window.pixel_snap(bounds.left());
                        let edge = window.pixel_snap(bounds.left() + bounds.size.width * level);
                        reveal.size.width = edge - reveal.origin.x;
                        let radius = bounds.size.width.min(bounds.size.height) / 2.;
                        // GPUI clips overflow to a rectangle, so reveal the rounded track from the left.
                        window.with_content_mask(Some(ContentMask { bounds: reveal }), |window| {
                            window.paint_quad(fill(bounds, rgb(color)).corner_radii(radius));
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
        })
        .when(color != MUTED, |track| {
            track.child(
                div()
                    .absolute()
                    .top_0()
                    .left(thumb_radius)
                    .right(thumb_radius)
                    .child(
                        div()
                            .absolute()
                            .left(relative(level))
                            .ml(-thumb_radius)
                            .size(px(TRACK_HEIGHT))
                            .rounded_full()
                            .bg(rgb(crate::ui::theme::TEXT)),
                    ),
            )
        })
}

fn slider_level(x: Pixels, bounds: Bounds<Pixels>) -> f32 {
    ((x - bounds.left()) / bounds.size.width.max(px(1.))).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use gpui::{Corners, TestAppContext, VisualTestContext, point, size};

    use crate::ui::theme::{ACCENT, BLUE, TEXT};

    use super::*;

    #[test]
    fn boosted_input_displays_at_max_without_writing_on_a_boundary_key() {
        let value = slider_value(Some(1.2), true).expect("finite input level");
        assert_eq!(value, 1.);
        assert_eq!(keyboard_change(value, value + KEY_STEP, true), None);
        assert_eq!(keyboard_change(value, 1., true), None);
        assert_eq!(keyboard_change(value, value - KEY_STEP, true), Some(0.95));

        assert_eq!(slider_value(Some(1.2), false), Some(1.2));
        assert_eq!(keyboard_change(1., 1. + KEY_STEP, false), Some(1.));
    }

    #[gpui::test]
    fn adjustment_track_has_a_flat_fill_edge_and_a_contained_full_height_thumb(
        cx: &mut TestAppContext,
    ) {
        struct Tracks;

        impl Render for Tracks {
            fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
                column()
                    .child(track(0., ACCENT))
                    .child(track(0.4, ACCENT))
                    .child(track(0.6, BLUE))
                    .child(track(0.03, ACCENT))
                    .child(track(1., BLUE))
            }
        }

        let window = cx.open_window(size(px(100.), px(60.)), |_, _| Tracks);
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.update(|window, _| {
            let quads = window.painted_quads();
            let scale = window.scale_factor();
            let tracks: Vec<_> = quads
                .iter()
                .filter(|quad| quad.background.as_solid() == Some(rgba(0x11121eb8).into()))
                .collect();
            assert_eq!(tracks.len(), 5);
            for (track, (color, width)) in tracks.into_iter().zip([
                (ACCENT, 0.),
                (ACCENT, 40.),
                (BLUE, 60.),
                (ACCENT, 3.),
                (BLUE, 100.),
            ]) {
                assert_eq!(track.bounds.size, size(px(100.), px(12.)).scale(scale));
                assert_eq!(track.corner_radii, Corners::all(px(6.).scale(scale)));

                let thumb = quads
                    .iter()
                    .find(|quad| {
                        quad.background.as_solid() == Some(rgb(TEXT).into())
                            && quad.bounds.center().y == track.bounds.center().y
                    })
                    .expect("visible centered thumb on the track");
                assert_eq!(thumb.bounds.size, size(px(12.), px(12.)).scale(scale));
                assert_eq!(thumb.corner_radii, track.corner_radii);
                assert!(thumb.bounds.left() >= track.bounds.left());
                assert!(thumb.bounds.right() <= track.bounds.right());
                if width == 0. {
                    assert_eq!(thumb.bounds.left(), track.bounds.left());
                } else if width == 100. {
                    assert_eq!(thumb.bounds.right(), track.bounds.right());
                }

                let fill = quads.iter().find(|quad| {
                    quad.background.as_solid() == Some(rgb(color).into())
                        && quad.bounds.origin == track.bounds.origin
                });
                if width == 0. {
                    assert!(fill.is_none());
                    continue;
                }
                let fill = fill.expect("visible fill on the track");
                assert_eq!(fill.bounds, track.bounds);
                assert_eq!(fill.corner_radii, track.corner_radii);
                assert_eq!(
                    fill.content_mask.bounds,
                    Bounds::new(track.bounds.origin, size(px(width), px(12.)).scale(scale))
                );
            }
        });
    }

    #[test]
    fn pointer_mapping_clamps_and_respects_the_track_offset() {
        let bounds = Bounds::new(point(px(20.), px(0.)), size(px(100.), px(12.)));
        assert_eq!(slider_level(px(10.), bounds), 0.);
        assert_eq!(slider_level(px(45.), bounds), 0.25);
        assert_eq!(slider_level(px(145.), bounds), 1.);
    }
}

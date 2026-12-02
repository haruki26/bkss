//! `mise x -- cargo run -p bkss-ui --example hyprland_config -- --help`
//! `export-hyprland --output /absolute/path.lua [--include-in /absolute/path/hyprland.lua]`
//! writes the target config without starting GPUI.
use std::{
    cell::RefCell, io, os::unix::fs::FileTypeExt, path::PathBuf, process::ExitCode, rc::Rc,
    time::Duration,
};

use bkss_core::{GlassColor, GlassStyle, Shell, ShellError};
use bkss_ui::{
    ShellSurface, Transition,
    effects::{GlassState, MountedGlassDecoration},
    hyprland_config,
    shell::{Anchor, SurfaceHandle},
};
use gpui::{AppContext, Context, Render, Window, div, prelude::*, px, rgb, size};

const TARGET: &str = "bkss-probe.exact";
const CONTROL: &str = "bkss-probe.exact-control";
const USAGE: &str = "hyprland_config export-hyprland --output /absolute/path.lua [--include-in /absolute/path/hyprland.lua]
hyprland_config [--mount target|control|both] [--hold-seconds 1..300]
Write the target config fragment, or mount translucent Glass surfaces for live checking.
The target is top-left; the control is bottom-left. Both use an 8-second fade/slide transition.
Only --include-in edits an existing config. No reload is requested.";

#[derive(Clone, Copy)]
enum Mount {
    Target,
    Control,
    Both,
}

fn args(args: impl IntoIterator<Item = String>) -> io::Result<(Mount, u64)> {
    let mut mount = Mount::Both;
    let mut hold = 12;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mount" => {
                mount = match args.next().as_deref() {
                    Some("target") => Mount::Target,
                    Some("control") => Mount::Control,
                    Some("both") => Mount::Both,
                    _ => return Err(io::Error::other("--mount must be target, control, or both")),
                };
            }
            "--hold-seconds" => {
                hold = args
                    .next()
                    .ok_or_else(|| io::Error::other("--hold-seconds needs a value"))?
                    .parse()
                    .map_err(io::Error::other)?;
                if !(1..=300).contains(&hold) {
                    return Err(io::Error::other("--hold-seconds must be 1..=300"));
                }
            }
            _ => return Err(io::Error::other(format!("unknown argument: {arg}"))),
        }
    }
    Ok((mount, hold))
}

fn declaration(namespace: &str, anchor: Anchor) -> ShellSurface {
    ShellSurface::new()
        .namespace(namespace)
        .anchor(anchor)
        .surface_size(size(px(540.), px(116.)))
        .exclusive_zone(px(0.))
        .transition(
            Transition::fade()
                .and(Transition::slide_up().distance(56.))
                .duration(Duration::from_secs(8)),
        )
}

struct GlassCard {
    glass: MountedGlassDecoration,
    label: &'static str,
}

impl Render for GlassCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.glass
            .element(GlassState::default(), cx)
            .size_full()
            .p_5()
            .flex()
            .flex_col()
            .justify_center()
            .gap_2()
            .text_color(rgb(0xf4f7fb))
            .font_family("sans-serif")
            .child(
                div()
                    .text_size(px(25.))
                    .child("BKSS · Hyprglass layer probe"),
            )
            .child(format!(
                "{}   ·   stable translucent tint   ·   transition 8s",
                self.label
            ))
    }
}

fn run(
    mount: Mount,
    hold: u64,
    style: GlassStyle,
    [target, control]: [ShellSurface; 2],
) -> Result<(), ShellError> {
    let failure = Rc::new(RefCell::new(None));
    let app_failure = failure.clone();
    let result = Shell::run(move |runtime, cx| {
        println!("PROBE_SETUP");
        let mut handles: Vec<(&'static str, SurfaceHandle)> = Vec::new();
        for (enabled, label, surface) in [
            (
                matches!(mount, Mount::Target | Mount::Both),
                "TARGET",
                target,
            ),
            (
                matches!(mount, Mount::Control | Mount::Both),
                "CONTROL",
                control,
            ),
        ] {
            if enabled {
                let card_style = style.clone();
                handles.push((
                    label,
                    surface.mount(
                        &runtime,
                        move |_, _, _, cx| {
                            Ok(cx.new(|cx| GlassCard {
                                glass: MountedGlassDecoration::new(card_style.clone(), cx),
                                label,
                            }))
                        },
                        cx,
                    )?,
                ));
            }
        }

        let runtime = runtime.clone();
        let failure = app_failure;
        cx.spawn(async move |cx| {
            let mut display = None;
            for _ in 0..80 {
                display = cx.update(|cx| cx.displays().first().map(|display| display.id()));
                if display.is_some() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
            let Some(display) = display else {
                eprintln!("PROBE_FAILURE no connected display after 4s");
                cx.update(|cx| {
                    *failure.borrow_mut() = Some(ShellError::setup(io::Error::other(
                        "no connected display after 4s",
                    )));
                    runtime.shutdown(cx);
                });
                return;
            };
            let open_failed = cx.update(|cx| {
                for (label, handle) in &handles {
                    println!("OPEN_REQUEST surface={label} display={display:?}");
                    if let Err(error) = handle.show(display, cx) {
                        eprintln!("OPEN_ERROR surface={label}: {error}");
                        failure
                            .borrow_mut()
                            .get_or_insert_with(|| ShellError::setup(error));
                        runtime.shutdown(cx);
                        return true;
                    }
                }
                false
            });
            if open_failed {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_secs(hold))
                .await;
            let close_failed = cx.update(|cx| {
                println!("TIMED_HOLD_COMPLETE seconds={hold}");
                for (label, handle) in &handles {
                    println!("CLOSE_REQUEST surface={label} exit_transition_seconds=8");
                    if let Err(error) = handle.hide(display, cx) {
                        eprintln!("CLOSE_ERROR surface={label}: {error}");
                        failure
                            .borrow_mut()
                            .get_or_insert_with(|| ShellError::setup(error));
                        runtime.shutdown(cx);
                        return true;
                    }
                }
                false
            });
            if close_failed {
                return;
            }
            cx.background_executor().timer(Duration::from_secs(9)).await;
            cx.update(|cx| {
                println!("TIMED_SHUTDOWN after_exit_transition=true");
                runtime.shutdown(cx);
            });
        })
        .detach();
        Ok(())
    });
    match failure.borrow_mut().take() {
        Some(error) => Err(error),
        None => result,
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<_> = std::env::args_os().skip(1).collect();
    let target = declaration(TARGET, Anchor::TOP | Anchor::LEFT)
        .glass()
        .no_native_animation();
    let control = declaration(CONTROL, Anchor::BOTTOM | Anchor::LEFT);
    match bkss_ui::shell::export_hyprland_command(&raw_args, || {
        hyprland_config([&target, &control]).map_err(Into::into)
    }) {
        Ok(true) => return ExitCode::SUCCESS,
        Ok(false) => {}
        Err(error) => {
            eprintln!("hyprland_config: {error}\n{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    if raw_args.iter().any(|arg| arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let (mount, hold) = match args(
        raw_args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned()),
    ) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("hyprland_config: {error}\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    // GPUI's headless fallback has a synthetic display, which cannot verify native behavior.
    let wayland_socket = std::env::var_os("WAYLAND_DISPLAY")
        .map(PathBuf::from)
        .and_then(|display| {
            if display.is_absolute() {
                Some(display)
            } else {
                std::env::var_os("XDG_RUNTIME_DIR").map(|root| PathBuf::from(root).join(display))
            }
        });
    if !wayland_socket.is_some_and(|path| path.metadata().is_ok_and(|m| m.file_type().is_socket()))
    {
        eprintln!("hyprland_config: a live Wayland display is required for mounting");
        return ExitCode::FAILURE;
    }
    let tint = match GlassColor::rgba(0.11, 0.17, 0.24, 0.34) {
        Ok(tint) => tint,
        Err(error) => {
            eprintln!("cannot create Glass style: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "PROBE_START mount={} hold_seconds={hold} target={TARGET} similar_control={CONTROL}",
        match mount {
            Mount::Target => "target",
            Mount::Control => "control",
            Mount::Both => "both",
        }
    );
    match run(
        mount,
        hold,
        GlassStyle::default().with_tint(tint),
        [target, control],
    ) {
        Ok(()) => {
            println!("PROBE_STOPPED");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("hyprland_config: {error}");
            ExitCode::FAILURE
        }
    }
}

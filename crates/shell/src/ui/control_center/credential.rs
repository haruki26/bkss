use std::ops::Range;

use bkss_integration::Secret;
use gpui::{
    Bounds, Context, ElementInputHandler, EntityInputHandler, FocusHandle, MouseButton, Pixels,
    Point, Render, Role, ShapedLine, TextRun, UTF16Selection, Window, canvas, div, fill, point,
    prelude::*, px, rgb, rgba, size,
};

use crate::ui::theme::{MUTED, PRIMARY};

pub(super) struct Credential {
    pub(super) focus: FocusHandle,
    pub(super) label: &'static str,
    value: String,
    anchor: usize,
    head: usize,
    marked: Option<Range<usize>>,
    masked: bool,
    layout: Option<(ShapedLine, Point<Pixels>)>,
}

impl Credential {
    pub(super) fn new(label: &'static str, masked: bool, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            label,
            value: String::new(),
            anchor: 0,
            head: 0,
            marked: None,
            masked,
            layout: None,
        }
    }

    pub(super) fn value(&self) -> &str {
        &self.value
    }

    pub(super) fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    pub(super) fn take(&mut self) -> Secret<String> {
        self.anchor = 0;
        self.head = 0;
        self.marked = None;
        Secret::new(std::mem::take(&mut self.value))
    }

    fn selected(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Option<Range<usize>> {
        let selected = range
            .map(|range| from_utf16(&self.value, range))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selected());
        // Keep the field single-line and reject oversized paste/IME operations without truncating.
        if text.chars().any(char::is_control)
            || self.value.len() - selected.len() + text.len() > 1024
        {
            return None;
        }
        let after = selected.start + text.len();
        self.value.replace_range(selected.clone(), text);
        self.anchor = after;
        self.head = after;
        self.marked = None;
        Some(selected.start..after)
    }

    fn display_index(&self, index: usize) -> usize {
        if self.masked {
            self.value[..index].chars().count() * '•'.len_utf8()
        } else {
            index
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> Option<usize> {
        let (line, origin) = self.layout.as_ref()?;
        let index = line.closest_index_for_x(position.x - origin.x);
        if self.masked {
            Some(
                self.value
                    .char_indices()
                    .nth(index / '•'.len_utf8())
                    .map_or(self.value.len(), |(index, _)| index),
            )
        } else {
            Some(index.min(self.value.len()))
        }
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let before = self.value[..self.head]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        let after = self.value[self.head..]
            .chars()
            .next()
            .map_or(self.head, |next| self.head + next.len_utf8());
        match event.keystroke.key.as_str() {
            "a" if modifiers.control || modifiers.platform => {
                self.anchor = 0;
                self.head = self.value.len();
            }
            "v" if modifiers.control || modifiers.platform => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace(None, &text);
                }
            }
            "left" | "right" | "home" | "end" if self.marked.is_none() => {
                let selected = self.selected();
                self.head = match event.keystroke.key.as_str() {
                    "home" => 0,
                    "end" => self.value.len(),
                    "left" if !modifiers.shift && !selected.is_empty() => selected.start,
                    "right" if !modifiers.shift && !selected.is_empty() => selected.end,
                    "left" => before,
                    _ => after,
                };
                if !modifiers.shift {
                    self.anchor = self.head;
                }
            }
            "backspace" | "delete" if self.marked.is_none() => {
                let selected = self.selected();
                let range = if !selected.is_empty() {
                    selected
                } else if event.keystroke.key == "backspace" {
                    before..self.head
                } else {
                    self.head..after
                };
                self.replace(Some(to_utf16(&self.value, range)), "");
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for Credential {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let before_paint = cx.entity();
        let painted = before_paint.clone();
        div()
            .id(self.label)
            .role(if self.masked {
                Role::PasswordInput
            } else {
                Role::TextInput
            })
            .aria_label(self.label)
            .track_focus(&self.focus)
            .tab_stop(true)
            .cursor_text()
            .rounded_lg()
            .border_1()
            .border_color(rgba(0xdce9ff30))
            .focus(|style| style.border_color(rgb(PRIMARY)))
            .bg(rgba(0x090a15a0))
            .px_2()
            .h(px(34.))
            .flex()
            .items_center()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|field, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&field.focus, cx);
                    if let Some(index) = field.index_at(event.position) {
                        field.head = index;
                        if !event.modifiers.shift {
                            field.anchor = index;
                        }
                    }
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(Self::key))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        before_paint.update(cx, |field, _| {
                            let style = window.text_style();
                            let display = if field.masked {
                                "•".repeat(field.value.chars().count()).into()
                            } else {
                                field.value.as_str().into()
                            };
                            let line = window.text_system().shape_line(
                                display,
                                style.font_size.to_pixels(window.rem_size()),
                                &[TextRun {
                                    len: if field.masked {
                                        field.display_index(field.value.len())
                                    } else {
                                        field.value.len()
                                    },
                                    font: style.font(),
                                    color: style.color,
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                }],
                                None,
                            );
                            let x = line.x_for_index(field.display_index(field.head));
                            let origin = point(
                                bounds.left() - (x + px(3.) - bounds.size.width).max(px(0.)),
                                bounds.top(),
                            );
                            field.layout = Some((line, origin));
                        })
                    },
                    move |bounds, (), window, cx| {
                        let field = painted.read(cx);
                        let Some((line, origin)) = field.layout.clone() else {
                            return;
                        };
                        let focus = field.focus.clone();
                        let focused = focus.is_focused(window);
                        let selected = field.selected();
                        let xpos = |index| origin.x + line.x_for_index(field.display_index(index));
                        if focused && !selected.is_empty() {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(xpos(selected.start), bounds.top()),
                                    size(
                                        xpos(selected.end) - xpos(selected.start),
                                        bounds.size.height,
                                    ),
                                ),
                                rgba(0xcba6f751),
                            ));
                        }
                        if let Some(marked) = &field.marked {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(xpos(marked.start), bounds.bottom() - px(1.)),
                                    size(xpos(marked.end) - xpos(marked.start), px(1.)),
                                ),
                                rgb(MUTED),
                            ));
                        }
                        if focused && selected.is_empty() {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(xpos(selected.start), bounds.top() + px(1.)),
                                    size(px(1.), bounds.size.height - px(2.)),
                                ),
                                rgb(PRIMARY),
                            ));
                        }
                        let _ = line.paint(
                            origin,
                            bounds.size.height,
                            gpui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        if focused {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, painted.clone()),
                                cx,
                            );
                        }
                    },
                )
                .w_full()
                .h(px(18.)),
            )
    }
}

impl EntityInputHandler for Credential {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = from_utf16(&self.value, range);
        let actual = to_utf16(&self.value, range.clone());
        let text = if self.masked {
            "•".repeat(actual.len())
        } else {
            self.value[range].to_owned()
        };
        *adjusted = Some(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: to_utf16(&self.value, self.selected()),
            reversed: self.head < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .clone()
            .map(|range| to_utf16(&self.value, range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range, text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(marked) = self.replace(range, text).filter(|range| !range.is_empty()) {
            if let Some(selection) = selection {
                let selection = from_utf16(text, selection);
                self.anchor = marked.start + selection.start;
                self.head = marked.start + selection.end;
            }
            self.marked = Some(marked);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, origin) = self.layout.as_ref()?;
        let range = from_utf16(&self.value, range);
        let left = origin.x + line.x_for_index(self.display_index(range.start));
        let right = origin.x + line.x_for_index(self.display_index(range.end));
        Some(Bounds::from_corners(
            point(left, bounds.top()),
            point(right, bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.index_at(position)
            .map(|index| self.value[..index].encode_utf16().count())
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = from_utf16(&self.value, range);
        self.anchor = range.start;
        self.head = range.end;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.value.encode_utf16().count())
    }
}

fn from_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let from = |index| {
        let mut offset = 0;
        for (byte, character) in text.char_indices() {
            if offset >= index {
                return byte;
            }
            offset += character.len_utf16();
        }
        text.len()
    };
    from(range.start.min(range.end))..from(range.end)
}

fn to_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    text[..range.start].encode_utf16().count()..text[..range.end].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_selection_converts_between_utf16_and_utf8_at_character_boundaries() {
        let sample = "a🗝日";
        assert_eq!(from_utf16(sample, 1..3), 1..5);
        assert_eq!(to_utf16(sample, 1..5), 1..3);
        assert_eq!(from_utf16(sample, 2..100), 5..sample.len());
    }

    #[gpui::test]
    fn credential_handler_never_returns_unmasked_password_to_platform(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.open_window(size(px(320.), px(50.)), |_, cx| {
            Credential::new("Password", true, cx)
        });
        window
            .update(cx, |field, window, cx| window.focus(&field.focus, cx))
            .unwrap();
        cx.run_until_parked();
        cx.simulate_input(window.into(), "abc");
        cx.simulate_keystrokes(window.into(), "left backspace");
        window
            .update(cx, |field, window, cx| {
                assert_eq!(field.take().into_inner(), "ac");
                field.replace_and_mark_text_in_range(None, "秘🗝", None, window, cx);
                assert_eq!(field.marked_text_range(window, cx), Some(0..3));
                assert_eq!(
                    field.text_for_range(0..3, &mut None, window, cx).as_deref(),
                    Some("•••")
                );
                field.replace_text_in_range(None, "é", window, cx);
                assert_eq!(field.take().into_inner(), "é");
                assert_eq!(field.value(), "");
            })
            .unwrap();
    }
}

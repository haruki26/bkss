use bkss_integration::{
    AuthorizationAnswer, BluetoothAgentDisplay, BluetoothAgentRequest, ConfirmationAnswer,
    PasskeyAnswer, PinCodeAnswer, WifiAuthRequest, WifiCredentialField, WifiCredentials,
};
use gpui::{
    App, Context, Div, Entity, FocusHandle, FontWeight, Role, Stateful, Window, div, prelude::*,
    px, rgb, rgba,
};

use crate::ui::{
    icons::Icon,
    shared::row,
    theme::{DANGER, MUTED, PRIMARY, SECONDARY},
};

use super::{
    credential::Credential,
    panel::{ControlCenter, Page, action, caption, column},
};

pub(super) enum Request {
    Wifi(WifiAuthRequest),
    Bluetooth(BluetoothAgentRequest, String),
    Display(BluetoothAgentDisplay, String),
}

pub(super) struct Prompt {
    request: Request,
    fields: Vec<Entity<Credential>>,
    focus: FocusHandle,
    error: Option<&'static str>,
}

impl Prompt {
    pub(super) fn new(request: Request, cx: &mut Context<ControlCenter>) -> Self {
        let fields = match &request {
            Request::Wifi(request) => request
                .context
                .required_fields
                .iter()
                .map(|field| match field {
                    WifiCredentialField::Password => ("パスワード", true),
                    WifiCredentialField::Identity => ("ID", false),
                    WifiCredentialField::Username => ("ユーザー名", false),
                })
                .collect(),
            Request::Bluetooth(BluetoothAgentRequest::PinCode { .. }, _) => {
                vec![("PIN コード", true)]
            }
            Request::Bluetooth(BluetoothAgentRequest::Passkey { .. }, _) => {
                vec![("パスキー", true)]
            }
            _ => Vec::new(),
        };
        Self {
            request,
            fields: fields
                .into_iter()
                .map(|(label, masked)| cx.new(|cx| Credential::new(label, masked, cx)))
                .collect(),
            focus: cx.focus_handle(),
            error: None,
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        let focus = self
            .fields
            .first()
            .map_or(&self.focus, |field| &field.read(cx).focus)
            .clone();
        window.focus(&focus, cx);
    }

    pub(super) fn page(&self) -> Page {
        match self.request {
            Request::Wifi(_) => Page::Wifi,
            _ => Page::Bluetooth,
        }
    }

    pub(super) fn bluetooth_request_id(&self) -> Option<u64> {
        if let Request::Bluetooth(request, _) = &self.request {
            Some(request.id())
        } else {
            None
        }
    }

    pub(super) fn is_display(&self) -> bool {
        matches!(self.request, Request::Display(..))
    }

    pub(super) fn is_invalidated_wifi(&self) -> bool {
        matches!(&self.request, Request::Wifi(request) if !request.is_pending())
    }

    fn submit(&mut self, cx: &mut App) -> Submission {
        if self
            .fields
            .iter()
            .any(|field| field.read(cx).is_composing())
        {
            return Submission::KeepOpen;
        }
        let response = match &self.request {
            Request::Wifi(request) => {
                if self
                    .fields
                    .iter()
                    .any(|field| field.read(cx).value().is_empty())
                {
                    self.error = Some("すべての項目を入力してください");
                    return Submission::KeepOpen;
                }
                let mut answer = WifiCredentials {
                    password: None,
                    identity: None,
                    username: None,
                };
                for (kind, field) in request.context.required_fields.iter().zip(&self.fields) {
                    let input = Some(field.update(cx, |field, _| field.take()));
                    match kind {
                        WifiCredentialField::Password => answer.password = input,
                        WifiCredentialField::Identity => answer.identity = input,
                        WifiCredentialField::Username => answer.username = input,
                    }
                }
                request.responder.respond(answer)
            }
            Request::Bluetooth(BluetoothAgentRequest::PinCode { responder, .. }, _) => {
                let Some(field) = self.fields.first() else {
                    return Submission::KeepOpen;
                };
                let value = field.read(cx).value();
                if value.is_empty() || value.len() > 16 {
                    self.error = Some("PIN コードを1〜16バイトで入力してください");
                    return Submission::KeepOpen;
                }
                let Ok(answer) =
                    PinCodeAnswer::provide(field.update(cx, |field, _| field.take().into_inner()))
                else {
                    self.error = Some("有効な PIN コードを入力してください");
                    return Submission::KeepOpen;
                };
                responder.respond(answer)
            }
            Request::Bluetooth(BluetoothAgentRequest::Passkey { responder, .. }, _) => {
                let value = self
                    .fields
                    .first()
                    .map(|field| field.read(cx).value())
                    .unwrap_or_default();
                let Some(answer) = parse_passkey(value) else {
                    self.error = Some("パスキーを6桁の数字で入力してください");
                    return Submission::KeepOpen;
                };
                responder.respond(answer)
            }
            Request::Bluetooth(BluetoothAgentRequest::Confirmation { responder, .. }, _) => {
                responder.respond(ConfirmationAnswer::Confirm)
            }
            Request::Bluetooth(BluetoothAgentRequest::Authorization { responder, .. }, _) => {
                responder.respond(AuthorizationAnswer::Authorize)
            }
            Request::Display(..) => return Submission::KeepOpen,
        };
        if response.is_ok() {
            Submission::Sent
        } else {
            Submission::Unavailable
        }
    }

    pub(super) fn render(&self, cx: &Context<ControlCenter>) -> Stateful<Div> {
        let (icon, title, name, details, code, confirm) = match &self.request {
            Request::Wifi(request) => (
                Icon::Wifi1,
                "Wi-Fi に接続",
                request.context.display_name.as_str(),
                "ネットワークの認証情報を入力してください",
                None,
                "接続",
            ),
            Request::Bluetooth(BluetoothAgentRequest::PinCode { .. }, name) => (
                Icon::BluetoothOn,
                "PIN コードを入力",
                name.as_str(),
                "機器の PIN コードを入力してください",
                None,
                "ペアリング",
            ),
            Request::Bluetooth(BluetoothAgentRequest::Passkey { .. }, name) => (
                Icon::BluetoothOn,
                "パスキーを入力",
                name.as_str(),
                "機器に表示された6桁の数字を入力してください",
                None,
                "ペアリング",
            ),
            Request::Bluetooth(BluetoothAgentRequest::Confirmation { passkey, .. }, name) => (
                Icon::BluetoothOn,
                "パスキーを確認",
                name.as_str(),
                "機器にも同じ数字が表示されていることを確認してください",
                Some(format!("{passkey:06}")),
                "一致する",
            ),
            Request::Bluetooth(BluetoothAgentRequest::Authorization { .. }, name) => (
                Icon::BluetoothOn,
                "接続を許可",
                name.as_str(),
                "この機器からの接続を許可しますか？",
                None,
                "許可",
            ),
            Request::Display(BluetoothAgentDisplay::PinCode { pin, .. }, name) => (
                Icon::BluetoothOn,
                "PIN コードを入力",
                name.as_str(),
                "この PIN コードを接続先の機器で入力してください",
                Some(pin.clone()),
                "",
            ),
            Request::Display(BluetoothAgentDisplay::Passkey { passkey, .. }, name) => (
                Icon::BluetoothOn,
                "パスキーを入力",
                name.as_str(),
                "この数字を接続先の機器で入力してください",
                Some(format!("{passkey:06}")),
                "",
            ),
        };
        let panel = cx.entity().downgrade();
        div()
            .id("control-auth-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(22.))
            .occlude()
            .flex()
            .justify_center()
            .items_center()
            .p(px(12.))
            .bg(rgba(0x090a14b8))
            .child(
                column()
                    .id("control-auth-dialog")
                    .role(Role::Dialog)
                    .aria_label(title)
                    .track_focus(&self.focus)
                    .max_h_full()
                    .overflow_y_scroll()
                    .w_full()
                    .max_w(px(338.))
                    .p(px(15.))
                    .gap_2()
                    .rounded(px(17.))
                    .border_1()
                    .border_color(rgba(0xdce9ff36))
                    .bg(rgba(0x27283dfc))
                    .on_key_down(move |event, _, cx| {
                        if event.keystroke.key == "enter"
                            && let Some(panel) = panel.upgrade()
                        {
                            cx.stop_propagation();
                            panel.update(cx, |panel, cx| panel.submit_prompt(cx));
                        }
                    })
                    .child(
                        row().gap_2().child(icon.render(SECONDARY, 21.)).child(
                            div()
                                .min_w_0()
                                .text_size(px(16.))
                                .font_weight(FontWeight::BOLD)
                                .child(title),
                        ),
                    )
                    .child(caption(name.to_owned()).text_color(rgb(SECONDARY)))
                    .child(div().text_color(rgb(MUTED)).child(details))
                    .when_some(code, |sheet, code| {
                        sheet.child(
                            div()
                                .rounded_lg()
                                .py_1()
                                .text_center()
                                .text_size(px(25.))
                                .font_weight(FontWeight::BOLD)
                                .bg(rgba(0x0c0d1880))
                                .text_color(rgb(PRIMARY))
                                .child(code),
                        )
                    })
                    .children(self.fields.iter().map(|field| {
                        column()
                            .gap_1()
                            .child(caption(field.read(cx).label))
                            .child(field.clone())
                    }))
                    .when_some(self.error, |sheet, error| {
                        sheet.child(div().text_color(rgb(DANGER)).child(error))
                    })
                    .child(
                        row()
                            .justify_end()
                            .gap_2()
                            .child(
                                action(
                                    cx,
                                    true,
                                    "cancel-auth",
                                    "キャンセル",
                                    |panel, _, cx| {
                                        panel.dismiss_prompt(cx);
                                    },
                                )
                                .bg(rgba(0xffffff0e))
                                .child("キャンセル"),
                            )
                            .when(!confirm.is_empty(), |row| {
                                row.child(
                                    action(cx, true, "submit-auth", confirm, |panel, _, cx| {
                                        panel.submit_prompt(cx)
                                    })
                                    .bg(rgba(0xcba6f735))
                                    .child(confirm),
                                )
                            }),
                    ),
            )
    }
}

impl Drop for Prompt {
    fn drop(&mut self) {
        match &self.request {
            Request::Wifi(request) => request.cancel(),
            Request::Bluetooth(request, _) => match request {
                BluetoothAgentRequest::PinCode { responder, .. } => {
                    let _ = responder.respond(PinCodeAnswer::reject());
                }
                BluetoothAgentRequest::Passkey { responder, .. } => {
                    let _ = responder.respond(PasskeyAnswer::reject());
                }
                BluetoothAgentRequest::Confirmation { responder, .. } => {
                    let _ = responder.respond(ConfirmationAnswer::Reject);
                }
                BluetoothAgentRequest::Authorization { responder, .. } => {
                    let _ = responder.respond(AuthorizationAnswer::Reject);
                }
            },
            Request::Display(..) => {}
        }
    }
}

enum Submission {
    Sent,
    Unavailable,
    KeepOpen,
}

impl ControlCenter {
    pub(super) fn close_prompt(&mut self, cx: &mut Context<Self>) -> Option<Page> {
        let prompt = self.prompt.take()?;
        for field in &prompt.fields {
            field.update(cx, |field, _| drop(field.take()));
        }
        self.focus_pending = true;
        Some(prompt.page())
    }

    fn submit_prompt(&mut self, cx: &mut Context<Self>) {
        match self.prompt.as_mut().map(|prompt| prompt.submit(cx)) {
            Some(Submission::Sent) => {
                self.close_prompt(cx);
            }
            Some(Submission::Unavailable) => {
                self.dismiss_prompt(cx);
                self.show_error("認証を続けられません。もう一度接続してください", cx);
            }
            _ => {}
        }
        cx.notify();
    }
}

fn parse_passkey(value: &str) -> Option<PasskeyAnswer> {
    if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    PasskeyAnswer::provide(value.parse().ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passkeys_require_six_ascii_digits_but_allow_leading_zeroes() {
        assert!(parse_passkey("000123").is_some());
        assert!(parse_passkey("123").is_none());
        assert!(parse_passkey("+12345").is_none());
        assert!(parse_passkey("１２３４５６").is_none());
    }
}

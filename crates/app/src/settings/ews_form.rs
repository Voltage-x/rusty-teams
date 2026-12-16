use gpui_kit::component::input::{Input, InputContentType, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::rows::{control_row, stacked_field, text_button, toggle_row};
use crate::app_state::AppState;
use crate::i18n::tr;
use crate::theme;

/// Settings > Calendar > Exchange (on-prem): EWS URL, username, password and a read-only
/// connection check. The password goes to the OS keyring, never to the database.
pub struct EwsForm {
    app: Entity<AppState>,
    url: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    show_form: bool,
}

impl EwsForm {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let account = app.read(cx).ews_calendar();
        let url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://mail.example.com/EWS/Exchange.asmx")
        });
        let username = cx.new(|cx| InputState::new(window, cx));
        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |input, cx| input.toggle_masked(window, cx));
        if let Some(account) = &account {
            let url_value = account.url.clone();
            let user_value = account.username.clone();
            url.update(cx, |input, cx| input.set_value(&url_value, window, cx));
            username.update(cx, |input, cx| input.set_value(&user_value, window, cx));
        }
        EwsForm {
            app,
            url,
            username,
            password,
            show_form: account.is_none(),
        }
    }
}

impl Render for EwsForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let account = self.app.read(cx).ews_calendar();
        let mut body = v_flex().w_full().gap(px(8.)).child(control_row(
            tr("settings.calendar.ews_title"),
            tr("settings.calendar.ews_hint"),
            div(),
        ));
        if let Some(account) = &account {
            let toggle_app = self.app.clone();
            let enabled = account.enabled;
            body = body.child(
                toggle_row(
                    "settings-ews-enabled",
                    tr("settings.calendar.ews_enabled"),
                    tr("settings.calendar.ews_enabled_detail"),
                    theme::text_muted(),
                    enabled,
                )
                .on_click(move |_, _, cx| {
                    toggle_app.update(cx, |state, cx| state.set_ews_calendar_enabled(!enabled, cx))
                }),
            );
            let disconnect = self.app.clone();
            let change = cx.entity().clone();
            let summary = format!("{} · {}", account.username, account.url);
            body = body.child(control_row(
                summary,
                tr("settings.calendar.ews_title"),
                h_flex()
                    .gap_2()
                    .child(
                        text_button("settings-ews-change", tr("settings.calendar.ews_change"))
                            .on_click(move |_, _, cx| {
                                change.update(cx, |form, cx| {
                                    form.show_form = true;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        text_button(
                            "settings-ews-disconnect",
                            tr("settings.calendar.disconnect"),
                        )
                        .on_click(move |_, _, cx| {
                            disconnect.update(cx, |state, cx| state.disconnect_ews_calendar(cx))
                        }),
                    ),
            ));
        }
        if self.show_form {
            let test_app = self.app.clone();
            let connect_app = self.app.clone();
            let url_input = self.url.clone();
            let user_input = self.username.clone();
            let pass_input = self.password.clone();
            let test_url = self.url.clone();
            let test_user = self.username.clone();
            let test_pass = self.password.clone();
            let hide = cx.entity().clone();
            body = body
                .child(stacked_field(
                    tr("settings.calendar.ews_url"),
                    "",
                    Input::new(&self.url),
                ))
                .child(stacked_field(
                    tr("settings.calendar.ews_username"),
                    "",
                    Input::new(&self.username),
                ))
                .child(stacked_field(
                    tr("settings.calendar.ews_password"),
                    "",
                    Input::new(&self.password)
                        .content_type(InputContentType::Password)
                        .mask_toggle(),
                ))
                .child(control_row(
                    tr("settings.calendar.ews_title"),
                    "",
                    h_flex()
                        .gap_2()
                        .child(
                            text_button("settings-ews-test", tr("settings.calendar.ews_test"))
                                .on_click(move |_, _, cx| {
                                    let url = test_url.read(cx).value().to_string();
                                    let username = test_user.read(cx).value().to_string();
                                    let password = test_pass.read(cx).value().to_string();
                                    test_app.update(cx, |state, cx| {
                                        state.test_ews_calendar(url, username, password, cx)
                                    });
                                }),
                        )
                        .child(
                            text_button(
                                "settings-ews-connect",
                                tr("settings.calendar.ews_connect"),
                            )
                            .on_click(move |_, _, cx| {
                                let url = url_input.read(cx).value().to_string();
                                let username = user_input.read(cx).value().to_string();
                                let password = pass_input.read(cx).value().to_string();
                                connect_app.update(cx, |state, cx| {
                                    state.connect_ews_calendar(url, username, password, cx)
                                });
                            }),
                        )
                        .child(
                            text_button("settings-ews-cancel", tr("common.cancel")).on_click(
                                move |_, _, cx| {
                                    hide.update(cx, |form, cx| {
                                        form.show_form = false;
                                        cx.notify();
                                    });
                                },
                            ),
                        ),
                ));
        } else if account.is_none() {
            let show = cx.entity().clone();
            body = body.child(control_row(
                tr("settings.calendar.ews_title"),
                tr("settings.calendar.ews_hint"),
                text_button("settings-ews-show", tr("settings.calendar.ews_connect")).on_click(
                    move |_, _, cx| {
                        show.update(cx, |form, cx| {
                            form.show_form = true;
                            cx.notify();
                        });
                    },
                ),
            ));
        }
        body
    }
}

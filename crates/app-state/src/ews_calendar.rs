//! On-prem Exchange calendar over EWS.
//!
//! Kept out of the Teams/session plane: its own account, its own HTTPS client, its own
//! keyring entry. The rest of the app only sees ordinary [`CalendarEvent`]s tagged
//! [`CalendarSource::Ews`].

use std::sync::Arc;

use chatsvc::{CalendarEvent, CalendarSource, EventAttendee, Repeat, ResponseType, ShowAs};
use chrono::{DateTime, Utc};
use gpui_kit::Context;
use store::{EwsAccount, Store};

use crate::app_state::{AppEvent, AppState};
use crate::call::CallLauncher;
use crate::call::schedule::MeetingDraft;

pub fn account(store: &Store) -> Option<EwsAccount> {
    store::load_ews_account(store)
}

pub fn enabled(store: &Store) -> bool {
    account(store).is_some_and(|account| account.enabled)
}

/// Reads the visible range. Fails with a message that is safe to show and to log.
pub async fn fetch_events(
    store: Arc<Store>,
    account: EwsAccount,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<CalendarEvent>, String> {
    let client = client(&account).await?;
    let events = client.calendar_view(from, to).await.map_err(describe)?;
    Ok(events
        .into_iter()
        .map(|event| to_calendar_event(&account, event))
        .collect())
}

pub async fn event_details(store: Arc<Store>, id: String) -> Result<ews::Event, String> {
    let account = account(&store).ok_or_else(no_account)?;
    let client = client(&account).await?;
    client.item(&id).await.map_err(describe)
}

/// New meetings are Teams meetings: mint the join link first, then put it on the Exchange
/// item and send the invites. Nothing is written to Google or CalDAV while EWS is on.
pub async fn create_meeting(
    launcher: Arc<CallLauncher>,
    draft: MeetingDraft,
    store: Arc<Store>,
) -> Result<(), String> {
    if draft.repeat != Repeat::Never {
        return Err(app_base::ui_locale::tr("calls.meeting.err_ews_repeat"));
    }
    let event = launcher.resolve_new_event(draft).await?;
    let account = account(&store).ok_or_else(no_account)?;
    let client = client(&account).await?;
    let join_url = launcher.create_meet_now(&event.subject).await?;
    let meeting = ews::NewMeeting {
        subject: event.subject,
        start: event.start,
        end: event.end,
        body_html: meeting_body(&event.details, &join_url),
        location: join_url,
        show_as: map_show_as_to_ews(event.show_as),
        attendees: event
            .attendees
            .into_iter()
            .map(|attendee| ews::MeetingAttendee {
                name: attendee.name,
                address: attendee.address,
            })
            .collect(),
    };
    client
        .create_meeting(&meeting)
        .await
        .map(|_| ())
        .map_err(describe)
}

fn meeting_body(details: &str, join_url: &str) -> String {
    let mut html = String::new();
    for line in details.lines() {
        if line.trim().is_empty() {
            continue;
        }
        html.push_str(&html_escape(line));
        html.push_str("<br>");
    }
    html.push_str(&format!(
        "<p><a href=\"{}\">Join the meeting</a></p>",
        html_escape(join_url)
    ));
    html
}

fn text_to_html(text: &str) -> String {
    text.lines()
        .map(html_escape)
        .collect::<Vec<_>>()
        .join("<br>")
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn apply_details(event: &mut CalendarEvent, detail: &ews::Event) {
    if let Some(html) = &detail.body_html {
        event.body_html = Some(html.clone());
    }
    if let Some(text) = &detail.body_text {
        event.body_preview = Some(preview_of(text));
        if event.body_html.is_none() {
            event.body_html = Some(text_to_html(text));
        }
    }
    if let Some(preview) = detail
        .preview
        .as_deref()
        .filter(|preview| !preview.is_empty())
    {
        event.body_preview = Some(preview.to_owned());
    }
    if let Some(minutes) = detail.reminder_minutes {
        event.reminders = vec![minutes];
    }
    if let Some(location) = &detail.location {
        event.location = Some(location.clone());
    }
    if !detail.attendees.is_empty() {
        event.attendees = detail
            .attendees
            .iter()
            .map(|attendee| EventAttendee {
                name: attendee.name.clone(),
                address: attendee.address.clone(),
                response: map_response(attendee.response),
                required: attendee.required,
            })
            .collect();
    }
    if event.join_url.is_none() {
        event.join_url = detail.join_url.clone();
    }
    event.online = event.online || event.join_url.is_some();
    event.cancelled |= detail.cancelled;
    event.series |= detail.series();
    if event.series_master_id.is_none() {
        event.series_master_id = detail.series_master_id.clone();
    }
    if event.ical_uid.is_none() {
        event.ical_uid = detail.uid.clone();
    }
}

async fn client(account: &EwsAccount) -> Result<ews::Client, String> {
    let username = account.username.clone();
    let password = tokio::task::spawn_blocking(move || store::load_ews_password(&username))
        .await
        .map_err(|_| no_password())?
        .ok_or_else(no_password)?;
    ews::Client::new(&account.url, &account.username, &password).map_err(describe)
}

/// Keeps EWS fault text out of the UI and the diagnostics: it may name the mailbox or
/// addresses. The error kind is enough to act on.
fn describe(error: ews::Error) -> String {
    match error {
        ews::Error::Unauthorized => app_base::ui_locale::tr("settings.calendar.ews_unauthorized"),
        ews::Error::Tls(_) => app_base::ui_locale::tr("settings.calendar.ews_tls_failed"),
        ews::Error::Network(_) => app_base::ui_locale::tr("settings.calendar.ews_network_failed"),
        ews::Error::InsecureUrl => app_base::ui_locale::tr("settings.calendar.ews_https"),
        ews::Error::InvalidUrl => app_base::ui_locale::tr("settings.calendar.ews_url_invalid"),
        ews::Error::Forbidden(code) | ews::Error::Http(code) => app_base::ui_locale::tr_with(
            "settings.calendar.ews_http",
            &[("code", code.to_string().as_str())],
        ),
        ews::Error::Fault(_) | ews::Error::Protocol(_) => {
            app_base::ui_locale::tr("settings.calendar.ews_failed")
        }
    }
}

fn to_calendar_event(account: &EwsAccount, source: ews::Event) -> CalendarEvent {
    let join_url = source.join_url.clone();
    let series = source.series();
    CalendarEvent {
        object_id: source.id,
        subject: source.subject,
        start: source.start,
        end: source.end,
        all_day: source.all_day,
        cancelled: source.cancelled,
        online: join_url.is_some() || source.is_online_meeting,
        join_url,
        organizer_name: source.organizer_name,
        organizer_address: source.organizer_address,
        ical_uid: source.uid,
        response: map_response(source.response),
        show_as: map_show_as(source.show_as),
        source: CalendarSource::Ews,
        account_id: Some(account.username.clone()),
        sources: vec![CalendarSource::Ews],
        location: source.location,
        body_preview: source
            .preview
            .or_else(|| source.body_text.as_deref().map(preview_of)),
        body_html: source.body_html,
        series,
        series_master_id: source.series_master_id,
        attendees: source
            .attendees
            .into_iter()
            .map(|attendee| EventAttendee {
                name: attendee.name,
                address: attendee.address,
                response: map_response(attendee.response),
                required: attendee.required,
            })
            .collect(),
        reminders: source
            .reminder_minutes
            .map(|minutes| vec![minutes])
            .unwrap_or_default(),
        ..CalendarEvent::default()
    }
}

fn map_response(response: ews::Response) -> ResponseType {
    match response {
        ews::Response::Organizer => ResponseType::Organizer,
        ews::Response::Accepted => ResponseType::Accepted,
        ews::Response::Tentative => ResponseType::Tentative,
        ews::Response::Declined => ResponseType::Declined,
        ews::Response::NotResponded => ResponseType::NotResponded,
    }
}

fn map_show_as(show_as: ews::ShowAs) -> ShowAs {
    match show_as {
        ews::ShowAs::Free => ShowAs::Free,
        ews::ShowAs::Tentative => ShowAs::Tentative,
        ews::ShowAs::Busy => ShowAs::Busy,
        ews::ShowAs::OutOfOffice => ShowAs::OutOfOffice,
        ews::ShowAs::WorkingElsewhere => ShowAs::WorkingElsewhere,
    }
}

fn map_show_as_to_ews(show_as: ShowAs) -> ews::ShowAs {
    match show_as {
        ShowAs::Free => ews::ShowAs::Free,
        ShowAs::Tentative => ews::ShowAs::Tentative,
        ShowAs::Busy => ews::ShowAs::Busy,
        ShowAs::OutOfOffice => ews::ShowAs::OutOfOffice,
        ShowAs::WorkingElsewhere => ews::ShowAs::WorkingElsewhere,
    }
}

fn preview_of(text: &str) -> String {
    let flattened = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flattened.chars().take(200).collect()
}

fn no_account() -> String {
    app_base::ui_locale::tr("settings.calendar.ews_failed")
}

fn no_password() -> String {
    app_base::ui_locale::tr("settings.calendar.ews_no_password")
}

impl AppState {
    pub fn ews_calendar(&self) -> Option<EwsAccount> {
        account(&self.store)
    }

    pub fn apply_ews_event_details(
        &mut self,
        event_key: &str,
        details: &ews::Event,
        cx: &mut Context<Self>,
    ) {
        for event in self
            .calendar_week
            .events
            .iter_mut()
            .chain(self.calendar_events.iter_mut())
        {
            if event.object_id == event_key {
                apply_details(event, details);
            }
        }
        cx.emit(AppEvent::CallHistory);
        cx.notify();
    }

    /// Checks a connection without saving anything.
    pub fn test_ews_calendar(
        &mut self,
        url: String,
        username: String,
        password: String,
        cx: &mut Context<Self>,
    ) {
        let (url, username) = (url.trim().to_owned(), username.trim().to_owned());
        if url.is_empty() || username.is_empty() || password.is_empty() {
            self.raise_notice(
                app_base::ui_locale::tr("settings.calendar.ews_fields_required"),
                None,
                cx,
            );
            return;
        }
        let testing = crate::runtime::spawn(async move {
            let client = ews::Client::new(&url, &username, &password).map_err(describe)?;
            client.test_connection().await.map_err(describe)
        });
        cx.spawn(async move |this, cx| {
            let notice = match testing.await {
                Ok(Ok(count)) => app_base::ui_locale::tr_with(
                    "settings.calendar.ews_test_ok",
                    &[("count", count.to_string().as_str())],
                ),
                Ok(Err(error)) => format!(
                    "{} {error}",
                    app_base::ui_locale::tr("settings.calendar.ews_test_failed")
                ),
                Err(_) => app_base::ui_locale::tr("settings.calendar.ews_test_failed"),
            };
            this.update(cx, |state, cx| state.raise_notice(notice, None, cx))
                .ok();
        })
        .detach();
    }

    /// Tests, then saves the account and its password in the OS keyring.
    pub fn connect_ews_calendar(
        &mut self,
        url: String,
        username: String,
        password: String,
        cx: &mut Context<Self>,
    ) {
        let (url, username) = (url.trim().to_owned(), username.trim().to_owned());
        if url.is_empty() || username.is_empty() || password.is_empty() {
            self.raise_notice(
                app_base::ui_locale::tr("settings.calendar.ews_fields_required"),
                None,
                cx,
            );
            return;
        }
        let store = self.store.clone();
        let connecting = crate::runtime::spawn(async move {
            let client = ews::Client::new(&url, &username, &password).map_err(describe)?;
            client.test_connection().await.map_err(describe)?;
            let save_store = store.clone();
            let account = EwsAccount {
                url,
                username: username.clone(),
                enabled: true,
            };
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let previous = store::load_ews_account(&save_store);
                if !store::save_ews_password(&username, &password) {
                    return Err("keyring".to_owned());
                }
                if let Err(error) = store::save_ews_account(&save_store, &account) {
                    store::delete_ews_password(&username);
                    return Err(error.to_string());
                }
                if let Some(previous) = previous.filter(|old| old.username != username) {
                    store::delete_ews_password(&previous.username);
                }
                Ok(())
            })
            .await
            .map_err(|_| "keyring".to_owned())?
        });
        cx.spawn(async move |this, cx| match connecting.await {
            Ok(Ok(())) => {
                this.update(cx, |state, cx| {
                    state.raise_notice(
                        app_base::ui_locale::tr("settings.calendar.ews_connected"),
                        None,
                        cx,
                    );
                    state.forget_calendar_cache();
                    state.refresh_calendar(cx);
                    if state.calendar_week.start.is_some() {
                        state.load_calendar_week(cx);
                    }
                })
                .ok();
            }
            Ok(Err(error)) => {
                let notice = format!(
                    "{} {error}",
                    app_base::ui_locale::tr("settings.calendar.ews_failed")
                );
                this.update(cx, |state, cx| state.raise_notice(notice, None, cx))
                    .ok();
            }
            Err(_) => {
                this.update(cx, |state, cx| {
                    state.raise_notice(
                        app_base::ui_locale::tr("settings.calendar.ews_failed"),
                        None,
                        cx,
                    )
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn set_ews_calendar_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(mut account) = store::load_ews_account(&self.store) else {
            return;
        };
        account.enabled = enabled;
        if let Err(error) = store::save_ews_account(&self.store, &account) {
            log::warn!("ews calendar setting not saved: {error}");
            return;
        }
        self.forget_calendar_cache();
        self.refresh_calendar(cx);
        if self.calendar_week.start.is_some() {
            self.load_calendar_week(cx);
        }
    }

    pub fn disconnect_ews_calendar(&mut self, cx: &mut Context<Self>) {
        let Some(account) = store::load_ews_account(&self.store) else {
            return;
        };
        if let Err(error) = store::forget_ews_account(&self.store) {
            log::warn!("ews calendar setting not removed: {error}");
            return;
        }
        store::delete_ews_password(&account.username);
        self.forget_calendar_cache();
        self.refresh_calendar(cx);
        if self.calendar_week.start.is_some() {
            self.load_calendar_week(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    fn account() -> EwsAccount {
        EwsAccount {
            url: "https://mail.example.invalid/EWS/Exchange.asmx".into(),
            username: "me@example.invalid".into(),
            enabled: true,
        }
    }

    fn source() -> ews::Event {
        ews::Event {
            id: "AAMk-item".into(),
            subject: "Planning".into(),
            start: Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 12, 15, 9, 30, 0).unwrap(),
            is_meeting: true,
            is_online_meeting: true,
            is_recurring: true,
            item_type: "Occurrence".into(),
            join_url: Some("https://teams.microsoft.com/l/meetup-join/19%3ameeting_x".into()),
            show_as: ews::ShowAs::Tentative,
            response: ews::Response::Accepted,
            attendees: vec![ews::Attendee {
                name: "Ivy".into(),
                address: Some("ivy@example.invalid".into()),
                required: true,
                response: ews::Response::Accepted,
            }],
            ..ews::Event::default()
        }
    }

    #[test]
    fn an_ews_event_keeps_its_source_and_fields() {
        let event = to_calendar_event(&account(), source());
        assert_eq!(event.source, CalendarSource::Ews);
        assert_eq!(event.sources, vec![CalendarSource::Ews]);
        assert_eq!(event.account_id.as_deref(), Some("me@example.invalid"));
        assert_eq!(event.object_id, "AAMk-item");
        assert!(event.online);
        assert_eq!(
            event.join_url.as_deref(),
            Some("https://teams.microsoft.com/l/meetup-join/19%3ameeting_x")
        );
        assert!(event.series);
        assert_eq!(event.response, ResponseType::Accepted);
        assert_eq!(event.show_as, ShowAs::Tentative);
        assert_eq!(event.attendees.len(), 1);
        assert_eq!(event.attendees[0].name, "Ivy");
    }

    #[test]
    fn the_meeting_body_escapes_details_and_carries_the_join_link() {
        let body = meeting_body(
            "<b>Agenda</b> & notes\nsecond",
            "https://teams.microsoft.com/l/meetup-join/abc?x=1&y=2",
        );
        assert!(body.contains("&lt;b&gt;Agenda&lt;/b&gt; &amp; notes<br>second<br>"));
        assert!(
            body.contains(r#"href="https://teams.microsoft.com/l/meetup-join/abc?x=1&amp;y=2""#)
        );
    }

    #[test]
    fn details_fill_the_body_attendees_and_join_link() {
        let mut event = to_calendar_event(&account(), source());
        event.join_url = None;
        event.online = false;
        event.attendees.clear();
        let detail = ews::Event {
            body_html: Some("<p>Join here</p>".into()),
            preview: Some("Join here".into()),
            location: Some("Room 1".into()),
            join_url: Some("https://teams.cloud.microsoft/l/meetup-join/y".into()),
            attendees: vec![ews::Attendee {
                name: "No Mail".into(),
                address: None,
                required: false,
                response: ews::Response::Tentative,
            }],
            ..source()
        };
        apply_details(&mut event, &detail);
        assert_eq!(event.body_html.as_deref(), Some("<p>Join here</p>"));
        assert_eq!(event.body_preview.as_deref(), Some("Join here"));
        assert_eq!(event.location.as_deref(), Some("Room 1"));
        assert_eq!(
            event.join_url.as_deref(),
            Some("https://teams.cloud.microsoft/l/meetup-join/y")
        );
        assert!(event.online);
        assert_eq!(event.attendees.len(), 1);
        assert_eq!(event.attendees[0].address, None);
        assert!(!event.attendees[0].required);
    }
}

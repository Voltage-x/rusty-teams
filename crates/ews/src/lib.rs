//! Minimal Exchange Web Services client for an on-premises mailbox.
//!
//! Only the calendar reads this app needs: Basic auth over TLS, `FindItem` with a
//! `CalendarView`, and `GetItem` for one item's details. No autodiscover and no writes.

mod xml;

use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use quick_xml::escape::escape;
use xml::Node;

const EWS_URL_HINT: &str = "the EWS URL must start with https://";
const MAX_ITEMS: usize = 1000;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{EWS_URL_HINT}")]
    InsecureUrl,
    #[error("the EWS URL is not valid")]
    InvalidUrl,
    #[error("EWS sign-in was rejected (HTTP 401)")]
    Unauthorized,
    #[error("EWS refused the request (HTTP {0})")]
    Forbidden(u16),
    #[error("EWS answered HTTP {0}")]
    Http(u16),
    #[error("EWS TLS failed: {0}")]
    Tls(String),
    #[error("EWS network failed: {0}")]
    Network(String),
    #[error("EWS fault: {0}")]
    Fault(String),
    #[error("EWS answer could not be read: {0}")]
    Protocol(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShowAs {
    Free,
    Tentative,
    #[default]
    Busy,
    OutOfOffice,
    WorkingElsewhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Response {
    Organizer,
    Accepted,
    Tentative,
    Declined,
    #[default]
    NotResponded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingAttendee {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMeeting {
    pub subject: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub body_html: String,
    pub location: String,
    pub show_as: ShowAs,
    pub attendees: Vec<MeetingAttendee>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attendee {
    pub name: String,
    pub address: Option<String>,
    pub required: bool,
    pub response: Response,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    pub change_key: Option<String>,
    pub subject: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub all_day: bool,
    pub cancelled: bool,
    pub is_meeting: bool,
    pub is_online_meeting: bool,
    pub is_recurring: bool,
    pub item_type: String,
    pub organizer_name: Option<String>,
    pub organizer_address: Option<String>,
    pub location: Option<String>,
    pub preview: Option<String>,
    pub body_html: Option<String>,
    pub body_text: Option<String>,
    pub join_url: Option<String>,
    pub show_as: ShowAs,
    pub response: Response,
    pub series_master_id: Option<String>,
    pub uid: Option<String>,
    pub reminder_minutes: Option<u32>,
    pub attendees: Vec<Attendee>,
}

impl Event {
    /// True for an occurrence or exception of a series, or a recurring master.
    pub fn series(&self) -> bool {
        self.is_recurring || self.item_type != "Single"
    }
}

/// One mailbox's EWS endpoint. Holds the Basic auth header and a pooled HTTPS client.
pub struct Client {
    http: reqwest::Client,
    url: String,
    auth: String,
}

impl Client {
    pub fn new(url: &str, username: &str, password: &str) -> Result<Self, Error> {
        let url = url.trim();
        if !url.starts_with("https://") {
            return Err(Error::InsecureUrl);
        }
        Self::with_url(url, username, password)
    }

    fn with_url(url: &str, username: &str, password: &str) -> Result<Self, Error> {
        if url.is_empty() || username.is_empty() {
            return Err(Error::InvalidUrl);
        }
        ensure_crypto_provider();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("rusty-teams")
            .build()
            .map_err(|error| Error::Network(error.to_string()))?;
        let credentials =
            base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
        Ok(Client {
            http,
            url: url.to_owned(),
            auth: format!("Basic {credentials}"),
        })
    }

    /// Reads the calendar for the signed-in user; returns the item count.
    pub async fn test_connection(&self) -> Result<usize, Error> {
        let now = Utc::now();
        Ok(self
            .calendar_view(now, now + chrono::Duration::days(7))
            .await?
            .len())
    }

    /// Every calendar item in `[from, to)`, with the fields the grid draws.
    pub async fn calendar_view(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Event>, Error> {
        let start = from.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let end = to.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let body = format!(
            r#"<m:FindItem Traversal="Shallow">
  <m:ItemShape>
    <t:BaseShape>Default</t:BaseShape>
    <t:AdditionalProperties>
      <t:FieldURI FieldURI="calendar:IsAllDayEvent"/>
      <t:FieldURI FieldURI="calendar:IsCancelled"/>
      <t:FieldURI FieldURI="calendar:IsRecurring"/>
      <t:FieldURI FieldURI="calendar:MyResponseType"/>
      <t:FieldURI FieldURI="calendar:IsMeeting"/>
      <t:FieldURI FieldURI="calendar:IsOnlineMeeting"/>
      <t:FieldURI FieldURI="calendar:UID"/>
    </t:AdditionalProperties>
  </m:ItemShape>
  <m:CalendarView StartDate="{start}" EndDate="{end}" MaxEntriesReturned="{MAX_ITEMS}"/>
  <m:ParentFolderIds><t:DistinguishedFolderId Id="calendar"/></m:ParentFolderIds>
</m:FindItem>"#
        );
        let answer = self.post(&envelope(&body)).await?;
        let root = xml::parse(&answer).map_err(Error::Protocol)?;
        let message = response_message(&root, "FindItemResponse")?;
        let Some(items) = message.find("Items") else {
            return Ok(Vec::new());
        };
        Ok(items
            .children
            .iter()
            .filter(|child| is_item(child))
            .filter_map(event_from)
            .collect())
    }

    /// One item with its body and attendees.
    pub async fn item(&self, id: &str) -> Result<Event, Error> {
        let id = escape(id);
        let body = format!(
            r#"<m:GetItem>
  <m:ItemShape><t:BaseShape>AllProperties</t:BaseShape></m:ItemShape>
  <m:ItemIds><t:ItemId Id="{id}"/></m:ItemIds>
</m:GetItem>"#
        );
        let answer = self.post(&envelope(&body)).await?;
        let root = xml::parse(&answer).map_err(Error::Protocol)?;
        let message = response_message(&root, "GetItemResponse")?;
        let Some(items) = message.find("Items") else {
            return Err(Error::Protocol("the answer has no items".to_owned()));
        };
        items
            .children
            .iter()
            .find(|child| is_item(child))
            .and_then(event_from)
            .ok_or_else(|| Error::Protocol("the answer has no calendar item".to_owned()))
    }

    /// Creates a calendar item and, with attendees, sends the invites.
    pub async fn create_meeting(&self, meeting: &NewMeeting) -> Result<String, Error> {
        let answer = self.post(&envelope(&create_item_body(meeting))).await?;
        let root = xml::parse(&answer).map_err(Error::Protocol)?;
        created_item_id(&root)
    }

    async fn post(&self, body: &str) -> Result<String, Error> {
        let response = self
            .http
            .post(&self.url)
            .header(reqwest::header::AUTHORIZATION, &self.auth)
            .header(reqwest::header::CONTENT_TYPE, "text/xml; charset=utf-8")
            .body(body.to_owned())
            .send()
            .await
            .map_err(classify)?;
        let status = response.status();
        let text = response.text().await.map_err(classify)?;
        if status.as_u16() == 401 {
            return Err(Error::Unauthorized);
        }
        if let Ok(root) = xml::parse(&text) {
            if let Some(fault) = root.child("Body").and_then(|body| body.child("Fault")) {
                return Err(Error::Fault(fault_text(fault)));
            }
            if let Some(message) = root
                .child("Body")
                .and_then(|body| body.child_ending("ResponseMessage"))
            {
                let code = message.text_of("ResponseCode").unwrap_or_default();
                if !code.is_empty() && code != "NoError" {
                    let text = message.text_of("MessageText").unwrap_or_default();
                    return Err(Error::Fault(format!("{code}: {text}")));
                }
            }
        }
        if !status.is_success() {
            return Err(match status.as_u16() {
                403 => Error::Forbidden(403),
                code => Error::Http(code),
            });
        }
        Ok(text)
    }
}

fn ensure_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

fn classify(error: reqwest::Error) -> Error {
    let text = error.to_string();
    let lowered = text.to_ascii_lowercase();
    if lowered.contains("certificate")
        || lowered.contains("tls")
        || lowered.contains("handshake")
        || lowered.contains("invalid peer")
    {
        return Error::Tls(text);
    }
    if error.is_timeout() {
        return Error::Network("the EWS server did not answer in time".to_owned());
    }
    Error::Network(text)
}

fn envelope(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types" xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages">
  <soap:Header>
    <t:RequestServerVersion Version="Exchange2013"/>
    <t:TimeZoneContext><t:TimeZoneDefinition Id="UTC"/></t:TimeZoneContext>
  </soap:Header>
  <soap:Body>{body}</soap:Body>
</soap:Envelope>"#
    )
}

fn response_message<'a>(root: &'a Node, response: &str) -> Result<&'a Node, Error> {
    let body = root
        .child("Body")
        .ok_or_else(|| Error::Protocol("the answer has no SOAP body".to_owned()))?;
    if let Some(fault) = body.child("Fault") {
        return Err(Error::Fault(fault_text(fault)));
    }
    let response = body
        .child(response)
        .ok_or_else(|| Error::Protocol(format!("the answer has no {response}")))?;
    let messages = response
        .child("ResponseMessages")
        .ok_or_else(|| Error::Protocol("the answer has no response messages".to_owned()))?;
    let message = messages
        .children
        .iter()
        .find(|child| child.name.ends_with("ResponseMessage"))
        .ok_or_else(|| Error::Protocol("the answer has no response message".to_owned()))?;
    let code = message.text_of("ResponseCode").unwrap_or("NoError");
    if code != "NoError" {
        let text = message.text_of("MessageText").unwrap_or_default();
        return Err(Error::Fault(format!("{code}: {text}")));
    }
    Ok(message)
}

fn created_item_id(root: &Node) -> Result<String, Error> {
    let message = response_message(root, "CreateItemResponse")?;
    message
        .find("Items")
        .and_then(|items| items.children.iter().find(|child| is_item(child)))
        .and_then(|item| item.child("ItemId"))
        .and_then(|id| id.attr("Id"))
        .map(str::to_owned)
        .ok_or_else(|| Error::Protocol("the created item has no id".to_owned()))
}

fn create_item_body(meeting: &NewMeeting) -> String {
    let invitations = if meeting.attendees.is_empty() {
        r#" SendMeetingInvitations="SendToNone""#
    } else {
        r#" SendMeetingInvitations="SendToAllAndSaveCopy""#
    };
    let attendees = meeting
        .attendees
        .iter()
        .map(|attendee| {
            format!(
                "<t:Attendee><t:Mailbox><t:Name>{}</t:Name><t:EmailAddress>{}</t:EmailAddress></t:Mailbox></t:Attendee>",
                escape(&attendee.name),
                escape(&attendee.address)
            )
        })
        .collect::<String>();
    let attendees = if attendees.is_empty() {
        String::new()
    } else {
        format!("<t:RequiredAttendees>{attendees}</t:RequiredAttendees>")
    };
    let start = meeting.start.format("%Y-%m-%dT%H:%M:%SZ");
    let end = meeting.end.format("%Y-%m-%dT%H:%M:%SZ");
    format!(
        r#"<m:CreateItem{invitations}>
  <m:Items>
    <t:CalendarItem>
      <t:Subject>{}</t:Subject>
      <t:Body BodyType="HTML">{}</t:Body>
      <t:Start>{start}</t:Start>
      <t:End>{end}</t:End>
      <t:Location>{}</t:Location>
      <t:LegacyFreeBusyStatus>{}</t:LegacyFreeBusyStatus>
      {attendees}
    </t:CalendarItem>
  </m:Items>
  <m:SavedItemFolderId><t:DistinguishedFolderId Id="calendar"/></m:SavedItemFolderId>
</m:CreateItem>"#,
        escape(&meeting.subject),
        escape(&meeting.body_html),
        escape(&meeting.location),
        show_as_value(meeting.show_as)
    )
}

fn show_as_value(show_as: ShowAs) -> &'static str {
    match show_as {
        ShowAs::Free => "Free",
        ShowAs::Tentative => "Tentative",
        ShowAs::Busy => "Busy",
        ShowAs::OutOfOffice => "OOF",
        ShowAs::WorkingElsewhere => "WorkingElsewhere",
    }
}

fn fault_text(fault: &Node) -> String {
    fault
        .text_of("faultstring")
        .or_else(|| fault.find("Message").map(Node::text_value))
        .unwrap_or("unknown fault")
        .to_owned()
}

fn is_item(node: &Node) -> bool {
    matches!(node.name.as_str(), "CalendarItem" | "Message" | "Item")
}

fn event_from(node: &Node) -> Option<Event> {
    let id_node = node.child("ItemId")?;
    let id = id_node.attr("Id")?.to_owned();
    let start = parse_time(node.text_of("Start")?)?;
    let end = parse_time(node.text_of("End")?)?;
    let organizer = node
        .child("Organizer")
        .and_then(|node| node.child("Mailbox"));
    let (body_text, body_html) = body_of(node);
    let preview = node
        .text_of("Preview")
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .or_else(|| body_text.as_deref().map(preview_of));
    let mut event = Event {
        id,
        change_key: id_node.attr("ChangeKey").map(str::to_owned),
        subject: node.text_of("Subject").unwrap_or_default().to_owned(),
        start,
        end,
        all_day: flag(node, "IsAllDayEvent"),
        cancelled: flag(node, "IsCancelled"),
        is_meeting: flag(node, "IsMeeting"),
        is_online_meeting: flag(node, "IsOnlineMeeting"),
        is_recurring: flag(node, "IsRecurring"),
        item_type: node
            .text_of("CalendarItemType")
            .unwrap_or("Single")
            .to_owned(),
        organizer_name: organizer
            .and_then(|mailbox| mailbox.text_of("Name"))
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        organizer_address: organizer
            .and_then(|mailbox| mailbox.text_of("EmailAddress"))
            .filter(|address| !address.is_empty())
            .map(str::to_owned),
        location: node
            .text_of("Location")
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        preview,
        body_html,
        body_text,
        join_url: None,
        show_as: show_as(node.text_of("LegacyFreeBusyStatus")),
        response: response_type(node.text_of("MyResponseType")),
        series_master_id: node
            .child("RecurringMasterId")
            .and_then(|master| master.attr("Id"))
            .map(str::to_owned),
        uid: node
            .text_of("UID")
            .filter(|uid| !uid.is_empty())
            .map(str::to_owned),
        reminder_minutes: node
            .text_of("ReminderMinutesBeforeStart")
            .and_then(|minutes| minutes.parse().ok()),
        attendees: attendees_of(node),
    };
    if event.series_master_id.is_none() && event.item_type == "RecurringMaster" {
        event.series_master_id = Some(event.id.clone());
    }
    event.join_url = teams_join_url(&event);
    Some(event)
}

fn body_of(node: &Node) -> (Option<String>, Option<String>) {
    let Some(body) = node.child("Body") else {
        return (None, None);
    };
    let text = body.text_value().to_owned();
    if text.is_empty() {
        return (None, None);
    }
    if body
        .attr("BodyType")
        .is_some_and(|kind| kind.eq_ignore_ascii_case("html"))
    {
        (None, Some(text))
    } else {
        (Some(text), None)
    }
}

fn preview_of(text: &str) -> String {
    let flattened = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flattened.chars().take(200).collect()
}

fn flag(node: &Node, name: &str) -> bool {
    node.text_of(name)
        .is_some_and(|text| text.eq_ignore_ascii_case("true"))
}

fn show_as(value: Option<&str>) -> ShowAs {
    match value {
        Some("Free") => ShowAs::Free,
        Some("Tentative") => ShowAs::Tentative,
        Some("OOF") => ShowAs::OutOfOffice,
        Some("WorkingElsewhere") => ShowAs::WorkingElsewhere,
        _ => ShowAs::Busy,
    }
}

fn response_type(value: Option<&str>) -> Response {
    match value {
        Some("Organizer") => Response::Organizer,
        Some("Accepted") => Response::Accepted,
        Some("Tentative") => Response::Tentative,
        Some("Declined") => Response::Declined,
        _ => Response::NotResponded,
    }
}

fn attendees_of(node: &Node) -> Vec<Attendee> {
    let mut attendees = Vec::new();
    for (container, required) in [("RequiredAttendees", true), ("OptionalAttendees", false)] {
        let Some(list) = node.child(container) else {
            continue;
        };
        for attendee in list.children_named("Attendee") {
            let Some(mailbox) = attendee.child("Mailbox") else {
                continue;
            };
            attendees.push(Attendee {
                name: mailbox.text_of("Name").unwrap_or_default().to_owned(),
                address: mailbox
                    .text_of("EmailAddress")
                    .filter(|address| !address.is_empty())
                    .map(str::to_owned),
                required,
                response: response_type(attendee.text_of("ResponseType")),
            });
        }
    }
    attendees
}

/// The Teams join link, wherever the invitation put it: body, location or preview.
fn teams_join_url(event: &Event) -> Option<String> {
    [
        event.body_text.as_deref(),
        event.body_html.as_deref(),
        event.location.as_deref(),
        event.preview.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find_map(first_teams_link)
}

fn first_teams_link(text: &str) -> Option<String> {
    for token in text.split(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | '[' | ']')
    }) {
        let url = token.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | ')' | ']'));
        if !url.starts_with("https://") {
            continue;
        }
        let lowered = url.to_ascii_lowercase();
        if lowered.contains("teams.microsoft.com/l/meetup-join")
            || lowered.contains("teams.cloud.microsoft/l/meetup-join")
            || lowered.contains("teams.microsoft.com/meet/")
            || lowered.contains("teams.live.com/meet/")
        {
            return Some(url.to_owned());
        }
    }
    None
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    if let Ok(time) = DateTime::parse_from_rfc3339(value) {
        return Some(time.with_timezone(&Utc));
    }
    if let Ok(time) = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(time.and_utc());
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIND_ANSWER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
  <s:Body>
    <m:FindItemResponse xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types">
      <m:ResponseMessages>
        <m:FindItemResponseMessage ResponseClass="Success">
          <m:ResponseCode>NoError</m:ResponseCode>
          <m:RootFolder TotalItemsInView="1" IncludesLastItemInRange="true">
            <t:Items>
              <t:CalendarItem>
                <t:ItemId Id="AAMk-item" ChangeKey="CQ-1"/>
                <t:Subject>Planning</t:Subject>
                <t:Preview>Agenda for the week and the Teams link.</t:Preview>
                <t:UID>uid-1</t:UID>
                <t:Start>2026-12-15T09:00:00Z</t:Start>
                <t:End>2026-12-15T09:30:00Z</t:End>
                <t:IsAllDayEvent>false</t:IsAllDayEvent>
                <t:LegacyFreeBusyStatus>Busy</t:LegacyFreeBusyStatus>
                <t:Location>Room 1</t:Location>
                <t:IsMeeting>true</t:IsMeeting>
                <t:IsRecurring>false</t:IsRecurring>
                <t:CalendarItemType>Single</t:CalendarItemType>
                <t:MyResponseType>Organizer</t:MyResponseType>
                <t:IsOnlineMeeting>true</t:IsOnlineMeeting>
                <t:Organizer>
                  <t:Mailbox>
                    <t:Name>Mara</t:Name>
                    <t:EmailAddress>mara@example.invalid</t:EmailAddress>
                  </t:Mailbox>
                </t:Organizer>
              </t:CalendarItem>
            </t:Items>
          </m:RootFolder>
        </m:FindItemResponseMessage>
      </m:ResponseMessages>
    </m:FindItemResponse>
  </s:Body>
</s:Envelope>"#;

    const GET_ANSWER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
  <s:Body>
    <m:GetItemResponse xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types">
      <m:ResponseMessages>
        <m:GetItemResponseMessage ResponseClass="Success">
          <m:ResponseCode>NoError</m:ResponseCode>
          <m:Items>
            <t:CalendarItem>
              <t:ItemId Id="AAMk-item"/>
              <t:Subject>Planning</t:Subject>
              <t:Start>2026-12-15T09:00:00Z</t:Start>
              <t:End>2026-12-15T09:30:00Z</t:End>
              <t:Body BodyType="HTML">&lt;p&gt;Join &lt;a href="https://teams.microsoft.com/l/meetup-join/19%3ameeting_x?context=y"&gt;here&lt;/a&gt;&lt;/p&gt;</t:Body>
              <t:MyResponseType>Accepted</t:MyResponseType>
              <t:RequiredAttendees>
                <t:Attendee>
                  <t:Mailbox>
                    <t:Name>Ivy</t:Name>
                    <t:EmailAddress>ivy@example.invalid</t:EmailAddress>
                  </t:Mailbox>
                  <t:ResponseType>Accepted</t:ResponseType>
                </t:Attendee>
              </t:RequiredAttendees>
              <t:OptionalAttendees>
                <t:Attendee>
                  <t:Mailbox>
                    <t:Name>No Mail</t:Name>
                  </t:Mailbox>
                  <t:ResponseType>Tentative</t:ResponseType>
                </t:Attendee>
              </t:OptionalAttendees>
            </t:CalendarItem>
          </m:Items>
        </m:GetItemResponseMessage>
      </m:ResponseMessages>
    </m:GetItemResponse>
  </s:Body>
</s:Envelope>"#;

    const CREATE_ANSWER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
  <s:Body>
    <m:CreateItemResponse xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types">
      <m:ResponseMessages>
        <m:CreateItemResponseMessage ResponseClass="Success">
          <m:ResponseCode>NoError</m:ResponseCode>
          <m:Items>
            <t:CalendarItem>
              <t:ItemId Id="new-item" ChangeKey="CK-1"/>
            </t:CalendarItem>
          </m:Items>
        </m:CreateItemResponseMessage>
      </m:ResponseMessages>
    </m:CreateItemResponse>
  </s:Body>
</s:Envelope>"#;

    const FAULT_ANSWER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
  <s:Body>
    <s:Fault>
      <faultcode>s:Client</faultcode>
      <faultstring>The mailbox is unavailable.</faultstring>
    </s:Fault>
  </s:Body>
</s:Envelope>"#;

    fn parse_find() -> Vec<Event> {
        let root = xml::parse(FIND_ANSWER).unwrap();
        let message = response_message(&root, "FindItemResponse").unwrap();
        message
            .find("Items")
            .unwrap()
            .children
            .iter()
            .filter(|child| is_item(child))
            .filter_map(event_from)
            .collect()
    }

    #[test]
    fn a_calendar_item_carries_the_grid_fields() {
        let events = parse_find();
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.id, "AAMk-item");
        assert_eq!(event.subject, "Planning");
        assert_eq!(event.start.to_rfc3339(), "2026-12-15T09:00:00+00:00");
        assert!(!event.all_day);
        assert!(event.is_meeting);
        assert!(event.is_online_meeting);
        assert_eq!(event.show_as, ShowAs::Busy);
        assert_eq!(event.response, Response::Organizer);
        assert_eq!(event.organizer_name.as_deref(), Some("Mara"));
        assert_eq!(event.uid.as_deref(), Some("uid-1"));
        assert_eq!(event.location.as_deref(), Some("Room 1"));
        assert_eq!(
            event.preview.as_deref(),
            Some("Agenda for the week and the Teams link.")
        );
    }

    #[test]
    fn get_item_reads_the_body_attendees_and_join_link() {
        let root = xml::parse(GET_ANSWER).unwrap();
        let message = response_message(&root, "GetItemResponse").unwrap();
        let event = message
            .find("Items")
            .unwrap()
            .children
            .iter()
            .find(|child| is_item(child))
            .and_then(event_from)
            .unwrap();
        assert_eq!(
            event.body_html.as_deref(),
            Some(
                r#"<p>Join <a href="https://teams.microsoft.com/l/meetup-join/19%3ameeting_x?context=y">here</a></p>"#
            )
        );
        assert_eq!(
            event.join_url.as_deref(),
            Some("https://teams.microsoft.com/l/meetup-join/19%3ameeting_x?context=y")
        );
        assert_eq!(event.response, Response::Accepted);
        assert_eq!(event.attendees.len(), 2);
        assert_eq!(event.attendees[0].name, "Ivy");
        assert_eq!(event.attendees[0].response, Response::Accepted);
        assert!(event.attendees[0].required);
        assert_eq!(event.attendees[1].address, None);
        assert_eq!(event.attendees[1].response, Response::Tentative);
        assert!(!event.attendees[1].required);
    }

    #[test]
    fn a_soap_fault_becomes_the_error_message() {
        let root = xml::parse(FAULT_ANSWER).unwrap();
        let error = response_message(&root, "FindItemResponse").unwrap_err();
        assert_eq!(error.to_string(), "EWS fault: The mailbox is unavailable.");
    }

    #[test]
    fn creating_a_meeting_asks_for_invitations_and_escapes_text() {
        let meeting = NewMeeting {
            subject: "Planning & review".into(),
            start: Utc::now(),
            end: Utc::now() + chrono::Duration::hours(1),
            body_html: "<p>Join <b>here</b></p>".into(),
            location: "https://teams.microsoft.com/l/meetup-join/abc?context=1".into(),
            show_as: ShowAs::Tentative,
            attendees: vec![MeetingAttendee {
                name: "Ivy".into(),
                address: "ivy@example.invalid".into(),
            }],
        };
        let body = create_item_body(&meeting);
        assert!(body.contains(r#"SendMeetingInvitations="SendToAllAndSaveCopy""#));
        assert!(body.contains("Planning &amp; review"));
        assert!(body.contains("&lt;p&gt;Join &lt;b&gt;here&lt;/b&gt;&lt;/p&gt;"));
        assert!(body.contains("<t:RequiredAttendees>"));
        assert!(body.contains("ivy@example.invalid"));
        assert!(body.contains("<t:LegacyFreeBusyStatus>Tentative</t:LegacyFreeBusyStatus>"));
        assert!(body.contains(r#"<m:SavedItemFolderId><t:DistinguishedFolderId Id="calendar"/>"#));

        let mut appointment = meeting.clone();
        appointment.attendees.clear();
        let body = create_item_body(&appointment);
        assert!(body.contains(r#"SendMeetingInvitations="SendToNone""#));
        assert!(!body.contains("<t:RequiredAttendees>"));
    }

    #[test]
    fn a_created_item_returns_its_id() {
        let root = xml::parse(CREATE_ANSWER).unwrap();
        assert_eq!(created_item_id(&root).unwrap(), "new-item");
    }

    #[test]
    fn a_teams_link_is_taken_from_surrounding_text() {
        assert_eq!(
            first_teams_link("Join here: https://teams.microsoft.com/l/meetup-join/abc?context=1."),
            Some("https://teams.microsoft.com/l/meetup-join/abc?context=1".to_owned())
        );
        assert_eq!(
            first_teams_link("https://example.invalid/meetup-join"),
            None
        );
    }

    #[tokio::test]
    async fn find_item_posts_basic_auth_and_parses_the_answer() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0_u8; 2048];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
                if request_complete(&buffer) {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&buffer).into_owned();
            let body = FIND_ANSWER;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            request
        });
        let client = Client::with_url(
            &format!("http://{address}/EWS/Exchange.asmx"),
            "user@example.invalid",
            "secret",
        )
        .unwrap();
        let events = client
            .calendar_view(Utc::now(), Utc::now() + chrono::Duration::days(7))
            .await
            .unwrap();
        assert_eq!(events.len(), 1);
        let request = server.await.unwrap();
        let lowered = request.to_ascii_lowercase();
        assert!(lowered.contains("authorization: basic "));
        assert!(request.contains("<m:FindItem"));
        assert!(request.contains("TimeZoneDefinition Id=\"UTC\""));
    }

    fn request_complete(buffer: &[u8]) -> bool {
        let Some(header_end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
            return false;
        };
        let headers = String::from_utf8_lossy(&buffer[..header_end]);
        let length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        buffer.len() >= header_end + 4 + length
    }
}

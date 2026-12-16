---
status: proposed
date: 2026-12-15
---

# ADR 0056: The on-prem Exchange calendar is read over EWS

## Context

The work account's mailbox is Exchange 2019 on-premises (the corporate on-prem server). The existing
calendar source asks `teams.cloud.microsoft` for the mailbox calendar and Microsoft Graph for
mailbox settings; both answer 401/404 for this mailbox, because Graph only serves Exchange Online
mailboxes. IMAP (already used for mail research) has no calendar.

The server does run EWS at `https://<server>/EWS/Exchange.asmx` (OWA 15.2.1748.39,
`X-WSSecurity-Enabled: True`) and advertises `Negotiate, NTLM, Basic`. A read-only probe found that
Basic auth works when the username is the UPN (`user@example.com`) or `DOMAIN\user`; the bare
short name is rejected, and Windows integrated auth returned a different, empty calendar view. The
capabilities include `IDLE`, `MOVE`, `UIDPLUS`, but no `CONDSTORE`/`QRESYNC`.

Options considered:

- change the Teams/Graph gateway: the 401 is the Office365 backend refusing an on-prem mailbox, so a
  different host does not help;
- use Windows integrated auth only: works on this machine but returned no events and is
  Windows-only;
- read over EWS with an own account, password in the OS keyring: works read-only today and is
  cross-platform with the same platform trust store as the native HTTP client.

## Decision

- Add a protocol crate `crates/ews`: Basic auth over HTTPS, `FindItem` with a `CalendarView` for the
  visible range, and `GetItem` for one item's body and attendees. No autodiscover, no writes yet.
- Add a separate account in Settings > Calendar > Exchange (on-prem): EWS URL, username (UPN or
  `DOMAIN\user`), password in the OS keyring (`rusty-teams.ews`), an enable switch and a read-only
  "Test connection". The account is stored under its own `calendar.ews` meta key, not in
  `CalendarAccounts`, so the rest of the calendar code does not change shape.
- Tag the events with a new `CalendarSource::Ews` ("Exchange"). While the source is on it replaces
  the Graph mailbox source; turning it off restores the previous behaviour. Other sources (Google,
  CalDAV, ICS) keep working.
- Reuse the existing calendar cache and poll: the grid loads the visible range, the agenda and
  reminders load seven days every five minutes.
- Keep the integration surface small: `load_calendar_week`, `calendar_loop`, the calendar peek
  details, the settings page and the source enum. Everything else is new files.
- A new meeting is a Teams meeting: mint a Meet-now join link first, then create the Exchange item
  over EWS with that link and the invites. The read slice is first; the create path is part of the
  same feature branch.

## Consequences

- The calendar works without a Graph calendar for an on-prem mailbox, on Windows, Linux and macOS.
  TLS trust comes from the platform store, so the corporate CA is used; there is no
  "ignore certificate" switch.
- The password is in the OS keyring, never in SQLite, logs or diagnostics. Diagnostics record source
  counts and error kinds only.
- Read costs one `FindItem` per grid/agenda load (at most 1000 items per answer) and one `GetItem`
  when a card is opened. A mailbox with more than 1000 items in one view is truncated until paging
  is added.
- No edit, delete, RSVP, recurrence creation, shared mailboxes, free/busy or room lookup in this
  slice. Deleting an EWS event from the app returns "not available yet" instead of calling Graph.
- This is a `feat`, so the PR gate needs an issue labelled `status: accepted`. The upstream
  repository currently has issues disabled; the maintainer has to decide how that gate is met.

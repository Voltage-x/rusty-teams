//! Opt-in live check. Set EWS_URL, EWS_USERNAME and EWS_PASSWORD and run:
//! `cargo test -p ews --test live -- --ignored --nocapture`

use chrono::Utc;
use ews::Client;

#[tokio::test]
#[ignore = "needs a real EWS endpoint and credentials"]
async fn the_calendar_can_be_read() {
    let url = std::env::var("EWS_URL").expect("EWS_URL");
    let username = std::env::var("EWS_USERNAME").expect("EWS_USERNAME");
    let password = std::env::var("EWS_PASSWORD").expect("EWS_PASSWORD");
    let client = Client::new(&url, &username, &password).expect("client");
    let now = Utc::now();
    let events = client
        .calendar_view(now, now + chrono::Duration::days(7))
        .await
        .expect("calendar view");
    println!("calendar_view: {} items", events.len());
    if let Some(first) = events.first() {
        let detail = client.item(&first.id).await.expect("get item");
        println!(
            "first item: all_day={} attendees={} body={}",
            detail.all_day,
            detail.attendees.len(),
            detail.body_html.is_some() || detail.body_text.is_some()
        );
    }
}

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::store::Store;

/// Local settings for the on-prem Exchange calendar. The password stays in the OS keyring.
pub const EWS_CALENDAR_KEY: &str = "calendar.ews";
const EWS_SERVICE: &str = "rusty-teams.ews";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EwsAccount {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub enabled: bool,
}

pub fn load_ews_account(store: &Store) -> Option<EwsAccount> {
    let raw = store.meta(EWS_CALENDAR_KEY).ok().flatten()?;
    if raw.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

pub fn save_ews_account(store: &Store, account: &EwsAccount) -> Result<()> {
    let raw = serde_json::to_string(account).unwrap_or_default();
    store.set_meta(EWS_CALENDAR_KEY, &raw)
}

pub fn forget_ews_account(store: &Store) -> Result<()> {
    store.set_meta(EWS_CALENDAR_KEY, "")
}

pub fn load_ews_password(username: &str) -> Option<String> {
    if username.is_empty() {
        return None;
    }
    with_entry(username, |entry| entry.get_password())
}

pub fn save_ews_password(username: &str, password: &str) -> bool {
    with_entry(username, |entry| entry.set_password(password)).is_some()
}

pub fn delete_ews_password(username: &str) {
    let _ = with_entry(username, |entry| match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error),
    });
}

/// Secret Service's sync API drives its own runtime; keep every keyring call off the
/// Tokio runtime and never wait for a prompt from a caller that holds the turn.
fn with_entry<T: Send>(
    account: &str,
    operation: impl FnOnce(keyring::Entry) -> std::result::Result<T, keyring::Error> + Send,
) -> Option<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let _turn = crate::try_keyring_lock();
                keyring::Entry::new(EWS_SERVICE, account)
                    .and_then(operation)
                    .ok()
            })
            .join()
            .ok()
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_settings_roundtrip_without_a_password() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(load_ews_account(&store), None);
        let account = EwsAccount {
            url: "https://mail.example.invalid/EWS/Exchange.asmx".into(),
            username: "me@example.invalid".into(),
            enabled: true,
        };
        save_ews_account(&store, &account).unwrap();
        assert_eq!(load_ews_account(&store), Some(account));
        let raw = store.meta(EWS_CALENDAR_KEY).unwrap().unwrap();
        assert!(!raw.contains("password"));
        forget_ews_account(&store).unwrap();
        assert_eq!(load_ews_account(&store), None);
    }
}

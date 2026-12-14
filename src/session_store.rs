//! Remember only the login cookies in the desktop Secret Service, never in a file.
use crate::api::Session;
use keyring::{Entry, Error};

pub fn load() -> Result<Option<Session>, String> {
    load_entry(&entry()?)
}

pub fn save(session: &Session) -> Result<(), String> {
    save_entry(&entry()?, session)
}

pub fn clear() -> Result<(), String> {
    clear_entry(&entry()?)
}

fn entry() -> Result<Entry, String> {
    Entry::new("com.sapiens.tapeur", "x-session").map_err(store_error)
}

fn load_entry(entry: &Entry) -> Result<Option<Session>, String> {
    match entry.get_password() {
        Ok(saved) => Session::from_saved(&saved).map(Some),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(store_error(error)),
    }
}

fn save_entry(entry: &Entry, session: &Session) -> Result<(), String> {
    entry
        .set_password(&session.to_saved()?)
        .map_err(store_error)
}

fn clear_entry(entry: &Entry) -> Result<(), String> {
    match entry.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(error) => Err(store_error(error)),
    }
}

fn store_error(error: Error) -> String {
    // Backend errors can include credential contents; never format or log them.
    match error {
        Error::NoStorageAccess(_) => "Desktop keyring is locked or access was denied. Unlock it in Passwords and Keys, then retry.",
        Error::PlatformFailure(_) => "Desktop Secret Service is unavailable. Start or unlock your keyring, then retry.",
        Error::BadEncoding(_) => "Saved sign-in is unreadable. Sign in again or forget the saved sign-in.",
        Error::Ambiguous(_) => "Multiple saved sign-ins match Tapeur. Resolve duplicate com.sapiens.tapeur entries in Passwords and Keys, then retry.",
        _ => "Desktop keyring operation failed. Check Passwords and Keys, then retry; no plaintext fallback was used.",
    }.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring::mock::MockCredential;

    fn mock_entry() -> Entry {
        Entry::new_with_credential(Box::new(MockCredential::default()))
    }

    #[test]
    fn missing_roundtrip_and_idempotent_clear() {
        let entry = mock_entry();
        assert!(load_entry(&entry).unwrap().is_none());
        clear_entry(&entry).unwrap();
        let session = Session::from_login("auth_token=fixture; ct0=csrf", "Fixture/1").unwrap();
        save_entry(&entry, &session).unwrap();
        assert_eq!(
            load_entry(&entry).unwrap().unwrap().to_saved().unwrap(),
            session.to_saved().unwrap()
        );
        clear_entry(&entry).unwrap();
        clear_entry(&entry).unwrap();
        assert!(load_entry(&entry).unwrap().is_none());
    }

    #[test]
    fn malformed_data_is_not_deleted() {
        let entry = mock_entry();
        for saved in [
            "not-json-fixture",
            r#"{"version":2,"cookie":"auth_token=fixture; ct0=csrf"}"#,
            r#"{"version":1,"cookie":"auth_token=fixture; ct0=csrf","user_agent":"bad\r\nheader"}"#,
        ] {
            entry.set_password(saved).unwrap();
            assert!(load_entry(&entry).is_err());
            assert_eq!(entry.get_password().unwrap(), saved);
        }
    }

    #[test]
    fn failures_are_sanitized_and_preserve_the_saved_session() {
        let entry = mock_entry();
        let mock: &MockCredential = entry.get_credential().downcast_ref().unwrap();
        let original = Session::parse("auth_token=fixture; ct0=csrf").unwrap();
        let replacement = Session::parse("auth_token=replacement; ct0=csrf").unwrap();
        save_entry(&entry, &original).unwrap();
        for operation in 0..3 {
            mock.set_error(Error::NoStorageAccess(Box::new(std::io::Error::other(
                "private-fixture",
            ))));
            let result = match operation {
                0 => load_entry(&entry).map(|_| ()),
                1 => save_entry(&entry, &replacement),
                _ => clear_entry(&entry),
            };
            let message = result.err().unwrap();
            assert!(message.contains("Unlock"));
            assert!(!message.contains("private-fixture"));
            assert_eq!(entry.get_password().unwrap(), original.to_saved().unwrap());
        }
        mock.set_error(Error::PlatformFailure(Box::new(std::io::Error::other(
            "private-fixture",
        ))));
        let message = load_entry(&entry).err().unwrap();
        assert!(message.contains("unavailable"));
        assert!(!message.contains("private-fixture"));
        assert_eq!(entry.get_password().unwrap(), original.to_saved().unwrap());
    }
}

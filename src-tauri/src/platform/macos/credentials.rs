//! API key storage in the macOS Keychain. The key is never logged.

use crate::platform::{CREDENTIAL_ACCOUNT, Credentials, Result, err};

pub struct MacCredentials {
    service: String,
}

impl Default for MacCredentials {
    fn default() -> Self {
        Self::with_service("vPrompt")
    }
}

impl MacCredentials {
    pub fn with_service(service: &str) -> Self {
        Self { service: service.to_string() }
    }
    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, CREDENTIAL_ACCOUNT).map_err(|e| err("credential entry", e))
    }
}

impl Credentials for MacCredentials {
    fn get(&self) -> Result<Option<String>> {
        match self.entry()?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(err("credential get", e)),
        }
    }
    fn set(&self, key: &str) -> Result<()> {
        self.entry()?.set_password(key).map_err(|e| err("credential set", e))
    }
    fn delete(&self) -> Result<()> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(err("credential delete", e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_service_is_vprompt() {
        assert_eq!(MacCredentials::default().service, "vPrompt");
        assert_eq!(MacCredentials::with_service("x").service, "x");
    }

    #[test]
    #[ignore = "live: touches the Keychain item of service vPrompt-test only"]
    fn credentials_roundtrip_test_service() {
        let c = MacCredentials::with_service("vPrompt-test");
        c.delete().unwrap();
        assert_eq!(c.get().unwrap(), None);
        c.set("dummy-secret").unwrap();
        let got = c.get().unwrap();
        c.delete().unwrap();
        assert_eq!(got.as_deref(), Some("dummy-secret"));
        assert_eq!(c.get().unwrap(), None);
        println!("ok");
    }
}

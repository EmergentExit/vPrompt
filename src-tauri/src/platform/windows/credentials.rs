//! API key storage in Windows Credential Manager. The key is never logged.

use crate::platform::{CREDENTIAL_ACCOUNT, Credentials, Result, err};

pub struct WinCredentials {
    service: String,
}

impl Default for WinCredentials {
    fn default() -> Self {
        Self::with_service("vPrompt")
    }
}

impl WinCredentials {
    pub fn with_service(service: &str) -> Self {
        Self { service: service.to_string() }
    }
    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, CREDENTIAL_ACCOUNT).map_err(|e| err("credential entry", e))
    }
}

impl Credentials for WinCredentials {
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

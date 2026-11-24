//! API key storage (stub: no key stored; writes are refused).

use crate::platform::{Credentials, PlatformError, Result};

pub struct MacCredentials;

impl Credentials for MacCredentials {
    fn get(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn set(&self, _key: &str) -> Result<()> {
        Err(PlatformError("not implemented".into()))
    }
    fn delete(&self) -> Result<()> {
        Err(PlatformError("not implemented".into()))
    }
}

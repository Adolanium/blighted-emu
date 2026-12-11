// SPDX-License-Identifier: GPL-3.0-or-later
//! The launcher tokens in the Windows Credential Manager (Windows only). Each saved server's token
//! is one generic credential of the service [`SETTINGS_DIR`], with the server's launcher API base
//! URL as its user name. The settings file then holds no token.

use keyring_core::api::CredentialStoreApi;
use keyring_core::{Entry, Error};
use windows_native_keyring_store::Store;

use crate::settings::{SETTINGS_DIR, TokenVault};

/// The [`TokenVault`] of the Windows Credential Manager.
pub struct CredentialVault;

impl CredentialVault {
    /// The credential entry of `server`.
    fn entry(server: &str) -> Result<Entry, String> {
        Store::new()
            .and_then(|store| store.build(SETTINGS_DIR, server, None))
            .map_err(|error| error.to_string())
    }
}

impl TokenVault for CredentialVault {
    fn read(&self, server: &str) -> Result<Option<String>, String> {
        match Self::entry(server)?.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn write(&self, server: &str, token: &str) -> Result<(), String> {
        Self::entry(server)?
            .set_password(token)
            .map_err(|error| error.to_string())
    }

    fn forget(&self, server: &str) -> Result<(), String> {
        match Self::entry(server)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

use std::path::Path;

use keyring::v1::{Entry, Error::NoEntry};
use parley::environment::{self, Vars};
use store::{
    Error, Result,
    secrets::{SecretWriter, secret_keys},
};

const SERVICE: &str = "parley";

pub struct Keychain;

impl Keychain {
    /// Reads non-secrets from dotenv and credentials only from the system keychain.
    pub fn load_vars(env_file: &Path) -> (Vars, bool) {
        let mut vars = environment::read(env_file);
        let mut unavailable = false;
        for key in secret_keys() {
            vars.remove(key);
            match Entry::new(SERVICE, key).and_then(|entry| entry.get_password()) {
                Ok(value) => {
                    vars.insert(key.to_owned(), value);
                }
                Err(NoEntry) => {}
                Err(_) => unavailable = true,
            }
        }
        (vars, unavailable)
    }
}

impl SecretWriter for Keychain {
    fn write(&self, key: &str, value: &str) -> Result<()> {
        let entry = Entry::new(SERVICE, key).map_err(|_| Error::SecretStoreUnavailable)?;
        let result = if value.is_empty() {
            match entry.delete_credential() {
                Err(NoEntry) => Ok(()),
                result => result,
            }
        } else {
            entry.set_password(value)
        };
        result.map_err(|_| Error::SecretStoreUnavailable)
    }
}

/// Keychain access failed when loading credentials at startup.
pub struct KeychainUnavailable;

impl gpui::Global for KeychainUnavailable {}

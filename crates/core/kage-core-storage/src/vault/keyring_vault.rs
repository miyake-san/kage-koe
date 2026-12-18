//! `OsKeyringVault`: cofre de segredos no OS keyring (crate `keyring` v3).
//!
//! Service name por perfil (RFC 06 §6: `dev.miyake.kagekoe`); conta = `SecretKey::account_name()`.
//! Os testes automatizados aqui **não** tocam o Keychain real (ficam `#[ignore]`, pedem permissão;
//! o mantenedor roda).

use async_trait::async_trait;
use kage_core_bus::{RedactedSecret, SecretKey, SecretVault, VaultError};
use keyring::Entry;

/// Service name no Keychain (RFC 06 §6 / RFC 07 §1.2.1).
pub const KEYRING_SERVICE: &str = "dev.miyake.kagekoe";

/// Cofre instalado usando o OS keyring.
#[derive(Debug)]
pub struct OsKeyringVault {
    service: String,
}

impl OsKeyringVault {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, key: &SecretKey) -> Result<Entry, VaultError> {
        Entry::new(&self.service, &key.account_name())
            .map_err(|e| VaultError::Backend(format!("keyring: entry: {e}")))
    }

    fn map_err(key: &SecretKey, e: keyring::Error) -> VaultError {
        match e {
            keyring::Error::NoEntry => VaultError::NotFound(key.account_name()),
            other => VaultError::Backend(format!(
                "keyring[{service}:{acct}]: {other}",
                service = "",
                acct = key.account_name()
            )),
        }
    }
}

#[async_trait]
impl SecretVault for OsKeyringVault {
    async fn get(&self, key: &SecretKey) -> Result<RedactedSecret, VaultError> {
        let entry = self.entry(key)?;
        let value = entry.get_password().map_err(|e| Self::map_err(key, e))?;
        Ok(RedactedSecret::new(value))
    }

    async fn set(&self, key: &SecretKey, value: &RedactedSecret) -> Result<(), VaultError> {
        let entry = self.entry(key)?;
        entry
            .set_password(value.expose())
            .map_err(|e| Self::map_err(key, e))
    }

    async fn delete(&self, key: &SecretKey) -> Result<(), VaultError> {
        let entry = self.entry(key)?;
        entry.delete_credential().map_err(|e| Self::map_err(key, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Teste real que TOUCA o Keychain: fica bloqueado até o mantenedor rodar manualmente.
    #[tokio::test]
    #[ignore = "pede permissão do Keychain; o mantenedor roda"]
    async fn os_keyring_roundtrip_on_real_keystore() {
        let vault = OsKeyringVault::new(KEYRING_SERVICE);
        let key = SecretKey::LlmApiKey("teste-mantenedor".into());
        vault
            .set(&key, &RedactedSecret::new("valor-teste".into()))
            .await
            .unwrap();
        let got = vault.get(&key).await.unwrap();
        assert_eq!(got.expose(), "valor-teste");
        vault.delete(&key).await.unwrap();
    }
}

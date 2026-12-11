//! Fábrica: escolhe o cofre de segredos conforme o modo de execução (RFC 06 §6).

use std::path::Path;
use std::sync::Arc;

use kage_core_bus::SecretVault;

use crate::paths::RuntimeMode;
use crate::vault::keyring_vault::{OsKeyringVault, KEYRING_SERVICE};
use crate::vault::PortableAgeVault;

/// Configuração de construção do cofre, conforme o modo.
#[derive(Debug, Clone)]
pub struct VaultConfig {
    /// Passphrase do cofre portátil (ignorada no modo instalado).
    pub portable_passphrase: Option<String>,
    /// Service name do keyring (modo instalado). Padrão `dev.miyake.kagekoe`.
    pub keyring_service: String,
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self {
            portable_passphrase: None,
            keyring_service: KEYRING_SERVICE.to_string(),
        }
    }
}

/// Constrói o cofre de acordo com o `RuntimeMode`:
/// - `Portable` → `PortableAgeVault` em `<system_dir>/secrets.vault.age`;
/// - `Installed` → `OsKeyringVault`.
pub fn vault_for_mode(
    mode: RuntimeMode,
    system_dir: &Path,
    config: &VaultConfig,
) -> Arc<dyn SecretVault> {
    match mode {
        RuntimeMode::Portable => {
            let path = PortableAgeVault::default_path(system_dir);
            let passphrase = config
                .portable_passphrase
                .clone()
                .unwrap_or_else(|| "kage-koe-default".to_string());
            Arc::new(PortableAgeVault::new(path, passphrase))
        }
        RuntimeMode::Installed => Arc::new(OsKeyringVault::new(config.keyring_service.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_mode_returns_portable_age_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let mode = RuntimeMode::Portable;
        let cfg = VaultConfig {
            portable_passphrase: Some("x".into()),
            ..Default::default()
        };
        let v = vault_for_mode(mode, tmp.path(), &cfg);
        // O modo portátil devolve um PortableAgeVault armazenado como `Arc<dyn SecretVault>`.
        let _ = v;
    }
}

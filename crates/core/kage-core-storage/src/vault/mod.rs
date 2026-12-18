//! Cofre de segredos (`SecretVault`), reconciliação RFC 05 + RFC 06.
//!
//! - **`PortableAgeVault`** (modo portátil): arquivo `<root>/_system/secrets.vault.age`
//!   cifrado com `age` por **passphrase** (scrypt). Mapa JSON `key → secret`; escrita
//!   **atômica** (temp + rename). O mapa descriptografado fica só em RAM zeroizável.
//! - **`OsKeyringVault`** (modo instalado): OS keyring via crate `keyring` v3, com um
//!   service name por perfil (`dev.miyake.kagekoe`). Testes que tocam o Keychain são
//!   `#[ignore]` (pedem permissão; o mantenedor roda).
//!
//! A escolha entre os dois segue o `RuntimeMode` (RFC 06 §6): portátil → `PortableAgeVault`,
//! instalado → `OsKeyringVault`.

mod export;
mod keyring_vault;
mod portable;

pub use export::{vault_for_mode, VaultConfig};
pub use keyring_vault::OsKeyringVault;
pub use portable::PortableAgeVault;

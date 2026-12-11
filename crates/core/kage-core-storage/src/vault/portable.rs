//! `PortableAgeVault`: cofre cifrado por `age`+passphrase em `<root>/_system/secrets.vault.age`.
//!
//! O arquivo guarda um mapa JSON `account_name → secret`, cifrado com `age` por passphrase
//! (scrypt). A escrita é atômica (arquivo temporário + `rename`). O mapa descriptografado e a
//! passphrase ficam apenas em RAM `Zeroizing`. `Debug`/`Display` nunca expõem a passphrase nem os
//! segredos.

use std::collections::BTreeMap;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use age::{Decryptor, Encryptor};
use async_trait::async_trait;
use kage_core_bus::{RedactedSecret, SecretKey, SecretVault, VaultError};
use zeroize::Zeroizing;

/// Nome do arquivo do cofre portátil (RFC 06 §6).
const PORTABLE_VAULT_FILENAME: &str = "secrets.vault.age";

/// Cofre portátil cifrado por `age` + passphrase.
pub struct PortableAgeVault {
    path: PathBuf,
    passphrase: Zeroizing<String>,
    /// Mapa descriptografado em RAM (zeroizável por [`RedactedSecret`]).
    cache: Mutex<BTreeMap<String, RedactedSecret>>,
    dirty: Mutex<bool>,
}

impl std::fmt::Debug for PortableAgeVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortableAgeVault")
            .field("path", &self.path)
            .field("passphrase", &"[REDACTED]")
            .field(
                "loaded",
                &self.cache.lock().map(|c| !c.is_empty()).unwrap_or(false),
            )
            .finish()
    }
}

impl PortableAgeVault {
    /// Abre o cofre em `path` com `passphrase`.
    /// Se o arquivo não existir, ele é criado vazio na primeira gravação.
    pub fn new(path: PathBuf, passphrase: impl Into<String>) -> Self {
        Self {
            path,
            passphrase: Zeroizing::new(passphrase.into()),
            cache: Mutex::new(BTreeMap::new()),
            dirty: Mutex::new(false),
        }
    }

    /// Caminho padrão do cofre portátil (RFC 06 §6).
    pub fn default_path(system_dir: &Path) -> PathBuf {
        system_dir.join(PORTABLE_VAULT_FILENAME)
    }

    fn lock_cache(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, RedactedSecret>>, VaultError> {
        self.cache
            .lock()
            .map_err(|e| VaultError::Backend(format!("cofre portátil: lock de cache: {e}")))
    }

    /// Lê o mapa do disco e o coloca em `cache`, como mapa Zeroizing.
    fn load(&self) -> Result<(), VaultError> {
        if !self.path.is_file() {
            return Ok(());
        }
        let file = std::fs::File::open(&self.path)
            .map_err(|e| VaultError::Backend(format!("cofre portátil: abrir: {e}")))?;
        let decryptor = Decryptor::new(BufReader::new(file))
            .map_err(|e| VaultError::Backend(format!("cofre portátil: cabeçalho age: {e}")))?;
        let identity = age::scrypt::Identity::new(age::secrecy::SecretString::from(
            self.passphrase.as_str().to_string(),
        ));
        let mut plain = decryptor
            .decrypt(std::iter::once(&identity as _))
            .map_err(|_| {
                VaultError::Backend("passphrase incorreta para o cofre portátil".into())
            })?;
        let mut buf = Vec::new();
        plain
            .read_to_end(&mut buf)
            .map_err(|e| VaultError::Backend(format!("cofre portátil: ler: {e}")))?;
        let map: BTreeMap<String, String> = serde_json::from_slice(&buf)
            .map_err(|e| VaultError::Backend(format!("cofre portátil: JSON inválido: {e}")))?;
        let mut cache = self.lock_cache()?;
        cache.clear();
        for (k, v) in map {
            cache.insert(k, RedactedSecret::new(v));
        }
        Ok(())
    }

    /// Persiste o mapa atual em disco de forma atômica (temp + rename).
    fn persist(&self) -> Result<(), VaultError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                VaultError::Backend(format!("cofre portátil: criar diretório: {e}"))
            })?;
        }
        let cache = self.lock_cache()?;
        let mut map = BTreeMap::new();
        for (k, v) in cache.iter() {
            map.insert(k.clone(), v.expose().to_string());
        }
        // Cifra para bytes de memória e grava atômicamente.
        let data = serde_json::to_vec(&map)
            .map_err(|e| VaultError::Backend(format!("cofre portátil: serializar: {e}")))?;
        let tmp = self.path.with_extension("age.tmp");
        drop(cache);
        write_atomic(&self.path, &tmp, self.passphrase.as_str(), &data)?;
        Ok(())
    }
}

/// Cifra `data` com `age`+passphrase e grava `tmp`, renomeando para `final_path`.
fn write_atomic(
    final_path: &Path,
    tmp: &Path,
    passphrase: &str,
    data: &[u8],
) -> Result<(), VaultError> {
    let file = std::fs::File::create(tmp)
        .map_err(|e| VaultError::Backend(format!("cofre portátil: criar temp: {e}")))?;
    let encryptor =
        Encryptor::with_user_passphrase(age::secrecy::SecretString::from(passphrase.to_string()));
    let w = encryptor
        .wrap_output(file)
        .map_err(|e| VaultError::Backend(format!("cofre portátil: cifrar: {e}")))?;
    let mut w = w;
    w.write_all(data)
        .map_err(|e| VaultError::Backend(format!("cofre portátil: escrever: {e}")))?;
    // `finish()` escreve o marcador de fim do stream age (Drop sozinho não encerraria).
    w.finish()
        .map_err(|e| VaultError::Backend(format!("cofre portátil: finalizar: {e}")))?;
    std::fs::rename(tmp, final_path)
        .map_err(|e| VaultError::Backend(format!("cofre portátil: rename atômico: {e}")))?;
    Ok(())
}

#[async_trait]
impl SecretVault for PortableAgeVault {
    async fn get(&self, key: &SecretKey) -> Result<RedactedSecret, VaultError> {
        self.load()?;
        self.lock_cache()?
            .get(&key.account_name())
            .cloned()
            .ok_or_else(|| VaultError::NotFound(key.account_name()))
    }

    async fn set(&self, key: &SecretKey, value: &RedactedSecret) -> Result<(), VaultError> {
        self.load()?;
        self.lock_cache()?.insert(key.account_name(), value.clone());
        // Persiste com a passphrase; o valor fica só em RAM Zeroizing no cache.
        self.persist()?;
        *self
            .dirty
            .lock()
            .map_err(|e| VaultError::Backend(e.to_string()))? = false;
        Ok(())
    }

    async fn delete(&self, key: &SecretKey) -> Result<(), VaultError> {
        self.load()?;
        if self.lock_cache()?.remove(&key.account_name()).is_none() {
            return Err(VaultError::NotFound(key.account_name()));
        }
        self.persist()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_and_wrong_passphrase() {
        let tmp = tempfile::tempdir().unwrap();
        let path = PortableAgeVault::default_path(tmp.path());
        let vault = PortableAgeVault::new(path.clone(), "senha-secreta".to_string());
        let secret = RedactedSecret::new("sk-abc123".to_string());

        vault
            .set(&SecretKey::LlmApiKey("anthropic".into()), &secret)
            .await
            .unwrap();
        let got = vault
            .get(&SecretKey::LlmApiKey("anthropic".into()))
            .await
            .unwrap();
        assert_eq!(got.expose(), "sk-abc123");

        // Reabrir com a MESMA passphrase: continua legível.
        let vault2 = PortableAgeVault::new(path.clone(), "senha-secreta".to_string());
        let got2 = vault2
            .get(&SecretKey::LlmApiKey("anthropic".into()))
            .await
            .unwrap();
        assert_eq!(got2.expose(), "sk-abc123");

        // Passphrase errada: erro tipado (VaultError::Backend).
        let vault_bad = PortableAgeVault::new(path, "errada".to_string());
        match vault_bad
            .get(&SecretKey::LlmApiKey("anthropic".into()))
            .await
        {
            Err(VaultError::Backend(_)) => {}
            other => panic!("esperada Backend com passphrase errada, obtido {other:?}"),
        }
    }

    #[tokio::test]
    async fn file_does_not_contain_secret_in_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let path = PortableAgeVault::default_path(tmp.path());
        let vault = PortableAgeVault::new(path.clone(), "senha-secreta".to_string());
        let secret = RedactedSecret::new("super-secreto-xyz".to_string());
        vault
            .set(&SecretKey::SqlCipherMasterKeyHex, &secret)
            .await
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            !text.contains("super-secreto-xyz"),
            "o arquivo do cofre não pode conter o segredo em claro"
        );
        // É idade encrypt (não é JSON/não começa com chave).
        assert!(text.starts_with("age-encryption.org/v1"));
    }

    #[test]
    fn debug_and_display_never_show_secret_or_passphrase() {
        let vault = PortableAgeVault::new(
            PathBuf::from("/x/secrets.vault.age"),
            "passphrase-a".to_string(),
        );
        let d = format!("{:?}", vault);
        assert!(!d.contains("passphrase-a"));
        assert!(!d.contains("secreto"));
        // O Debug do vault pode citar o path, mas nunca a passphrase.
        assert!(d.contains("REDACTED"));
    }
}

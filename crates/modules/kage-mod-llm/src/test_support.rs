//! Apoio a testes (feature `test-support`): cofre em memória e servidor HTTP/1.1 local mínimo.
//! Nada aqui toca rede real nem o Keychain.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use async_trait::async_trait;
use kage_core_bus::{RedactedSecret, SecretKey, SecretVault, VaultError};

/// Cofre em memória que implementa [`SecretVault`].
#[derive(Default)]
pub struct MemoryVault {
    entries: Mutex<HashMap<SecretKey, RedactedSecret>>,
}

impl MemoryVault {
    /// Cofre com `SecretKey::LlmApiKey(provider)` = `value`.
    pub fn with_llm_key(provider: &str, value: &str) -> Self {
        let vault = Self::default();
        vault.put(SecretKey::LlmApiKey(provider.into()), value);
        vault
    }

    pub fn put(&self, key: SecretKey, value: &str) {
        self.lock().insert(key, RedactedSecret::new(value.into()));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SecretKey, RedactedSecret>> {
        self.entries.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[async_trait]
impl SecretVault for MemoryVault {
    async fn get(&self, key: &SecretKey) -> Result<RedactedSecret, VaultError> {
        self.lock()
            .get(key)
            .cloned()
            .ok_or_else(|| VaultError::NotFound(key.account_name()))
    }

    async fn set(&self, key: &SecretKey, value: &RedactedSecret) -> Result<(), VaultError> {
        self.lock().insert(key.clone(), value.clone());
        Ok(())
    }

    async fn delete(&self, key: &SecretKey) -> Result<(), VaultError> {
        self.lock().remove(key);
        Ok(())
    }
}

/// Cofre que sempre falha com o erro escolhido (para testar `Locked` e `Backend`).
pub enum FailingVault {
    Locked,
    /// Falha do backend com esta mensagem (que nunca deve chegar ao erro do cliente).
    Backend(String),
}

impl FailingVault {
    fn error(&self) -> VaultError {
        match self {
            Self::Locked => VaultError::Locked,
            Self::Backend(message) => VaultError::Backend(message.clone()),
        }
    }
}

#[async_trait]
impl SecretVault for FailingVault {
    async fn get(&self, _key: &SecretKey) -> Result<RedactedSecret, VaultError> {
        Err(self.error())
    }

    async fn set(&self, _key: &SecretKey, _value: &RedactedSecret) -> Result<(), VaultError> {
        Err(self.error())
    }

    async fn delete(&self, _key: &SecretKey) -> Result<(), VaultError> {
        Err(self.error())
    }
}

/// Pedido recebido pelo [`MockServer`].
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    /// Caminho com a consulta, como veio na linha do pedido.
    pub target: String,
    /// Cabeçalhos com o nome em minúsculas.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

/// Resposta roteirizada do [`MockServer`].
#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Espera antes de responder (para simular tempo esgotado).
    pub delay: Option<Duration>,
}

impl MockResponse {
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
            delay: None,
        }
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

type Responder = dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync;

/// Servidor HTTP/1.1 local (`127.0.0.1:<porta livre>`), uma conexão por vez, `Connection: close`.
pub struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    /// Sobe o servidor; `responder` decide a resposta de cada pedido.
    pub fn start(
        responder: impl Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
        let addr = listener.local_addr().expect("endereço local");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let responder: Arc<Responder> = Arc::new(responder);
        let handle = {
            let requests = Arc::clone(&requests);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let requests = Arc::clone(&requests);
                    let responder = Arc::clone(&responder);
                    // Uma thread por conexão: um pedido lento não segura os demais.
                    std::thread::spawn(move || serve(stream, &requests, responder.as_ref()));
                }
            })
        };
        Self {
            addr,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    /// Sobe um servidor que sempre devolve a mesma resposta.
    pub fn fixed(response: MockResponse) -> Self {
        Self::start(move |_| response.clone())
    }

    /// `http://127.0.0.1:<porta>`.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn request_count(&self) -> usize {
        self.requests().len()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Acorda o `accept` bloqueado para a thread ver o sinal de parada.
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(mut stream: TcpStream, requests: &Mutex<Vec<RecordedRequest>>, responder: &Responder) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    requests
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(request.clone());
    let response = responder(&request);
    if let Some(delay) = response.delay {
        std::thread::sleep(delay);
    }
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        if response.status < 400 { "OK" } else { "Error" },
        response.body.len()
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(response.body.as_bytes());
    let _ = stream.flush();
}

fn read_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split_whitespace();
    let method = request_line.next()?.to_string();
    let target = request_line.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let content_length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some(RecordedRequest {
        method,
        target,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

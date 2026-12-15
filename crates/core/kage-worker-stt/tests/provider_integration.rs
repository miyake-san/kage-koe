//! Integração do cliente (`WhisperWorkerProvider`, em `kage-core-stt`) com o binário
//! `kage-worker-stt` compilado com o `FakeEngine` (`CARGO_BIN_EXE_kage-worker-stt`).
//!
//! Sem rede, sem modelo real, sem permissões do macOS. Os testes de ciclo de vida usam processos
//! de verdade (`kill(pid, 0)` confirma que o filho sumiu).

#![cfg(unix)]

use std::ffi::OsString;
use std::time::{Duration, Instant};

use kage_core_bus::AudioChannelSource;
use kage_core_router::ProviderFailure;
use kage_core_stt::whisper_worker::{WhisperWorkerConfig, WhisperWorkerProvider};
use kage_core_stt::{SttProvider, SttRequest};
use tempfile::NamedTempFile;

fn worker_binary() -> &'static str {
    env!("CARGO_BIN_EXE_kage-worker-stt")
}

fn request(samples: usize) -> SttRequest {
    SttRequest {
        session_id: uuid::Uuid::new_v4(),
        channel: AudioChannelSource::SystemAudio,
        sample_rate_hz: 16_000,
        pcm_samples: vec![0.0; samples],
        language_hint: None,
        hotwords: vec![],
    }
}

/// Provedor com o `FakeEngine`; `extra` = argumentos adicionais do worker (`--fake-behavior …`).
fn provider(
    model: &NamedTempFile,
    idle: Option<Duration>,
    request_timeout: Duration,
    extra: &[&str],
) -> WhisperWorkerProvider {
    let mut config = WhisperWorkerConfig::new(worker_binary(), model.path());
    config.engine = "fake".to_string();
    config.idle_shutdown = idle;
    // Prazo fixo nos testes (fator 0): o proporcional à duração do áudio tem teste próprio.
    config.request_timeout_base = request_timeout;
    config.request_timeout_factor = 0.0;
    config.init_timeout = Duration::from_secs(20);
    config.terminate_grace = Duration::from_millis(500);
    config.extra_args = extra.iter().map(OsString::from).collect();
    WhisperWorkerProvider::new(config)
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY: `kill(pid, 0)` não envia sinal; só consulta se o processo existe.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Espera até `deadline` pelo sumiço do processo (morto e recolhido).
async fn wait_gone(pid: u32, deadline: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    !pid_alive(pid)
}

#[tokio::test]
async fn ciclo_spawn_inferencia_ocioso_encerrado_e_respawn_transparente() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(
        &model,
        // Folga larga: sob carga o `is_worker_running` logo após o 1º pedido não pode ver a saída.
        Some(Duration::from_millis(1_800)),
        Duration::from_secs(20),
        &[],
    );

    // Lazy spawn: nenhum processo antes do primeiro pedido.
    assert!(!provider.is_worker_running().await);
    assert_eq!(provider.last_spawned_pid(), None);

    // Spawn + inferência.
    let segments = provider
        .transcribe(&request(16_000))
        .await
        .expect("1º pedido");
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].text, "fake[auto]: 16000 amostras a 16000 Hz");
    assert_eq!(segments[0].end_ms, 1_000);
    assert_eq!(segments[0].provider, "whisper-worker");
    assert_eq!(segments[0].channel, AudioChannelSource::SystemAudio);
    assert!(segments[0].is_final);
    assert!(provider.is_worker_running().await);
    let first_pid = provider.last_spawned_pid().expect("pid");

    // Ocioso: o worker sai sozinho (`Child::try_wait` passa a devolver Some).
    let start = Instant::now();
    let mut exited = false;
    while start.elapsed() < Duration::from_secs(10) {
        if !provider.is_worker_running().await {
            exited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(exited, "o worker deveria encerrar por ociosidade");
    assert!(
        start.elapsed() >= Duration::from_millis(1_000),
        "não pode sair antes do prazo de ociosidade"
    );
    assert!(wait_gone(first_pid, Duration::from_secs(5)).await);

    // O pedido seguinte funciona, de forma transparente, num processo novo.
    let again = provider
        .transcribe(&request(8_000))
        .await
        .expect("2º pedido");
    assert_eq!(again[0].text, "fake[auto]: 8000 amostras a 16000 Hz");
    let second_pid = provider.last_spawned_pid().expect("pid");
    assert_ne!(first_pid, second_pid, "deveria ser outro processo");
}

#[tokio::test]
async fn pedidos_sequenciais_reusam_o_mesmo_worker() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(&model, None, Duration::from_secs(20), &[]);
    provider.transcribe(&request(100)).await.unwrap();
    let pid = provider.last_spawned_pid().unwrap();
    for _ in 0..3 {
        provider.transcribe(&request(100)).await.unwrap();
    }
    assert_eq!(provider.last_spawned_pid(), Some(pid), "sem respawn");
    assert_eq!(provider.worker_pid().await, Some(pid));
    assert!(provider.ping().await.unwrap(), "Ping/Pong num worker vivo");
}

#[tokio::test]
async fn pedidos_concorrentes_sao_serializados_sem_misturar_respostas() {
    let model = NamedTempFile::new().unwrap();
    let provider = std::sync::Arc::new(provider(&model, None, Duration::from_secs(20), &[]));
    let mut tasks = Vec::new();
    for n in 1..=6usize {
        let provider = provider.clone();
        tasks.push(tokio::spawn(async move {
            let segments = provider.transcribe(&request(n * 100)).await.unwrap();
            (n, segments)
        }));
    }
    for task in tasks {
        let (n, segments) = task.await.unwrap();
        assert_eq!(
            segments[0].text,
            format!("fake[auto]: {} amostras a 16000 Hz", n * 100)
        );
    }
}

#[tokio::test]
async fn dica_de_idioma_do_pedido_sobrepoe_o_padrao_do_init() {
    let model = NamedTempFile::new().unwrap();
    let mut config = WhisperWorkerConfig::new(worker_binary(), model.path());
    config.engine = "fake".to_string();
    config.language = Some("pt-BR".to_string());
    let provider = WhisperWorkerProvider::new(config);

    let default = provider.transcribe(&request(10)).await.unwrap();
    assert!(
        default[0].text.starts_with("fake[pt]"),
        "{}",
        default[0].text
    );

    let mut en = request(10);
    en.language_hint = Some("en-US".to_string());
    let overridden = provider.transcribe(&en).await.unwrap();
    assert!(
        overridden[0].text.starts_with("fake[en]"),
        "{}",
        overridden[0].text
    );
}

#[tokio::test]
async fn modelo_ausente_e_falha_fatal_tipada() {
    let model = NamedTempFile::new().unwrap();
    let path = model.path().to_path_buf();
    let provider = provider(&model, None, Duration::from_secs(20), &[]);
    drop(model); // apaga o arquivo: o Init do worker não encontra o modelo.
    assert!(!path.exists());

    let result = provider.transcribe(&request(10)).await;
    match result {
        // Fatal do worker vira Unavailable (failover imediato; não Auth, que abriria o circuito
        // por 10 min).
        Err(ProviderFailure::Unavailable(message)) => {
            assert!(message.contains("modelo Whisper indisponível"), "{message}");
            assert!(message.contains("modelo não encontrado"), "{message}");
        }
        other => panic!("esperava Unavailable com mensagem clara, veio {other:?}"),
    }
    assert!(
        !provider.is_worker_running().await,
        "worker com Init falho é descartado"
    );
    if let Some(pid) = provider.last_spawned_pid() {
        assert!(wait_gone(pid, Duration::from_secs(5)).await);
    }
}

#[tokio::test]
async fn worker_que_morre_no_meio_do_pedido_e_falha_retentavel() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(
        &model,
        None,
        Duration::from_secs(20),
        &["--fake-behavior", "crash_on_transcribe"],
    );
    for _ in 0..2 {
        let result = provider.transcribe(&request(100)).await;
        assert!(
            matches!(result, Err(ProviderFailure::Transient(_))),
            "{result:?}"
        );
        assert!(!provider.is_worker_running().await);
    }
    let pid = provider.last_spawned_pid().unwrap();
    assert!(wait_gone(pid, Duration::from_secs(5)).await);
}

#[tokio::test]
async fn worker_travado_estoura_timeout_e_o_filho_e_morto() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(
        &model,
        None,
        Duration::from_millis(600),
        &["--fake-behavior", "hang_on_transcribe"],
    );
    let started = Instant::now();
    let result = provider.transcribe(&request(100)).await;
    assert!(
        matches!(&result, Err(ProviderFailure::Transient(m)) if m.contains("tempo esgotado")),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!provider.is_worker_running().await);
    let pid = provider.last_spawned_pid().unwrap();
    assert!(
        wait_gone(pid, Duration::from_secs(5)).await,
        "o worker travado deveria ter sido morto (SIGTERM)"
    );
}

#[tokio::test]
async fn resposta_corrompida_vira_falha_retentavel_e_mata_o_worker() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(
        &model,
        None,
        Duration::from_secs(20),
        &["--fake-behavior", "corrupt_response"],
    );
    let result = provider.transcribe(&request(100)).await;
    assert!(
        matches!(&result, Err(ProviderFailure::Transient(m)) if m.contains("protocolo")),
        "{result:?}"
    );
    assert!(!provider.is_worker_running().await);
    let pid = provider.last_spawned_pid().unwrap();
    assert!(wait_gone(pid, Duration::from_secs(5)).await);
}

#[tokio::test]
async fn ruido_no_stdout_do_motor_nao_corrompe_o_protocolo() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(
        &model,
        None,
        Duration::from_secs(20),
        &["--fake-behavior", "noisy_stdout"],
    );
    for n in [100usize, 200] {
        let segments = provider
            .transcribe(&request(n))
            .await
            .expect("protocolo intacto");
        assert_eq!(
            segments[0].text,
            format!("fake[auto]: {n} amostras a 16000 Hz")
        );
    }
}

#[tokio::test]
async fn drop_do_provedor_mata_o_filho() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(&model, None, Duration::from_secs(20), &[]);
    provider.transcribe(&request(100)).await.unwrap();
    let pid = provider.last_spawned_pid().unwrap();
    assert!(pid_alive(pid));
    drop(provider);
    assert!(
        wait_gone(pid, Duration::from_secs(5)).await,
        "o Drop não pode deixar o worker órfão"
    );
}

#[tokio::test]
async fn worker_morto_entre_pedidos_e_substituido_de_forma_transparente() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(&model, None, Duration::from_secs(20), &[]);
    provider.transcribe(&request(100)).await.unwrap();
    let pid = provider.last_spawned_pid().unwrap();

    // Mata o worker por fora (SIGKILL), sem avisar o provedor.
    // SAFETY: `pid` é o filho que o próprio provedor criou e que ainda não foi recolhido.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0);

    // Dependendo da corrida, o provedor vê o filho morto antes de escrever (`try_wait`) ou depois
    // (pipe quebrado → refaz uma vez). Nos dois casos o chamador só vê o sucesso.
    let again = provider
        .transcribe(&request(50))
        .await
        .expect("transparente");
    assert_eq!(again[0].text, "fake[auto]: 50 amostras a 16000 Hz");
    assert_ne!(provider.last_spawned_pid(), Some(pid));
}

#[tokio::test]
async fn unload_now_encerra_e_o_proximo_pedido_sobe_outro_worker() {
    let model = NamedTempFile::new().unwrap();
    let provider = provider(&model, None, Duration::from_secs(20), &[]);
    provider.transcribe(&request(100)).await.unwrap();
    let pid = provider.last_spawned_pid().unwrap();

    provider.unload_now().await;
    assert!(!provider.is_worker_running().await);
    assert!(wait_gone(pid, Duration::from_secs(5)).await);

    provider
        .transcribe(&request(100))
        .await
        .expect("sobe outro");
    assert_ne!(provider.last_spawned_pid(), Some(pid));
}

#[tokio::test]
async fn binario_inexistente_e_falha_fatal_sem_travar() {
    let model = NamedTempFile::new().unwrap();
    let mut config = WhisperWorkerConfig::new("/nao/existe/kage-worker-stt", model.path());
    config.engine = "fake".to_string();
    let provider = WhisperWorkerProvider::new(config);
    let result = provider.transcribe(&request(10)).await;
    assert!(
        matches!(result, Err(ProviderFailure::Unavailable(_))),
        "{result:?}"
    );
}

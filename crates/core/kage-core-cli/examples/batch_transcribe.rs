//! Transcrição em lote de uma gravação (exemplo/caminho de hardware), canal por canal.
//!
//! Reutiliza `kage_core_cli::transcription` (lógica de decode/split/VAD/STT) e o motor real de
//! Apple Speech via `kage_core_cli::transcribe`. Cria uma sessão `completed` no workspace e
//! imprime os caminhos de saída.
//!
//! ```bash
//! cargo run -p kage-core-cli --features macos-live --example batch_transcribe -- <audio.wav|audio.flac> [pt-BR]
//! ```
//! Sem o idioma, vale o do `config.toml` (o do mic, nos dois canais).

use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use kage_core_bus::AudioChannelSource;
use kage_core_cli::config::{self, Overrides};
use kage_core_cli::transcribe::AppleBatchSttEngine;
use kage_core_cli::transcription::{self, SttEngine, TranscribeRequest};
use kage_core_storage::{SqliteSessionStore, WorkspacePaths};

fn main() {
    if kage_core_cli::tcc::ensure_responsible_or_exit()
        == kage_core_cli::tcc::Responsibility::Unavailable
    {
        eprintln!("⚠ Não foi possível tornar o processo o responsável no TCC.");
    }
    let mut args = std::env::args().skip(1);
    let Some(input) = args.next().map(PathBuf::from) else {
        eprintln!("uso: batch_transcribe <audio.wav|audio.flac> [pt-BR]");
        std::process::exit(2);
    };
    let exe_dir = std::env::current_exe().ok();
    let exe_dir = exe_dir
        .as_ref()
        .map(|p| kage_core_storage::effective_exe_dir(Some(p), None))
        .unwrap_or_default();
    let default_dir = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Meetings"))
        .unwrap_or_else(|| PathBuf::from("./kage-koe-data"));
    let env_override = std::env::var_os("KAGE_KOE_DATA_DIR").map(PathBuf::from);
    let paths = WorkspacePaths::resolve(&exe_dir, &default_dir, env_override);
    let config = config::load(
        &paths,
        &Overrides {
            language: args.next(),
            ..Overrides::default()
        },
    );
    for warning in &config.warnings {
        eprintln!("⚠ {warning}");
    }
    let locale = config.language.value.clone();
    let store = Arc::new(SqliteSessionStore::open(paths).expect("abrir o store"));

    // Mesma construção do `kage-core transcribe`.
    let sources = vec![
        AudioChannelSource::LocalMic,
        AudioChannelSource::SystemAudio,
    ];
    let engine: Arc<dyn SttEngine> =
        Arc::new(AppleBatchSttEngine::new(&locale, &sources).expect("Apple Speech"));
    let vads = kage_core_cli::transcribe::make_vads(&sources, config.vad_paths().as_ref());

    let out = tokio::runtime::Runtime::new().unwrap().block_on(async {
        transcription::transcribe(
            store.clone(),
            engine,
            TranscribeRequest {
                input_path: input,
                title: Some("Transcrição em lote".into()),
                tags: Vec::new(),
                language: locale,
                mono_channel: AudioChannelSource::SystemAudio,
                started_at: Utc::now(),
            },
            vads,
        )
        .await
        .expect("transcrição")
    });
    println!("✓ Sessão: {}", out.session_id);
    println!("  Pasta:  {}", out.session_dir.display());
    println!("  Transcrição: {}", out.transcript_txt_path.display());
    println!(
        "  Áudio:  {}",
        out.audio_path
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    );
}

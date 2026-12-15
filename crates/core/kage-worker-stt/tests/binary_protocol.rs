//! O binário `kage-worker-stt` falando o protocolo direto por pipes (sem o cliente).
//!
//! Prova que o `stdout` carrega só quadros válidos (mesmo com o motor escrevendo lixo no fd 1),
//! que o worker sai com `Shutdown`, com `stdin` fechado e por ociosidade, e que argumentos
//! inválidos dão código 2.

#![cfg(unix)]

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use kage_worker_stt::protocol::{
    read_message, write_message, ErrorKind, InitParams, Message, TranscribeRequest,
};
use tempfile::NamedTempFile;

fn spawn(args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_kage-worker-stt"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn do kage-worker-stt")
}

fn init(model: &NamedTempFile) -> Message {
    Message::Init(InitParams {
        model_path: model.path().to_string_lossy().into_owned(),
        language: None,
    })
}

fn transcribe(request_id: u64) -> Message {
    Message::Transcribe(TranscribeRequest {
        request_id,
        sample_rate_hz: 16_000,
        language: None,
        pcm_f32: vec![0.0; 1_600],
    })
}

fn wait_exit(child: &mut Child, deadline: Duration) -> Option<std::process::ExitStatus> {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn init_ping_transcribe_shutdown_com_saida_limpa() {
    let model = NamedTempFile::new().unwrap();
    let mut child = spawn(&["--engine", "fake"]);
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    write_message(&mut stdin, &init(&model)).unwrap();
    assert!(matches!(
        read_message(&mut stdout).unwrap().unwrap(),
        Message::Ready { engine } if engine == "fake"
    ));
    write_message(&mut stdin, &Message::Ping).unwrap();
    assert_eq!(read_message(&mut stdout).unwrap().unwrap(), Message::Pong);
    write_message(&mut stdin, &transcribe(11)).unwrap();
    match read_message(&mut stdout).unwrap().unwrap() {
        Message::Result {
            request_id,
            segments,
        } => {
            assert_eq!(request_id, 11);
            assert_eq!(segments[0].end_ms, 100);
        }
        other => panic!("esperava Result, veio {other:?}"),
    }
    write_message(&mut stdin, &Message::Shutdown).unwrap();
    let status = wait_exit(&mut child, Duration::from_secs(10)).expect("deveria sair");
    assert!(status.success());
}

#[test]
fn stdout_so_tem_quadros_validos_mesmo_com_o_motor_sujando_o_fd_1() {
    let model = NamedTempFile::new().unwrap();
    let mut child = spawn(&["--engine", "fake", "--fake-behavior", "noisy_stdout"]);
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();

    write_message(&mut stdin, &init(&model)).unwrap();
    write_message(&mut stdin, &transcribe(1)).unwrap();
    write_message(&mut stdin, &transcribe(2)).unwrap();
    write_message(&mut stdin, &Message::Shutdown).unwrap();

    // Lê o stdout inteiro como quadros: qualquer byte de ruído quebraria o parse.
    let mut frames = Vec::new();
    while let Some(message) = read_message(&mut stdout).expect("stdout só com quadros válidos") {
        frames.push(message);
    }
    assert_eq!(frames.len(), 3, "{frames:?}");
    assert!(matches!(frames[0], Message::Ready { .. }));
    assert!(matches!(frames[1], Message::Result { request_id: 1, .. }));
    assert!(matches!(frames[2], Message::Result { request_id: 2, .. }));

    // O ruído foi para o stderr.
    let mut noise = String::new();
    stderr.read_to_string(&mut noise).unwrap();
    assert!(noise.contains("ruído do whisper.cpp"), "stderr: {noise:?}");
    assert!(wait_exit(&mut child, Duration::from_secs(10))
        .unwrap()
        .success());
}

#[test]
fn stdin_fechado_encerra_o_worker() {
    let mut child = spawn(&["--engine", "fake"]);
    drop(child.stdin.take());
    let status = wait_exit(&mut child, Duration::from_secs(10)).expect("deveria sair");
    assert!(status.success());
}

#[test]
fn ociosidade_encerra_o_processo_com_codigo_zero() {
    let model = NamedTempFile::new().unwrap();
    let mut child = spawn(&["--engine", "fake", "--idle-shutdown-ms", "300"]);
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    write_message(&mut stdin, &init(&model)).unwrap();
    assert!(matches!(
        read_message(&mut stdout).unwrap().unwrap(),
        Message::Ready { .. }
    ));
    // stdin continua ABERTO: só a ociosidade pode encerrar o worker.
    let status = wait_exit(&mut child, Duration::from_secs(10)).expect("ociosidade");
    assert!(status.success());
    drop(stdin);
}

#[test]
fn motor_whisper_sem_a_feature_responde_erro_fatal_no_init() {
    // Sem `--features whisper` o binário recusa o Init com Fatal (e não cai). Com a feature, o
    // Init de um arquivo vazio também falha como Fatal (modelo inválido). Nos dois casos: Fatal.
    let model = NamedTempFile::new().unwrap();
    let mut child = spawn(&["--engine", "whisper"]);
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    write_message(&mut stdin, &init(&model)).unwrap();
    assert!(matches!(
        read_message(&mut stdout).unwrap().unwrap(),
        Message::Error {
            kind: ErrorKind::Fatal,
            request_id: None,
            ..
        }
    ));
    drop(stdin);
    assert!(wait_exit(&mut child, Duration::from_secs(10))
        .unwrap()
        .success());
}

#[test]
fn argumentos_invalidos_dao_codigo_2() {
    for args in [
        vec![],
        vec!["--engine", "inexistente"],
        vec!["--engine", "fake", "--idle-shutdown-ms", "abc"],
        vec!["--engine", "fake", "--fake-behavior", "zzz"],
        vec!["--engine", "fake", "--surpresa"],
    ] {
        let mut child = spawn(&args);
        drop(child.stdin.take());
        let status = wait_exit(&mut child, Duration::from_secs(10)).expect("deveria sair");
        assert_eq!(status.code(), Some(2), "args: {args:?}");
    }
}

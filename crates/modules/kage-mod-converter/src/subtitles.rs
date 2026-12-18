//! SRT/VTT a partir do `transcript.json` (RFC 04 §3.3.4).
//!
//! Prefixo de falante “Você:”/“Remoto:”, timestamps canônicos e quebra de linha em
//! ≤ 42 caracteres.

use crate::transcript::{parse_transcript, TranscriptFile};
use crate::ConvertError;

fn speaker(channel: &str) -> &'static str {
    if channel == "LocalMic" {
        "Você"
    } else {
        "Remoto"
    }
}

/// Quebra `text` em linhas de no máximo `max` caracteres (em palavras).
fn wrap(text: &str, max: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > max {
            lines.push(current.trim_end().to_string());
            current.clear();
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current.trim_end().to_string());
    }
    lines
}

fn srt_ts(ms: u64) -> String {
    let (h, rem) = (ms / 3_600_000, ms % 3_600_000);
    let (m, rem) = (rem / 60_000, rem % 60_000);
    let (s, milli) = (rem / 1000, rem % 1000);
    format!("{h:02}:{m:02}:{s:02},{milli:03}")
}

fn vtt_ts(ms: u64) -> String {
    let s = srt_ts(ms);
    s.replace(',', ".")
}

fn cue_block(
    channel: &str,
    start: u64,
    end: u64,
    text: &str,
    ts: impl Fn(u64) -> String,
) -> String {
    let lines = wrap(text, 42);
    let mut body = String::new();
    if !lines.is_empty() {
        body.push_str(&format!("{}: {}\n", speaker(channel), lines[0]));
        for line in lines.iter().skip(1) {
            body.push_str(&format!("{}\n", line));
        }
    }
    format!("{} --> {}\n{}", ts(start), ts(end), body)
}

/// Gera o conteúdo de legendas SRT.
pub fn srt(json: &str) -> Result<String, ConvertError> {
    let t = parse_transcript(json)?;
    Ok(srt_from_transcript(&t))
}

/// Gera o conteúdo de legendas VTT.
pub fn vtt(json: &str) -> Result<String, ConvertError> {
    let t = parse_transcript(json)?;
    let mut out = String::from("WEBVTT\n\n");
    out.push_str(&vtt_from_transcript(&t));
    Ok(out)
}

fn srt_from_transcript(t: &TranscriptFile) -> String {
    let mut out = String::new();
    for (i, seg) in t.segments.iter().enumerate() {
        if seg.text.trim().is_empty() {
            continue;
        }
        out.push_str(&format!("{}\n", i + 1));
        out.push_str(&cue_block(
            &seg.channel,
            seg.start_ms,
            seg.end_ms,
            &seg.text,
            srt_ts,
        ));
        out.push('\n');
    }
    out
}

fn vtt_from_transcript(t: &TranscriptFile) -> String {
    let mut out = String::new();
    for seg in &t.segments {
        if seg.text.trim().is_empty() {
            continue;
        }
        out.push_str(&cue_block(
            &seg.channel,
            seg.start_ms,
            seg.end_ms,
            &seg.text,
            vtt_ts,
        ));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{
        "schema_version": 1,
        "session_id": "s1",
        "segments": [
            {"start_ms": 0, "end_ms": 1200, "channel": "LocalMic", "text": "Bom dia a todos, vamos começar a reunião de hoje com muita calma e atenção"},
            {"start_ms": 1500, "end_ms": 3000, "channel": "SystemAudio", "text": "Podemos revisar o plano de contingência do projeto antes do prazo"}
        ]
    }"#;

    #[test]
    fn srt_golden() {
        let out = srt(FIXTURE).unwrap();
        assert!(out.starts_with("1\n00:00:00,000 --> 00:00:01,200\nVocê: Bom dia a todos,"));
        assert!(out.contains("\nRemoto: Podemos"));
        // Quebra ≤ 42 (o texto em si; o prefixo "Você:"/"Remoto:" some da conta).
        for line in out.lines() {
            if line.starts_with("Você:") || line.starts_with("Remoto:") {
                let body = &line[line.find(':').unwrap() + 1..];
                assert!(body.trim().chars().count() <= 42, "texto longo: {line}");
            } else if !line.starts_with("-->")
                && !line.is_empty()
                && !line.chars().all(|c| c.is_ascii_digit())
            {
                assert!(
                    line.trim().chars().count() <= 42,
                    "linha sem prefixo longa: {line}"
                );
            }
        }
    }

    #[test]
    fn vtt_golden() {
        let out = vtt(FIXTURE).unwrap();
        assert!(out.starts_with("WEBVTT\n\n"));
        assert!(out.contains("00:00:00.000 --> 00:00:01.200"));
        assert!(out.contains("Você:"));
        assert!(out.contains("Remoto:"));
    }

    #[test]
    fn wrap_at_42() {
        let lines = wrap(
            "palavra curta e outra bem mais comprida para testar a quebra",
            42,
        );
        for l in &lines {
            assert!(l.chars().count() <= 42);
        }
        assert!(lines.len() > 1);
    }
}

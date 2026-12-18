//! Leitura ESTRUTURAL do `transcript.json` das sessões, SEM depender de `kage-core-storage`
//! (o módulo converter fica no anel externo e não tem dependência do Core).

use serde::Deserialize;

/// Espelho local do contrato do `transcript.json` (RFC 04 §3.1.2 / §3.1.3).
#[derive(Debug, Clone, Deserialize)]
pub struct TranscriptFile {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub speakers: std::collections::BTreeMap<String, String>,
    pub segments: Vec<Segment>,
}

/// Um segmento de fala.
#[derive(Debug, Clone, Deserialize)]
pub struct Segment {
    #[serde(default)]
    pub start_ms: u64,
    #[serde(default)]
    pub end_ms: u64,
    /// `LocalMic` → “Você”, `SystemAudio` → “Remoto”.
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub speaker_id: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// Parseia o JSON de um `transcript.json`.
pub fn parse_transcript(json: &str) -> Result<TranscriptFile, crate::ConvertError> {
    serde_json::from_str(json).map_err(|e| crate::ConvertError::Parse(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_transcript_contract() {
        let json = r#"{
            "schema_version": 1,
            "session_id": "abc",
            "segments": [
                {"start_ms": 0, "end_ms": 2000, "channel": "LocalMic", "text": "olá"},
                {"start_ms": 2000, "end_ms": 4000, "channel": "SystemAudio", "text": "oi"}
            ]
        }"#;
        let t = parse_transcript(json).unwrap();
        assert_eq!(t.segments.len(), 2);
        assert_eq!(t.segments[0].channel, "LocalMic");
    }
}

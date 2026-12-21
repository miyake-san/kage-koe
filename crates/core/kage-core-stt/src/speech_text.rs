//! Decide se o texto de uma frase tem fala de verdade (T32).
//!
//! Os motores às vezes fecham uma fala sem conteúdo falado: no hardware, o Apple Speech e o
//! Whisper devolveram um final `"."` num trecho de silêncio do mic, e o Whisper marca trechos sem
//! fala com `[BLANK_AUDIO]`, `[Música]` ou `(risos)`. Esses textos não entram no
//! `transcript.json`/`.txt` nem na legenda ao vivo, e não contam como frase. Todos os filtros de
//! texto da CLI (gravação, transcrição de arquivo, Apple Speech em lote e ao vivo) usam
//! [`has_speech`], e o [`SequentialRecognizer`](crate::SequentialRecognizer) também, para que o
//! `SequentialStats::finals` conte só finais com fala (T37). A função mora aqui, no STT, porque a
//! CLI depende do STT e não o contrário; `kage_core_cli::speech_text` a reexporta.

/// Pares de delimitadores de marcadores não falados: ASCII e as formas de largura total
/// que o Whisper usa em japonês e chinês (`（拍手）`, `【音楽】`).
const MARKERS: [(char, char); 4] = [('[', ']'), ('(', ')'), ('（', '）'), ('【', '】')];

/// `true` se, depois de tirar os marcadores entre colchetes ou parênteses, sobra pelo menos uma
/// letra ou um dígito (de qualquer escrita: acentos e ideogramas contam).
///
/// Só decide; não reescreve o texto. `"Olá [risos]"` passa inteiro, `"[BLANK_AUDIO]"`, `"."` e
/// `"(música)"` não passam. Um delimitador sem fechamento não abre marcador: o resto é conferido
/// como texto comum.
pub fn has_speech(text: &str) -> bool {
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if let Some(&(_, close)) = MARKERS.iter().find(|(open, _)| *open == c) {
            if let Some(end) = after.find(close) {
                rest = &after[end + close.len_utf8()..];
                continue;
            }
        }
        if c.is_alphanumeric() {
            return true;
        }
        rest = after;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::has_speech;

    #[test]
    fn punctuation_blank_and_markers_are_not_speech() {
        for text in [
            "",
            "   ",
            ".",
            "...",
            " . ",
            "?!",
            "…",
            "♪",
            "- -",
            "[BLANK_AUDIO]",
            " [BLANK_AUDIO] . ",
            "[Música]",
            "(música)",
            "(risos)",
            "[BLANK_AUDIO] (risos)",
            "((risos))",
            "（拍手）",
            "【音楽】",
        ] {
            assert!(!has_speech(text), "{text:?} não é fala");
        }
    }

    #[test]
    fn letters_digits_accents_and_ideograms_are_speech() {
        for text in [
            "Ok.",
            "12",
            "はい",
            "好",
            "ação",
            "É",
            " sim ",
            "Olá [risos]",
            "[risos] Olá",
            "(música) 3",
            "[pt-BR] fala de 900 ms",
        ] {
            assert!(has_speech(text), "{text:?} é fala");
        }
    }

    #[test]
    fn an_unclosed_bracket_is_plain_text() {
        assert!(has_speech("[sem fechamento"));
        assert!(has_speech("Ok (risos"));
        assert!(!has_speech("( ."));
        assert!(!has_speech("."));
    }
}

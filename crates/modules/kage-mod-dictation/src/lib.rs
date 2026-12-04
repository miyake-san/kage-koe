//! Ditado global por atalho de teclado — reutiliza diretamente `kage-core-audio` (`MicOnly`) + `kage-core-stt`.

use kage_core_bus::CaptureMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictationConfig {
    pub hotkey: String,
    pub auto_paste: bool,
    pub restore_clipboard: bool,
}

impl Default for DictationConfig {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".to_string(),
            auto_paste: true,
            restore_clipboard: true,
        }
    }
}

pub fn capture_mode_for_dictation() -> CaptureMode {
    CaptureMode::MicOnly
}

//! Permissões do macOS. Consultar nunca abre um pedido; só [`request_speech`] abre, e só quando o
//! usuário escolhe o item do menu.

use std::sync::Arc;

use kage_core_audio::macos_ffi::{self, MicPermission};
use kage_core_cli::session_actor::SessionPlanner;
use kage_core_stt::apple::{self, SpeechAuthorization};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    NotDetermined,
    Denied,
    Restricted,
    Authorized,
    /// O macOS não tem API pública para saber.
    NotQueryable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Permissions {
    pub microphone: Permission,
    pub speech_recognition: Permission,
    /// Áudio do sistema (Process Tap): pedido na primeira gravação.
    pub system_audio: Permission,
}

/// Só consulta.
pub fn query() -> Permissions {
    Permissions {
        microphone: match macos_ffi::mic_permission() {
            MicPermission::NotDetermined => Permission::NotDetermined,
            MicPermission::Restricted => Permission::Restricted,
            MicPermission::Denied => Permission::Denied,
            MicPermission::Authorized => Permission::Authorized,
        },
        speech_recognition: speech(),
        system_audio: Permission::NotQueryable,
    }
}

pub fn speech() -> Permission {
    from_speech(apple::authorization_status())
}

/// Abre o pedido do macOS e espera a resposta (até 5 min). Nunca chame da thread principal.
pub fn request_speech() -> Permission {
    from_speech(apple::request_authorization())
}

fn from_speech(status: SpeechAuthorization) -> Permission {
    match status {
        SpeechAuthorization::NotDetermined => Permission::NotDetermined,
        SpeechAuthorization::Denied => Permission::Denied,
        SpeechAuthorization::Restricted => Permission::Restricted,
        SpeechAuthorization::Authorized => Permission::Authorized,
    }
}

/// Sem a permissão de fala, grava só o áudio e avisa. Sem isto, a montagem da transcrição abriria o
/// pedido do macOS no início da gravação e a seguraria por até 10 s.
pub fn transcribe_only_if_authorized(
    planner: SessionPlanner,
    speech: impl Fn() -> Permission + Send + Sync + 'static,
) -> SessionPlanner {
    Arc::new(move |mode, metadata| {
        let mut plan = planner(mode, metadata)?;
        if plan.transcription.is_some() && speech() != Permission::Authorized {
            plan.transcription = None;
            plan.warnings.push(
                "transcrição desligada, só o áudio é gravado: falta a permissão de \
                 reconhecimento de fala (veja o menu do KageKoe)"
                    .into(),
            );
        }
        Ok(plan)
    })
}

#[cfg(test)]
mod tests {
    use kage_core_bus::{CaptureMode, SessionMetadata};
    use kage_core_cli::session_actor::SessionPlan;

    use super::*;
    use crate::testing;

    fn planned(permission: Permission) -> SessionPlan {
        let inner: SessionPlanner = Arc::new(|mode, metadata| {
            let mut plan = testing::mic_planner()(mode, metadata)?;
            plan.transcription = Some(Box::new(|| panic!("abriria o pedido do macOS")));
            Ok(plan)
        });
        let planner = transcribe_only_if_authorized(inner, move || permission);
        planner(CaptureMode::MicOnly, &SessionMetadata::default()).unwrap()
    }

    #[test]
    fn recording_never_opens_the_speech_prompt() {
        for permission in [
            Permission::NotDetermined,
            Permission::Denied,
            Permission::Restricted,
        ] {
            let plan = planned(permission);
            assert!(plan.transcription.is_none(), "{permission:?}");
            assert!(plan.warnings[0].contains("reconhecimento de fala"));
        }
        let plan = planned(Permission::Authorized);
        assert!(plan.transcription.is_some());
        assert!(plan.warnings.is_empty());
    }

    #[test]
    fn permissions_serialize_for_the_interface() {
        let json = serde_json::to_value(Permissions {
            microphone: Permission::NotDetermined,
            speech_recognition: Permission::Authorized,
            system_audio: Permission::NotQueryable,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "microphone": "not_determined",
                "speech_recognition": "authorized",
                "system_audio": "not_queryable",
            })
        );
    }
}

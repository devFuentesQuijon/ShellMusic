pub mod mpv;

use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaybackStatus {
    pub position: Option<Duration>,
    pub duration: Option<Duration>,
    pub paused: bool,
    pub volume: u8,
}

#[derive(Debug, Clone)]
pub struct PlayerNotice {
    pub text: String,
    pub is_error: bool,
}

impl PlayerNotice {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    Notice(PlayerNotice),
    /// La pista terminó de forma natural (end-file con reason "eof").
    TrackEnded,
    /// El proceso mpv terminó inesperadamente (conexión IPC cerrada en
    /// marcha): la app puede respawnearlo.
    Died,
}

#[async_trait]
pub trait Player: Send + Sync {
    /// Reproduce una URL; `start` reanuda desde esa posición (None = inicio).
    async fn play(&self, url: &str, start: Option<Duration>) -> Result<()>;
    /// Apila una URL en la playlist interna sin reproducirla (gapless).
    /// El valor por defecto no-op mantiene compilados los reproductores de
    /// prueba que no implementan gapless.
    async fn append(&self, _url: &str) -> Result<()> {
        Ok(())
    }
    /// Fija el crossfade (segundos; 0 = desactivado). El motor de fades vive
    /// en el reproductor: es quien conoce la posición y la duración. El
    /// valor por defecto no-op mantiene compilados los reproductores de
    /// prueba que no implementan crossfade.
    async fn set_crossfade(&self, _secs: u32) -> Result<()> {
        Ok(())
    }
    async fn toggle_pause(&self) -> Result<()>;
    async fn stop(&self) -> Result<()>;
    /// Salto relativo dentro de la pista (segundos, puede ser negativo).
    async fn seek(&self, seconds: i32) -> Result<()>;
    /// Seek absoluto a una posición de la pista. El valor por defecto
    /// no-op mantiene compilados los reproductores de prueba que no
    /// implementan seek absoluto.
    async fn seek_to(&self, _position: Duration) -> Result<()> {
        Ok(())
    }
    async fn set_volume(&self, volume: u8) -> Result<()>;
    async fn status(&self) -> Result<PlaybackStatus>;
}

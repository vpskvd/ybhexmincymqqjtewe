//! Launcher-only appearance; game styles and profile files are never changed.
use crate::{error::LauncherError, state, theme};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};

static APPEARANCE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const PALETTES: &str = include_str!("../../src/lib/launcher-themes.json");

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeName {
    #[default]
    Blue,
    Black,
    Light,
}

impl ThemeName {
    fn key(self) -> &'static str {
        match self { Self::Blue => "blue", Self::Black => "black", Self::Light => "light" }
    }
}

#[derive(Serialize, Deserialize)]
struct Appearance {
    version: u32,
    theme: ThemeName,
}

#[derive(Debug, Serialize)]
pub struct LauncherTheme {
    pub name: ThemeName,
    pub source: String,
    pub variables: HashMap<String, String>,
}

fn palette(name: ThemeName) -> Result<LauncherTheme, LauncherError> {
    let mut palettes: HashMap<String, HashMap<String, String>> = serde_json::from_str(PALETTES)?;
    let variables = palettes.remove(name.key())
        .ok_or_else(|| LauncherError::Validation("built-in launcher palette is missing".into()))?;
    Ok(LauncherTheme { name, source: format!("launcher {}", name.key()), variables })
}

async fn load_at(cloud: &Path) -> Result<LauncherTheme, LauncherError> {
    let name = match tokio::fs::read(cloud.join("launcher-appearance.json")).await {
        Ok(bytes) => {
            let appearance: Appearance = serde_json::from_slice(&bytes)?;
            if appearance.version != 1 {
                return Err(LauncherError::Validation("unsupported launcher appearance version".into()));
            }
            appearance.theme
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ThemeName::Blue,
        Err(error) => return Err(error.into()),
    };
    palette(name)
}

async fn save_at(cloud: &Path, name: ThemeName) -> Result<LauncherTheme, LauncherError> {
    let _guard = APPEARANCE_LOCK.lock().await;
    tokio::fs::create_dir_all(cloud).await?;
    let bytes = serde_json::to_vec_pretty(&Appearance { version: 1, theme: name })?;
    state::atomic_write(&cloud.join("launcher-appearance.json"), &bytes).await?;
    palette(name)
}

pub async fn load_launcher_theme() -> Result<LauncherTheme, LauncherError> {
    load_at(&theme::nl_cloud_path()?).await
}

pub async fn save_launcher_theme(name: ThemeName) -> Result<LauncherTheme, LauncherError> {
    save_at(&theme::nl_cloud_path()?, name).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(hex: &str) -> f64 {
        let channels: Vec<f64> = [1..3, 3..5, 5..7].iter().map(|range| {
            let value = u8::from_str_radix(&hex[range.clone()], 16).unwrap() as f64 / 255.0;
            if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        }).collect();
        channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722
    }

    fn contrast(a: &str, b: &str) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_theme_has_opaque_surfaces_and_readable_text() {
        for name in [ThemeName::Blue, ThemeName::Black, ThemeName::Light] {
            let theme = palette(name).unwrap();
            let v = &theme.variables;
            for surface in ["--nl-main-bg-opaque", "--nl-popup-bg-opaque", "--nl-block-bg-opaque"] {
                assert!(v[surface].starts_with('#') && v[surface].len() == 7);
                assert!(contrast(&v["--nl-active-text"], &v[surface]) >= 4.5, "{name:?} {surface}");
                assert!(contrast(&v["--nl-text-preview"], &v[surface]) >= 4.5, "{name:?} muted text");
            }
            assert!(contrast(&v["--nl-button-active-text"], &v["--nl-button"]) >= 4.5, "{name:?} button");
            assert!(contrast(&v["--nl-button-active-text"], &v["--nl-button-active"]) >= 4.5, "{name:?} hover");
        }
    }

    #[test]
    fn appearance_persists_without_changing_game_settings() {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("nl-appearance-test-{}-{nonce}", std::process::id()));
            tokio::fs::create_dir_all(&root).await.unwrap();
            let game = br#"{"last_loaded_style_id":1,"type7_blob":"game-style-unchanged"}"#;
            tokio::fs::write(root.join("state.json"), game).await.unwrap();
            assert_eq!(load_at(&root).await.unwrap().name, ThemeName::Blue);
            for name in [ThemeName::Light, ThemeName::Black, ThemeName::Blue] {
                save_at(&root, name).await.unwrap();
                assert_eq!(load_at(&root).await.unwrap().name, name);
                assert_eq!(tokio::fs::read(root.join("state.json")).await.unwrap(), game);
            }
            let resolved = root.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-appearance-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
    }
}

use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output_directory: String,
    pub connections: usize,
    pub segment_mib: u64,
    pub sparse: bool,
    pub verify: bool,
    pub ignore_ssl: bool,
    pub proxy: String,
    /// Whether the guide opens with the program.
    pub show_guide: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output_directory: download_dir().to_string_lossy().into_owned(),
            connections: 8,
            segment_mib: 16,
            sparse: true,
            verify: true,
            // Sony's PS5 hosts use a private authority, so they fail without this.
            ignore_ssl: true,
            proxy: String::new(),
            show_guide: true,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let mut settings: Self =
            fs::read(path()).ok().and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default();
        settings.connections = settings.connections.clamp(1, 64);
        settings.segment_mib = settings.segment_mib.clamp(1, 1024);
        settings
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = path();
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, serde_json::to_vec_pretty(self)?)
    }
}

/// `~/.config/fetchpkg-gui/settings.json`, or `%APPDATA%\fetchpkg-gui\settings.json`.
fn path() -> PathBuf {
    dirs::config_dir().unwrap_or_default().join("fetchpkg-gui/settings.json")
}

/// The download folder, localized on Linux (`~/Descargas`, `~/Téléchargements`…).
fn download_dir() -> PathBuf {
    dirs::download_dir().or_else(|| dirs::home_dir().map(|home| home.join("Downloads"))).unwrap_or_default()
}

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppConfig {
    pub zapret_dir: Option<String>,
    pub last_strategy: Option<String>,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub happ: bool,
    #[serde(default)]
    pub tg: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            zapret_dir: None,
            last_strategy: None,
            minimize_to_tray: true,
            happ: false,
            tg: false,
        }
    }
}

pub fn load_config(path: &Path) -> AppConfig {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => AppConfig::default(),
    }
}

pub fn save_config(path: &Path, config: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Не удалось создать папку настроек: {e}"))?;
    }
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| format!("Ошибка сериализации настроек: {e}"))?;
    fs::write(path, json).map_err(|e| format!("Не удалось сохранить настройки: {e}"))
}

pub fn validate_zapret_dir(dir: &Path) -> Result<(), String> {
    if !dir.exists() || !dir.is_dir() {
        return Err("Выбранная папка не существует.".to_string());
    }
    let bin_dir = dir.join("bin");
    let has_winws2 = bin_dir.join("winws2.exe").is_file();
    let has_winws = bin_dir.join("winws.exe").is_file();
    if !has_winws2 && !has_winws {
        return Err(
            "В папке не найден bin\\winws2.exe или bin\\winws.exe. Выберите корень распакованного zapret-discord-youtube."
                .to_string(),
        );
    }

    let has_bat = fs::read_dir(dir)
        .map_err(|e| format!("Не удалось прочитать содержимое папки: {e}"))?
        .filter_map(|e| e.ok())
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            name.starts_with("general") && name.ends_with(".bat") && entry.path().is_file()
        });

    if !has_bat {
        return Err("В выбранной папке не найдены файлы стратегий general*.bat.".to_string());
    }

    Ok(())
}

pub fn auto_detect_zapret_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.to_path_buf());
            candidates.push(exe_dir.join("zapret"));
            candidates.push(exe_dir.join("zapret-discord-youtube"));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("zapret"));
                candidates.push(parent.join("zapret-discord-youtube"));
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.clone());
        candidates.push(cwd.join("zapret"));
        candidates.push(cwd.join("zapret-discord-youtube"));
    }

    for candidate in candidates {
        if validate_zapret_dir(&candidate).is_ok() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}_{nanos}_{}", std::process::id()))
    }

    #[test]
    fn save_and_load_config_roundtrip() {
        let root = unique_temp_dir("zapret_ui_cfg");
        let cfg_path = root.join("config.json");

        let original = AppConfig {
            zapret_dir: Some(r"C:\Tools\zapret-discord-youtube".to_string()),
            last_strategy: Some("general (FAKE TLS AUTO).bat".to_string()),
            minimize_to_tray: true,
            happ: false,
            tg: false,
        };

        save_config(&cfg_path, &original).expect("config should save");
        let loaded = load_config(&cfg_path);
        assert_eq!(loaded, original);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_dir_detects_missing_binaries_and_valid_layout() {
        let root = unique_temp_dir("zapret_ui_dir");
        fs::create_dir_all(root.join("bin")).unwrap();

        assert!(validate_zapret_dir(&root).is_err());

        fs::write(root.join("bin").join("winws2.exe"), b"stub").unwrap();
        assert!(validate_zapret_dir(&root).is_err());

        fs::write(root.join("general.bat"), b"@echo off\n").unwrap();
        assert!(validate_zapret_dir(&root).is_ok());

        let _ = fs::remove_dir_all(&root);
    }
}

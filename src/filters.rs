use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct FiltersState {
    pub game_filter: String,  // "disabled" | "tcp" | "udp" | "all"
    pub ipset_filter: String, // "none" | "loaded" | "any"
    pub ipset_has_backup: bool,
    pub youtube_ws: String, // "disabled" | "ws-disorder" | "ws-disorder2" | "ws-fake"
    pub youtube_ws_supported: bool,
    pub discord_fake: Option<String>,
    pub game_fake: Option<String>,
    pub available_fakes: Vec<String>,
}

pub fn read_filters_state(zapret_dir: &Path) -> FiltersState {
    let game_filter = read_game_filter_mode(zapret_dir);
    let ipset_filter = read_ipset_mode(zapret_dir);
    let ipset_has_backup = zapret_dir
        .join("lists")
        .join("ipset-all.txt.backup")
        .is_file();

    let lua_dir = zapret_dir.join("lua");
    let youtube_ws_supported = lua_dir.join("wssize-compensate.lua").is_file()
        && lua_dir.join("wssize-retry.lua").is_file();
    let youtube_ws = if youtube_ws_supported {
        read_youtube_ws_mode(zapret_dir)
    } else {
        "disabled".to_string()
    };

    let (available_fakes, discord_fake, game_fake) = read_active_fakes(zapret_dir);

    FiltersState {
        game_filter,
        ipset_filter,
        ipset_has_backup,
        youtube_ws,
        youtube_ws_supported,
        discord_fake,
        game_fake,
        available_fakes,
    }
}

fn read_game_filter_mode(zapret_dir: &Path) -> String {
    let path = zapret_dir.join("utils").join("game_filter.enabled");
    let Ok(content) = fs::read_to_string(path) else {
        return "disabled".to_string();
    };
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("mode") {
                return normalize_game_mode(v.trim());
            }
        } else {
            return normalize_game_mode(trimmed);
        }
    }
    "disabled".to_string()
}

fn normalize_game_mode(raw: &str) -> String {
    match raw.to_lowercase().as_str() {
        "all" | "enabled" => "all".to_string(),
        "tcp" => "tcp".to_string(),
        "udp" => "udp".to_string(),
        _ => "disabled".to_string(),
    }
}

pub fn set_game_filter_mode(zapret_dir: &Path, mode: &str) -> Result<FiltersState, String> {
    let normalized = match mode.to_lowercase().as_str() {
        "disabled" => "disabled",
        "tcp" => "tcp",
        "udp" => "udp",
        "all" => "all",
        _ => return Err(format!("Неизвестный режим Game Filter: {mode}")),
    };

    let utils_dir = zapret_dir.join("utils");
    fs::create_dir_all(&utils_dir).map_err(|e| format!("Не удалось создать папку utils: {e}"))?;

    let path = utils_dir.join("game_filter.enabled");
    let mut tcp_range = "1024-65535".to_string();
    let mut udp_range = "1024-65535".to_string();

    if let Ok(existing) = fs::read_to_string(&path) {
        for line in existing.lines() {
            if let Some((k, v)) = line.trim().split_once('=') {
                if k.trim().eq_ignore_ascii_case("tcp") && !v.trim().is_empty() {
                    tcp_range = v.trim().to_string();
                }
                if k.trim().eq_ignore_ascii_case("udp") && !v.trim().is_empty() {
                    udp_range = v.trim().to_string();
                }
            }
        }
    }

    let body = format!("mode={normalized}\r\ntcp={tcp_range}\r\nudp={udp_range}\r\n");
    fs::write(&path, body).map_err(|e| format!("Не удалось сохранить Game Filter: {e}"))?;

    Ok(read_filters_state(zapret_dir))
}

fn read_ipset_mode(zapret_dir: &Path) -> String {
    let path = zapret_dir.join("lists").join("ipset-all.txt");
    let Ok(content) = fs::read_to_string(path) else {
        return "any".to_string();
    };
    let non_empty: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if non_empty.is_empty() {
        "any".to_string()
    } else if non_empty.iter().any(|l| l.contains("203.0.113.113/32")) {
        "none".to_string()
    } else {
        "loaded".to_string()
    }
}

pub fn set_ipset_mode(zapret_dir: &Path, mode: &str) -> Result<FiltersState, String> {
    let lists_dir = zapret_dir.join("lists");
    fs::create_dir_all(&lists_dir).map_err(|e| format!("Не удалось создать папку lists: {e}"))?;

    let list_file = lists_dir.join("ipset-all.txt");
    let backup_file = lists_dir.join("ipset-all.txt.backup");
    let current = read_ipset_mode(zapret_dir);

    if current == "loaded" && mode != "loaded" && list_file.is_file() {
        let _ = fs::copy(&list_file, &backup_file);
    }

    match mode {
        "none" => {
            fs::write(&list_file, "203.0.113.113/32\r\n")
                .map_err(|e| format!("Не удалось переключить IPSet в режим none: {e}"))?;
        }
        "any" => {
            fs::write(&list_file, "")
                .map_err(|e| format!("Не удалось переключить IPSet в режим any: {e}"))?;
        }
        "loaded" => {
            if current != "loaded" {
                if backup_file.is_file() {
                    fs::copy(&backup_file, &list_file).map_err(|e| {
                        format!("Не удалось восстановить ipset-all.txt из резервной копии: {e}")
                    })?;
                } else {
                    return Err(
                        "Резервная копия ipset-all.txt не найдена. Нажмите «Обновить IPSet» во вкладке Инструменты."
                            .to_string(),
                    );
                }
            }
        }
        _ => return Err(format!("Неизвестный режим IPSet Filter: {mode}")),
    }

    Ok(read_filters_state(zapret_dir))
}

fn read_youtube_ws_mode(zapret_dir: &Path) -> String {
    let path = zapret_dir.join("utils").join("youtube_ws.enabled");
    let Ok(content) = fs::read_to_string(path) else {
        return "ws-disorder".to_string();
    };
    for line in content.lines() {
        if let Some((k, v)) = line.trim().split_once('=') {
            if k.trim().eq_ignore_ascii_case("mode") {
                return match v.trim().to_lowercase().as_str() {
                    "disabled" => "disabled".to_string(),
                    "ws-fake" => "ws-fake".to_string(),
                    "ws-disorder2" => "ws-disorder2".to_string(),
                    _ => "ws-disorder".to_string(),
                };
            }
        }
    }
    "disabled".to_string()
}

pub fn set_youtube_ws_mode(zapret_dir: &Path, mode: &str) -> Result<FiltersState, String> {
    let normalized = match mode.to_lowercase().as_str() {
        "disabled" => "disabled",
        "ws-disorder" => "ws-disorder",
        "ws-disorder2" => "ws-disorder2",
        "ws-fake" => "ws-fake",
        _ => return Err(format!("Неизвестный режим YouTube WS: {mode}")),
    };

    let utils_dir = zapret_dir.join("utils");
    fs::create_dir_all(&utils_dir).map_err(|e| format!("Не удалось создать папку utils: {e}"))?;
    fs::write(
        utils_dir.join("youtube_ws.enabled"),
        format!("mode={normalized}\r\n"),
    )
    .map_err(|e| format!("Не удалось сохранить YouTube WS: {e}"))?;

    Ok(read_filters_state(zapret_dir))
}

fn read_active_fakes(zapret_dir: &Path) -> (Vec<String>, Option<String>, Option<String>) {
    let bin_dir = zapret_dir.join("bin");
    if !bin_dir.is_dir() {
        return (Vec::new(), None, None);
    }

    let discord_bytes = fs::read(bin_dir.join("ACTIVE_DISCORD_UDP.bin")).ok();
    let game_bytes = fs::read(bin_dir.join("ACTIVE_GAME_UDP.bin")).ok();

    let mut fakes: Vec<String> = Vec::new();
    let mut discord_match: Option<String> = None;
    let mut game_match: Option<String> = None;

    if let Ok(entries) = fs::read_dir(&bin_dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_lowercase();
            if !lower.ends_with(".bin") || lower.starts_with("active_") {
                continue;
            }
            let stem = name[..name.len() - 4].to_string();
            if let Ok(bytes) = fs::read(&path) {
                if discord_match.is_none() && discord_bytes.as_deref() == Some(bytes.as_slice()) {
                    discord_match = Some(stem.clone());
                }
                if game_match.is_none() && game_bytes.as_deref() == Some(bytes.as_slice()) {
                    game_match = Some(stem.clone());
                }
            }
            fakes.push(stem);
        }
    }

    fakes.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    (fakes, discord_match, game_match)
}

pub fn replace_active_fake(
    zapret_dir: &Path,
    target: &str,
    fake_name: &str,
) -> Result<FiltersState, String> {
    if fake_name.contains('/') || fake_name.contains('\\') || fake_name.contains("..") {
        return Err("Недопустимое имя файла фейка.".to_string());
    }

    let bin_dir = zapret_dir.join("bin");
    let source = bin_dir.join(format!("{fake_name}.bin"));
    if !source.is_file() {
        return Err(format!("Файл фейка «{fake_name}.bin» не найден в bin\\."));
    }

    let dest_name = match target {
        "discord" => "ACTIVE_DISCORD_UDP.bin",
        "game" => "ACTIVE_GAME_UDP.bin",
        _ => return Err(format!("Неизвестный тип фейка: {target}")),
    };

    fs::copy(&source, bin_dir.join(dest_name))
        .map_err(|e| format!("Не удалось заменить {dest_name}: {e}"))?;

    Ok(read_filters_state(zapret_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("{prefix}_{nanos}_{}", std::process::id()));
        fs::create_dir_all(d.join("bin")).unwrap();
        fs::create_dir_all(d.join("lists")).unwrap();
        fs::create_dir_all(d.join("lua")).unwrap();
        fs::create_dir_all(d.join("utils")).unwrap();
        d
    }

    #[test]
    fn switches_game_ipset_ytws_and_fakes() {
        let dir = tmp_dir("zapret_filters");
        fs::write(dir.join("lists").join("ipset-all.txt"), "1.1.1.0/24\r\n").unwrap();
        fs::write(dir.join("lua").join("wssize-compensate.lua"), "--").unwrap();
        fs::write(dir.join("lua").join("wssize-retry.lua"), "--").unwrap();
        fs::write(dir.join("bin").join("stun.bin"), b"STUN_DATA").unwrap();
        fs::write(dir.join("bin").join("stun2.bin"), b"STUN2_DATA").unwrap();
        fs::write(dir.join("bin").join("ACTIVE_DISCORD_UDP.bin"), b"STUN_DATA").unwrap();

        let st = set_game_filter_mode(&dir, "tcp").unwrap();
        assert_eq!(st.game_filter, "tcp");

        let st = set_ipset_mode(&dir, "none").unwrap();
        assert_eq!(st.ipset_filter, "none");
        assert!(st.ipset_has_backup);

        let st = set_ipset_mode(&dir, "any").unwrap();
        assert_eq!(st.ipset_filter, "any");

        let st = set_ipset_mode(&dir, "loaded").unwrap();
        assert_eq!(st.ipset_filter, "loaded");

        let st = set_youtube_ws_mode(&dir, "ws-fake").unwrap();
        assert_eq!(st.youtube_ws, "ws-fake");

        let st = replace_active_fake(&dir, "discord", "stun2").unwrap();
        assert_eq!(st.discord_fake.as_deref(), Some("stun2"));

        let _ = fs::remove_dir_all(&dir);
    }
}

use crate::bundled::{ensure_default_user_lists, BUNDLED_VERSION};
use crate::config::validate_zapret_dir;
use crate::integrity::{inspect_integrity, save_updated_dir_hashes, verify_windivert_driver};
use serde::Serialize;
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const IPSET_UPDATE_URL: &str =
    "https://raw.githubusercontent.com/Flowseal/zapret-discord-youtube/refs/heads/main/.service/ipset-service.txt";

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticItem {
    pub id: String,
    pub title: String,
    pub status: String, // "ok" | "warn" | "error"
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticsReport {
    pub items: Vec<DiagnosticItem>,
    pub text_report: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActionResult {
    pub ok: bool,
    pub message: String,
}

fn run_silent(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd.output().ok()?;
    let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.stderr.is_empty() {
        combined.push('\n');
        combined.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    Some(combined)
}

pub fn read_local_zapret_version(zapret_dir: &Path) -> String {
    if let Ok(service_bat) = fs::read_to_string(zapret_dir.join("service.bat")) {
        for line in service_bat.lines().take(25) {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("set \"LOCAL_VERSION=") {
                if let Some(ver) = rest.strip_suffix('"') {
                    return ver.trim().to_string();
                }
            }
        }
    }
    if let Ok(marker) = fs::read_to_string(zapret_dir.join(".zapret-ui-bundled-version")) {
        let v = marker.trim();
        if !v.is_empty() {
            return v.to_string();
        }
    }
    "неизвестна".to_string()
}

pub fn run_diagnostics(
    zapret_dir: Option<&Path>,
    is_admin: bool,
    is_bundled_mode: bool,
    hash_store_path: Option<&Path>,
) -> DiagnosticsReport {
    let mut items: Vec<DiagnosticItem> = Vec::new();

    // 1. Права администратора
    items.push(if is_admin {
        DiagnosticItem {
            id: "admin".into(),
            title: "Права администратора".into(),
            status: "ok".into(),
            detail: "Запущено с правами администратора".into(),
        }
    } else {
        DiagnosticItem {
            id: "admin".into(),
            title: "Права администратора".into(),
            status: "error".into(),
            detail: "Нет прав администратора — драйвер WinDivert не запустится".into(),
        }
    });

    // 2. Служба Base Filtering Engine (BFE)
    let bfe_running = run_silent("sc", &["query", "BFE"])
        .map(|s| s.to_uppercase().contains("RUNNING"))
        .unwrap_or(false);
    items.push(if bfe_running {
        DiagnosticItem {
            id: "bfe".into(),
            title: "Служба BFE".into(),
            status: "ok".into(),
            detail: "Base Filtering Engine работает".into(),
        }
    } else {
        DiagnosticItem {
            id: "bfe".into(),
            title: "Служба BFE".into(),
            status: "error".into(),
            detail: "Служба BFE не запущена — необходима для WinDivert".into(),
        }
    });

    // 3. TCP Timestamps
    let tcp_ts = run_silent("netsh", &["interface", "tcp", "show", "global"])
        .map(|s| {
            let low = s.to_lowercase();
            low.contains("timestamps") && (low.contains("enabled") || low.contains("включено"))
        })
        .unwrap_or(false);
    items.push(if tcp_ts {
        DiagnosticItem {
            id: "tcp_ts".into(),
            title: "TCP Timestamps".into(),
            status: "ok".into(),
            detail: "Включены".into(),
        }
    } else {
        DiagnosticItem {
            id: "tcp_ts".into(),
            title: "TCP Timestamps".into(),
            status: "warn".into(),
            detail: "Выключены (рекомендуется netsh interface tcp set global timestamps=enabled)"
                .into(),
        }
    });

    // 4. Системный прокси
    let proxy_enabled = run_silent(
        "reg",
        &[
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            "/v",
            "ProxyEnable",
        ],
    )
    .map(|s| s.contains("0x1"))
    .unwrap_or(false);
    items.push(if !proxy_enabled {
        DiagnosticItem {
            id: "proxy".into(),
            title: "Системный прокси".into(),
            status: "ok".into(),
            detail: "Отключён".into(),
        }
    } else {
        DiagnosticItem {
            id: "proxy".into(),
            title: "Системный прокси".into(),
            status: "warn".into(),
            detail: "Включён системный прокси — может мешать обходу".into(),
        }
    });

    // 5. Конфликтующий софт и службы (AdGuard, Killer, Intel Connectivity, Check Point, SmartByte)
    let tasks = run_silent("tasklist", &[])
        .unwrap_or_default()
        .to_lowercase();
    let services = run_silent("sc", &["query", "state=", "all"])
        .unwrap_or_default()
        .to_lowercase();

    let mut conflicts: Vec<&str> = Vec::new();
    if tasks.contains("adguardsvc.exe") {
        conflicts.push("AdGuard");
    }
    if services.contains("killer") {
        conflicts.push("Killer Network");
    }
    if services.contains("intel") && services.contains("connectivity") {
        conflicts.push("Intel Connectivity");
    }
    if services.contains("tracsrvwrapper") || services.contains("epwd") {
        conflicts.push("Check Point");
    }
    if services.contains("smartbyte") {
        conflicts.push("SmartByte");
    }

    items.push(if conflicts.is_empty() {
        DiagnosticItem {
            id: "conflicts".into(),
            title: "Конфликтный софт".into(),
            status: "ok".into(),
            detail: "AdGuard / Killer / Check Point / SmartByte не найдены".into(),
        }
    } else {
        DiagnosticItem {
            id: "conflicts".into(),
            title: "Конфликтный софт".into(),
            status: "warn".into(),
            detail: format!("Найдено: {}", conflicts.join(", ")),
        }
    });

    // 6. Сторонние службы обхода DPI
    let mut bypass_conflicts: Vec<&str> = Vec::new();
    for svc in [
        "goodbyedpi",
        "discordfix_zapret",
        "winws1",
        "winws2",
        "zapret",
    ] {
        let running = run_silent("sc", &["query", svc])
            .map(|s| s.to_uppercase().contains("RUNNING"))
            .unwrap_or(false);
        if running {
            bypass_conflicts.push(svc);
        }
    }
    items.push(if bypass_conflicts.is_empty() {
        DiagnosticItem {
            id: "bypass_svc".into(),
            title: "Сторонние службы DPI".into(),
            status: "ok".into(),
            detail: "Конфликтующие службы не запущены".into(),
        }
    } else {
        DiagnosticItem {
            id: "bypass_svc".into(),
            title: "Сторонние службы DPI".into(),
            status: "warn".into(),
            detail: format!("Активна служба: {}", bypass_conflicts.join(", ")),
        }
    });

    // 7. Путь к папке zapret (кириллица / OneDrive)
    if let Some(dir) = zapret_dir {
        let s = dir.to_string_lossy();
        let has_non_ascii = !s.is_ascii();
        let in_onedrive = std::env::var("OneDrive")
            .map(|od| !od.is_empty() && s.to_lowercase().contains(&od.to_lowercase()))
            .unwrap_or(false);
        if has_non_ascii || in_onedrive {
            items.push(DiagnosticItem {
                id: "path".into(),
                title: "Путь к zapret".into(),
                status: "warn".into(),
                detail: format!("Содержит кириллицу или OneDrive: {s}"),
            });
        } else {
            items.push(DiagnosticItem {
                id: "path".into(),
                title: "Путь к zapret".into(),
                status: "ok".into(),
                detail: format!("Корректный ASCII-путь ({s})"),
            });
        }
    }

    // 8. Целостность и цифровые подписи
    let local_ver = zapret_dir
        .map(read_local_zapret_version)
        .unwrap_or_else(|| BUNDLED_VERSION.to_string());
    let integrity_rep = inspect_integrity(
        zapret_dir,
        is_bundled_mode,
        BUNDLED_VERSION,
        &local_ver,
        hash_store_path,
    );
    items.push(DiagnosticItem {
        id: "integrity".into(),
        title: "Целостность и подписи".into(),
        status: integrity_rep.status,
        detail: integrity_rep.detail,
    });

    let mut report = String::from("=== Диагностика Zapret UI ===\n");
    if let Some(dir) = zapret_dir {
        report.push_str(&format!(
            "Версия zapret: {}\n",
            read_local_zapret_version(dir)
        ));
    }
    for item in &items {
        let tag = match item.status.as_str() {
            "ok" => "[OK]",
            "warn" => "[WARN]",
            _ => "[ERR]",
        };
        report.push_str(&format!("{tag} {}: {}\n", item.title, item.detail));
    }

    DiagnosticsReport {
        items,
        text_report: report,
    }
}

pub fn clear_discord_cache() -> Result<ActionResult, String> {
    let appdata = std::env::var("APPDATA")
        .map_err(|_| "Не удалось определить переменную APPDATA.".to_string())?;
    let base = Path::new(&appdata);

    let targets = [
        ("Discord.exe", "discord", "Discord"),
        ("DiscordPTB.exe", "discordptb", "Discord PTB"),
        ("DiscordCanary.exe", "discordcanary", "Discord Canary"),
        (
            "DiscordDevelopment.exe",
            "discorddevelopment",
            "Discord Dev",
        ),
    ];

    let mut cleaned_apps: Vec<&str> = Vec::new();

    for (exe, folder, label) in targets {
        let app_dir = base.join(folder);
        if !app_dir.is_dir() {
            continue;
        }
        let _ = run_silent("taskkill", &["/F", "/IM", exe]);

        let mut removed_any = false;
        for cache_sub in ["Cache", "Code Cache", "GPUCache"] {
            let sub = app_dir.join(cache_sub);
            if sub.is_dir() {
                if fs::remove_dir_all(&sub).is_ok() {
                    removed_any = true;
                }
            }
        }
        if removed_any {
            cleaned_apps.push(label);
        }
    }

    if cleaned_apps.is_empty() {
        Ok(ActionResult {
            ok: true,
            message: "Кэш Discord не найден или уже пуст.".to_string(),
        })
    } else {
        Ok(ActionResult {
            ok: true,
            message: format!("Кэш очищен: {}.", cleaned_apps.join(", ")),
        })
    }
}

fn github_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent(concat!("ZapretUI/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента: {e}"))
}

fn copy_staging_to_target(src: &Path, dst: &Path, root_src: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("Не удалось создать папку {}: {e}", dst.display()))?;
    let entries =
        fs::read_dir(src).map_err(|e| format!("Не удалось прочитать {}: {e}", src.display()))?;
    for entry in entries.filter_map(|e| e.ok()) {
        let src_path = entry.path();
        let file_name = entry.file_name();
        let dst_path = dst.join(&file_name);
        if src_path.is_dir() {
            copy_staging_to_target(&src_path, &dst_path, root_src)?;
            continue;
        }
        let rel = src_path
            .strip_prefix(root_src)
            .unwrap_or(&src_path)
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase();
        if (rel.ends_with("-user.txt")
            || rel.ends_with("game_filter.enabled")
            || rel.ends_with("youtube_ws.enabled"))
            && dst_path.exists()
        {
            continue;
        }
        fs::copy(&src_path, &dst_path)
            .map_err(|e| format!("Не удалось записать {}: {e}", dst_path.display()))?;
    }
    Ok(())
}

pub(crate) fn extract_zapret_zip_verified(
    bytes: &[u8],
    target_dir: &Path,
    version: &str,
    hash_store_path: Option<&Path>,
) -> Result<(), String> {
    let reader = Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(reader).map_err(|e| format!("Повреждённый ZIP-архив: {e}"))?;

    // Detect optional single top-level wrapper folder (e.g. `zapret-discord-youtube-2.0.0/`)
    if archive.len() > 4096 {
        return Err("Слишком много файлов".into());
    }
    let mut total = 0u64;
    let mut common_prefix: Option<String> = None;
    for i in 0..archive.len() {
        let file = archive
            .by_index(i)
            .map_err(|e| format!("Ошибка чтения архива: {e}"))?;
        total = total.saturating_add(file.size());
        if total > 128 * 1024 * 1024 || file.is_symlink() || file.name().contains(':') {
            return Err("Небезопасный ZIP".into());
        }
        let name = file.name().replace('\\', "/");
        if let Some((first, _)) = name.split_once('/') {
            match &common_prefix {
                None => common_prefix = Some(format!("{first}/")),
                Some(p) if !name.starts_with(p.as_str()) => {
                    common_prefix = Some(String::new());
                    break;
                }
                _ => {}
            }
        } else {
            common_prefix = Some(String::new());
            break;
        }
    }
    let strip_prefix = common_prefix.unwrap_or_default();

    // Распаковываем сначала во временную staging-папку, проверяем структуру и подпись драйвера.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging_dir =
        std::env::temp_dir().join(format!("ZapretUI-Staging-{}-{}", std::process::id(), nanos));
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Не удалось создать временную папку распаковки: {e}"))?;

    let stage_result: Result<(), String> = (|| {
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("Ошибка чтения элемента архива: {e}"))?;
            // Надёжная защита от zip-slip (проверка enclosed_name)
            let Some(safe_enclosed) = entry.enclosed_name() else {
                return Err(format!(
                    "Архив содержит небезопасный путь ({}) — обновление отменено.",
                    entry.name()
                ));
            };
            let raw_name = safe_enclosed.to_string_lossy().replace('\\', "/");
            let rel = if !strip_prefix.is_empty() {
                raw_name.strip_prefix(&strip_prefix).unwrap_or(&raw_name)
            } else {
                &raw_name
            };

            if rel.is_empty() || rel.contains("..") {
                continue;
            }

            if rel.starts_with('/') || rel.split('/').any(|x| x.ends_with('.') || x.ends_with(' '))
            {
                return Err("Недопустимый путь ZIP".into());
            }
            let out_path = staging_dir.join(rel);
            if entry.is_dir() {
                fs::create_dir_all(&out_path)
                    .map_err(|e| format!("Не удалось создать папку {}: {e}", out_path.display()))?;
                continue;
            }

            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Не удалось создать папку {}: {e}", parent.display()))?;
            }
            let mut out_file = fs::File::create(&out_path)
                .map_err(|e| format!("Не удалось записать {}: {e}", out_path.display()))?;
            std::io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("Ошибка записи {}: {e}", out_path.display()))?;
        }

        validate_zapret_dir(&staging_dir)
            .map_err(|e| format!("Скачанный архив не похож на корректный пакет zapret: {e}"))?;
        verify_windivert_driver(&staging_dir)?;

        copy_staging_to_target(&staging_dir, target_dir, &staging_dir)?;
        fs::write(target_dir.join(".zapret-ui-bundled-version"), version)
            .map_err(|e| e.to_string())?;
        ensure_default_user_lists(target_dir);

        if let Some(store_path) = hash_store_path {
            save_updated_dir_hashes(store_path, target_dir, version)?;
        }
        Ok(())
    })();

    let _ = fs::remove_dir_all(&staging_dir);
    stage_result
}

pub async fn update_ipset_from_github(zapret_dir: &Path) -> Result<ActionResult, String> {
    let client = github_client()?;
    let body = client
        .get(IPSET_UPDATE_URL)
        .send()
        .await
        .map_err(|e| format!("Не удалось загрузить ipset с GitHub: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Ошибка ответа GitHub при загрузке ipset: {e}"))?
        .text()
        .await
        .map_err(|e| format!("Не удалось прочитать список ipset: {e}"))?;

    let lines = body.lines().filter(|l| !l.trim().is_empty()).count();
    if body.len() > 16 * 1024 * 1024
        || !body
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
            .all(|l| {
                let (ip, n) = l.split_once('/').unwrap_or((l, "32"));
                ip.parse::<std::net::Ipv4Addr>().is_ok() && n.parse::<u8>().is_ok_and(|n| n <= 32)
            })
    {
        return Err("Некорректный формат IPSet".into());
    }
    if lines < 5 {
        return Err("Получен слишком короткий список IPSet — обновление отменено.".to_string());
    }

    let lists_dir = zapret_dir.join("lists");
    fs::create_dir_all(&lists_dir).map_err(|e| format!("Не удалось создать папку lists: {e}"))?;

    let list_file = lists_dir.join("ipset-all.txt");
    let backup_file = lists_dir.join("ipset-all.txt.backup");
    fs::write(&list_file, &body).map_err(|e| format!("Не удалось сохранить ipset-all.txt: {e}"))?;
    let _ = fs::write(&backup_file, &body);

    Ok(ActionResult {
        ok: true,
        message: format!("IPSet обновлён ({lines} подсетей), режим: loaded."),
    })
}

pub fn parse_semver(raw: &str) -> (u64, u64, u64) {
    let clean = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("0.0.0");
    let mut parts = clean.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_correctly() {
        assert!(parse_semver("v0.3.1") > parse_semver("0.3.0"));
        assert!(parse_semver("0.10.0") > parse_semver("0.9.9"));
        assert!(parse_semver("1.0.0") > parse_semver("0.99.99"));
        assert_eq!(parse_semver("v0.3.0"), parse_semver("0.3.0"));
        assert!(parse_semver("0.3.0-beta") == (0, 3, 0));
    }
}

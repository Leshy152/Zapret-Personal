use crate::config::validate_zapret_dir;
use crate::integrity::verify_bundled_manifest;
use crate::AppHandle;
use std::fs;
use std::path::{Path, PathBuf};

pub const BUNDLED_VERSION: &str = "2.0.0";
const MARKER_FILE: &str = ".zapret-ui-bundled-version";

pub fn ensure_bundled_ready(app: &AppHandle) -> Result<PathBuf, String> {
    let target = resolve_ascii_runtime_dir(app);

    let marker_ver = fs::read_to_string(target.join(MARKER_FILE))
        .ok()
        .map(|v| v.trim().to_string());

    // Если папка уже содержит встроенную версию — проверяем целостность по SHA-256 манифесту.
    // Если пользователь обновил встроенную папку через GitHub до более новой версии, не перезатираем её.
    let already_synced = match marker_ver.as_deref() {
        Some(v) if v == BUNDLED_VERSION => {
            validate_zapret_dir(&target).is_ok() && verify_bundled_manifest(&target).is_ok()
        }
        Some(v) if !v.is_empty() => validate_zapret_dir(&target).is_ok(),
        _ => false,
    };

    if !already_synced {
        for &(name, bytes) in crate::integrity::EMBEDDED {
            let file = target.join(name);
            if file.exists() && name.ends_with("-user.txt") {
                continue;
            }
            fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
            fs::write(file, bytes).map_err(|e| e.to_string())?;
        }
        fs::create_dir_all(target.join("utils")).map_err(|e| e.to_string())?;
        if !verify_bundled_manifest(&target).is_ok() {
            return Err("Ошибка проверки встроенных файлов".into());
        }
        fs::write(target.join(MARKER_FILE), BUNDLED_VERSION)
            .map_err(|e| format!("Не удалось записать маркер встроенного пакета: {e}"))?;
    }

    ensure_default_user_lists(&target);
    Ok(target)
}

pub(crate) fn resolve_ascii_runtime_dir(app: &AppHandle) -> PathBuf {
    let folder_name = format!("zapret-v{BUNDLED_VERSION}");

    if let Ok(local_data) = app.path().app_local_data_dir() {
        let candidate = local_data.join(&folder_name);
        if is_ascii_only(&candidate) {
            return candidate;
        }
    }

    if let Ok(program_data) = std::env::var("ProgramData") {
        let candidate = PathBuf::from(program_data)
            .join("ZapretPersonal")
            .join(&folder_name);
        if is_ascii_only(&candidate) {
            return candidate;
        }
    }

    std::env::temp_dir()
        .join("ZapretPersonal")
        .join(folder_name)
}

fn is_ascii_only(path: &Path) -> bool {
    path.to_string_lossy().is_ascii()
}

pub fn ensure_default_user_lists(zapret_dir: &Path) {
    let lists_dir = zapret_dir.join("lists");
    if !lists_dir.is_dir() {
        return;
    }

    let ipset_exclude_user = lists_dir.join("ipset-exclude-user.txt");
    if !ipset_exclude_user.exists() {
        let _ = fs::write(&ipset_exclude_user, "203.0.113.113/32\r\n");
    }

    let list_general_user = lists_dir.join("list-general-user.txt");
    if !list_general_user.exists() {
        let _ = fs::write(
            &list_general_user,
            "# Never leave this file empty\r\ndomain.example.abc\r\n",
        );
    }

    let list_exclude_user = lists_dir.join("list-exclude-user.txt");
    if !list_exclude_user.exists() {
        let _ = fs::write(&list_exclude_user, "domain.example.abc\r\n");
    }
}

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/bundled_manifest.rs"));

/// Вшитый публичный ключ Ed25519 для проверки подписи релизов Zapret Personal.
/// Приватный ключ хранится строго локально у разработчика и никогда не коммитится в git.
pub const RELEASE_PUBLIC_KEY_B64: &str = include_str!("../release.pub");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthenticodeStatus {
    Valid,
    NotSigned,
    Invalid(String),
    Missing,
}

#[derive(Debug, Clone, Default)]
pub struct ManifestCheckResult {
    pub checked: usize,
    pub missing: Vec<String>,
    pub mismatched: Vec<String>,
}

impl ManifestCheckResult {
    pub fn is_ok(&self) -> bool {
        self.missing.is_empty() && self.mismatched.is_empty()
    }

    pub fn affected_files(&self) -> Vec<String> {
        let mut all = self.missing.clone();
        all.extend(self.mismatched.iter().cloned());
        all
    }
}

#[derive(Debug, Clone)]
pub struct IntegrityReport {
    pub status: String, // "ok" | "warn" | "error"
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedHashRecord {
    dir_key: String,
    version: String,
    files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SavedHashStore {
    records: Vec<SavedHashRecord>,
}

pub fn sha256_bytes_raw(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

pub fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn sha256_bytes_hex(data: &[u8]) -> String {
    to_hex(&sha256_bytes_raw(data))
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("Не удалось открыть {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Ошибка чтения {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

include!("signing.rs");
pub fn verify_ed25519_with_key(
    data: &[u8],
    sig_text: &str,
    pub_key_b64: &str,
) -> Result<(), String> {
    let clean_pub = pub_key_b64
        .trim()
        .strip_prefix("ed25519-pub:")
        .unwrap_or(pub_key_b64.trim());
    let pub_bytes: [u8; 32] = B64
        .decode(clean_pub)
        .map_err(|e| format!("Повреждён встроенный публичный ключ: {e}"))?
        .try_into()
        .map_err(|_| "Некорректная длина публичного ключа Ed25519.".to_string())?;
    let verifying_key = VerifyingKey::from_bytes(&pub_bytes)
        .map_err(|e| format!("Некорректный ключ Ed25519: {e}"))?;

    let clean_sig = sig_text
        .trim()
        .strip_prefix("ed25519:")
        .unwrap_or(sig_text.trim());
    let sig_bytes: [u8; 64] = B64
        .decode(clean_sig)
        .map_err(|e| format!("Некорректный формат цифровой подписи (.sig): {e}"))?
        .try_into()
        .map_err(|_| "Некорректная длина цифровой подписи Ed25519.".to_string())?;
    let signature = Signature::from_bytes(&sig_bytes);

    let payload = release_signing_payload(data);
    verifying_key.verify_strict(&payload, &signature).map_err(|_| {
        "Цифровая подпись файла недействительна! Возможна подмена установщика — запуск заблокирован."
            .to_string()
    })
}

pub fn verify_release_signature(data: &[u8], sig_text: &str) -> Result<(), String> {
    verify_ed25519_with_key(data, sig_text, RELEASE_PUBLIC_KEY_B64)
}

pub fn is_valid_public_key_embedded() -> bool {
    let Ok(bytes) = B64.decode(RELEASE_PUBLIC_KEY_B64.trim()) else {
        return false;
    };
    let Ok(arr): Result<[u8; 32], _> = bytes.try_into() else {
        return false;
    };
    VerifyingKey::from_bytes(&arr).is_ok()
}

#[cfg(windows)]
pub fn verify_authenticode_signature(path: &Path) -> AuthenticodeStatus {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
        WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    if !path.is_file() {
        return AuthenticodeStatus::Missing;
    }

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut file_info: WINTRUST_FILE_INFO = zeroed();
        file_info.cbStruct = size_of::<WINTRUST_FILE_INFO>() as u32;
        file_info.pcwszFilePath = wide_path.as_ptr();

        let mut trust_data: WINTRUST_DATA = zeroed();
        trust_data.cbStruct = size_of::<WINTRUST_DATA>() as u32;
        trust_data.dwUIChoice = WTD_UI_NONE;
        trust_data.fdwRevocationChecks = WTD_REVOKE_NONE;
        trust_data.dwUnionChoice = WTD_CHOICE_FILE;
        trust_data.Anonymous = WINTRUST_DATA_0 {
            pFile: &mut file_info,
        };
        trust_data.dwStateAction = WTD_STATEACTION_VERIFY;
        trust_data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;

        let mut action_guid = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action_guid,
            (&mut trust_data as *mut WINTRUST_DATA).cast::<c_void>(),
        );

        // Always close the state handle returned by WinVerifyTrust.
        trust_data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action_guid,
            (&mut trust_data as *mut WINTRUST_DATA).cast::<c_void>(),
        );

        const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;
        const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = 0x800B_0003u32 as i32;
        const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001u32 as i32;

        match status {
            0 => AuthenticodeStatus::Valid,
            TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => {
                AuthenticodeStatus::NotSigned
            }
            code => AuthenticodeStatus::Invalid(format!("0x{:08X}", code as u32)),
        }
    }
}

#[cfg(not(windows))]
pub fn verify_authenticode_signature(path: &Path) -> AuthenticodeStatus {
    if path.is_file() {
        AuthenticodeStatus::Valid
    } else {
        AuthenticodeStatus::Missing
    }
}

pub fn verify_windivert_driver(zapret_dir: &Path) -> Result<AuthenticodeStatus, String> {
    let bin = zapret_dir.join("bin");
    let sys64 = bin.join("WinDivert64.sys");
    let sys32 = bin.join("WinDivert32.sys");

    let target = if sys64.is_file() {
        sys64
    } else if sys32.is_file() {
        sys32
    } else {
        return Ok(AuthenticodeStatus::Missing);
    };

    let status = verify_authenticode_signature(&target);
    match &status {
        AuthenticodeStatus::Valid => Ok(status),
        AuthenticodeStatus::NotSigned => Err(format!(
            "Драйвер {} не имеет цифровой подписи! Возможна подмена — запуск заблокирован.",
            target.file_name().unwrap_or_default().to_string_lossy()
        )),
        AuthenticodeStatus::Invalid(code) => Err(format!(
            "Цифровая подпись драйвера {} недействительна ({code})! Возможна подмена — запуск заблокирован.",
            target.file_name().unwrap_or_default().to_string_lossy()
        )),
        AuthenticodeStatus::Missing => Ok(AuthenticodeStatus::Missing),
    }
}

pub fn verify_bundled_manifest(dir: &Path) -> ManifestCheckResult {
    let mut res = ManifestCheckResult {
        checked: BUNDLED_MANIFEST.len(),
        missing: Vec::new(),
        mismatched: Vec::new(),
    };

    for &(rel, expected_sha256) in BUNDLED_MANIFEST {
        let path = dir.join(rel);
        if !path.is_file() {
            res.missing.push(rel.to_string());
            continue;
        }
        match sha256_file_hex(&path) {
            Ok(actual) if actual.eq_ignore_ascii_case(expected_sha256) => {}
            _ => res.mismatched.push(rel.to_string()),
        }
    }

    res
}

fn should_track_protected_rel(rel: &str) -> bool {
    let lower = rel.to_lowercase();
    if lower.starts_with("bin/") {
        return lower.ends_with(".exe") || lower.ends_with(".dll") || lower.ends_with(".sys");
    }
    if lower.starts_with("lua/") {
        return lower.ends_with(".lua");
    }
    if !lower.contains('/') && lower.starts_with("general") && lower.ends_with(".bat") {
        return true;
    }
    false
}

fn collect_protected_hashes(
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let entries = fs::read_dir(current)
        .map_err(|e| format!("Не удалось прочитать папку {}: {e}", current.display()))?;
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_dir() {
            collect_protected_hashes(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| format!("Ошибка пути: {e}"))?
                .to_string_lossy()
                .replace('\\', "/");
            if should_track_protected_rel(&rel) {
                let hash = sha256_file_hex(&path)?;
                out.insert(rel, hash);
            }
        }
    }
    Ok(())
}

fn normalize_dir_key(dir: &Path) -> String {
    let canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    canon.to_string_lossy().to_lowercase()
}

pub fn save_updated_dir_hashes(
    store_path: &Path,
    zapret_dir: &Path,
    version: &str,
) -> Result<usize, String> {
    let mut files = BTreeMap::new();
    collect_protected_hashes(zapret_dir, zapret_dir, &mut files)?;
    let count = files.len();

    let mut store: SavedHashStore = fs::read_to_string(store_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let dir_key = normalize_dir_key(zapret_dir);
    store.records.retain(|r| r.dir_key != dir_key);
    store.records.push(SavedHashRecord {
        dir_key,
        version: version.to_string(),
        files,
    });

    if let Some(parent) = store_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Не удалось создать папку настроек: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&store)
        .map_err(|e| format!("Ошибка сериализации реестра хэшей: {e}"))?;
    fs::write(store_path, json).map_err(|e| format!("Не удалось сохранить реестр хэшей: {e}"))?;
    Ok(count)
}

fn verify_saved_hashes(
    store_path: &Path,
    zapret_dir: &Path,
) -> Option<(String, ManifestCheckResult)> {
    let raw = fs::read_to_string(store_path).ok()?;
    let store: SavedHashStore = serde_json::from_str(&raw).ok()?;
    let dir_key = normalize_dir_key(zapret_dir);
    let record = store.records.into_iter().find(|r| r.dir_key == dir_key)?;

    let mut res = ManifestCheckResult {
        checked: record.files.len(),
        missing: Vec::new(),
        mismatched: Vec::new(),
    };

    for (rel, expected) in &record.files {
        let path = zapret_dir.join(rel);
        if !path.is_file() {
            res.missing.push(rel.clone());
            continue;
        }
        match sha256_file_hex(&path) {
            Ok(actual) if actual.eq_ignore_ascii_case(expected) => {}
            _ => res.mismatched.push(rel.clone()),
        }
    }

    Some((record.version, res))
}

/// Восстанавливает повреждённые/подменённые файлы встроенного пакета из `source` (если сам `source` валиден).
pub fn repair_bundled_files(
    target: &Path,
    source: &Path,
    files: &[String],
) -> Result<usize, String> {
    let src_check = verify_bundled_manifest(source);
    if !src_check.is_ok() {
        return Err(format!(
            "Эталонные ресурсы приложения также повреждены или подменены ({}). Переустановите Zapret UI.",
            src_check.affected_files().into_iter().take(3).collect::<Vec<_>>().join(", ")
        ));
    }

    let mut repaired = 0usize;
    for rel in files {
        let src_path = source.join(rel);
        let dst_path = target.join(rel);
        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Не удалось создать папку {}: {e}", parent.display()))?;
        }
        fs::copy(&src_path, &dst_path)
            .map_err(|e| format!("Не удалось восстановить {rel}: {e}"))?;
        repaired += 1;
    }

    Ok(repaired)
}

/// Обязательная проверка целостности перед каждым запуском `winws2.exe` / `winws.exe`.
pub fn verify_before_launch(
    zapret_dir: &Path,
    bundled_source: Option<&Path>,
    is_bundled_mode: bool,
    bundled_version: &str,
    local_version: &str,
    hash_store_path: Option<&Path>,
) -> Result<(), String> {
    // 1. Встроенный пакет эталонной версии — строгая сверка со вшитым SHA-256 манифестом + автовосстановление.
    if is_bundled_mode && local_version == bundled_version {
        let check = verify_bundled_manifest(zapret_dir);
        if !check.is_ok() {
            let affected = check.affected_files();
            if let Some(src) = bundled_source {
                repair_bundled_files(zapret_dir, src, &affected)?;
                let recheck = verify_bundled_manifest(zapret_dir);
                if !recheck.is_ok() {
                    return Err(format!(
                        "Не удалось восстановить целостность файлов ({}). Запуск заблокирован.",
                        recheck
                            .affected_files()
                            .into_iter()
                            .take(4)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            } else {
                return Err(format!(
                    "Обнаружена подмена или повреждение файлов встроенного пакета ({}). Запуск заблокирован.",
                    affected.into_iter().take(4).collect::<Vec<_>>().join(", ")
                ));
            }
        }
    } else if let Some(store_path) = hash_store_path {
        // 2. Если папка обновлялась через встроенный загрузчик с GitHub — сверяем сохранённые SHA-256.
        if let Some((saved_ver, check)) = verify_saved_hashes(store_path, zapret_dir) {
            if saved_ver != local_version || check.checked == 0 || !check.is_ok() {
                return Err(format!(
                    "Обнаружена подмена файлов zapret v{saved_ver} после обновления ({}). Переустановите пакет во вкладке «Сервис».",
                    check
                        .affected_files()
                        .into_iter()
                        .take(4)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }

    if is_bundled_mode
        && local_version != bundled_version
        && hash_store_path
            .and_then(|p| verify_saved_hashes(p, zapret_dir))
            .is_none()
    {
        return Err("Отсутствуют контрольные суммы обновлённого движка".into());
    } // 3. Во всех режимах (включая «Свою папку») проверяем цифровую подпись драйвера WinDivert.
    verify_windivert_driver(zapret_dir)?;
    Ok(())
}

/// Неинвазивная проверка для вкладки «Сервис» -> «Диагностика».
pub fn inspect_integrity(
    zapret_dir: Option<&Path>,
    is_bundled_mode: bool,
    bundled_version: &str,
    local_version: &str,
    hash_store_path: Option<&Path>,
) -> IntegrityReport {
    let updater_ok = is_valid_public_key_embedded();
    let Some(dir) = zapret_dir else {
        return IntegrityReport {
            status: if updater_ok { "warn" } else { "error" }.into(),
            detail: "Папка zapret не выбрана; Ed25519-ключ обновлений активен".into(),
        };
    };

    let driver_res = verify_windivert_driver(dir);
    let driver_ok = driver_res.is_ok();

    let (manifest_status, manifest_note) = if is_bundled_mode && local_version == bundled_version {
        let check = verify_bundled_manifest(dir);
        if check.is_ok() {
            (
                "ok",
                format!(
                    "SHA-256 встроенных файлов: OK ({} из {})",
                    check.checked, check.checked
                ),
            )
        } else {
            (
                "error",
                format!(
                    "SHA-256 не совпадает: {}",
                    check
                        .affected_files()
                        .into_iter()
                        .take(3)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        }
    } else if let Some(store_path) = hash_store_path {
        if let Some((saved_ver, check)) = verify_saved_hashes(store_path, dir) {
            if saved_ver == local_version && check.is_ok() {
                (
                    "ok",
                    format!(
                        "SHA-256 обновлённого пакета v{saved_ver}: OK ({} файлов)",
                        check.checked
                    ),
                )
            } else if saved_ver == local_version {
                (
                    "error",
                    format!(
                        "SHA-256 нарушен: {}",
                        check
                            .affected_files()
                            .into_iter()
                            .take(3)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
            } else {
                (
                    "warn",
                    "Сторонняя папка (без локального SHA-256 манифеста)".into(),
                )
            }
        } else {
            (
                "warn",
                "Сторонняя папка (без локального SHA-256 манифеста)".into(),
            )
        }
    } else {
        (
            "warn",
            "Сторонняя папка (проверяется подпись WinDivert)".into(),
        )
    };

    let driver_note = match &driver_res {
        Ok(AuthenticodeStatus::Valid) => "WinDivert64.sys: подпись Valid".to_string(),
        Ok(AuthenticodeStatus::Missing) => "WinDivert64.sys: не найден".to_string(),
        Err(e) => e.clone(),
        _ => "WinDivert64.sys: ошибка проверки".to_string(),
    };

    let updater_note = if updater_ok {
        "обновления: Ed25519"
    } else {
        "обновления: ОШИБКА ключа"
    };

    let final_status = if !driver_ok || !updater_ok || manifest_status == "error" {
        "error"
    } else if manifest_status == "warn" {
        "warn"
    } else {
        "ok"
    };

    IntegrityReport {
        status: final_status.to_string(),
        detail: format!("{manifest_note}; {driver_note}; {updater_note}"),
    }
}

pub fn hash_store_path_from_config(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("zapret-hashes.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use rand_core::OsRng;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}_{nanos}_{}", std::process::id()))
    }

    #[test]
    fn embedded_public_key_is_valid() {
        assert!(is_valid_public_key_embedded());
    }

    #[test]
    fn ed25519_verifies_valid_and_rejects_tampered() {
        let sk = SigningKey::generate(&mut OsRng);
        let pk_b64 = B64.encode(sk.verifying_key().to_bytes());

        let data = b"installer binary content v0.4.0";
        let payload = release_signing_payload(data);
        let sig = sk.sign(&payload);
        let sig_text = format!("ed25519:{}\n", B64.encode(sig.to_bytes()));

        assert!(verify_ed25519_with_key(data, &sig_text, &pk_b64).is_ok());

        let tampered = b"installer binary content v0.4.1";
        assert!(verify_ed25519_with_key(tampered, &sig_text, &pk_b64).is_err());

        let other_sk = SigningKey::generate(&mut OsRng);
        let other_pk_b64 = B64.encode(other_sk.verifying_key().to_bytes());
        assert!(verify_ed25519_with_key(data, &sig_text, &other_pk_b64).is_err());
    }

    #[test]
    fn bundled_manifest_matches_actual_resources_and_detects_tampering() {
        let bundled_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("zapret")
            .join("zapret-discord-youtube-2.0.0");

        assert!(BUNDLED_MANIFEST.len() >= 30);
        let check = verify_bundled_manifest(&bundled_dir);
        assert!(
            check.is_ok(),
            "Манифест не совпал: missing={:?}, mismatched={:?}",
            check.missing,
            check.mismatched
        );

        // Копируем во временную папку, портим winws2.exe и проверяем автовосстановление
        let tmp = unique_temp_dir("zapret_integrity");
        for &(rel, _) in BUNDLED_MANIFEST {
            let src = bundled_dir.join(rel);
            let dst = tmp.join(rel);
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::copy(src, dst).unwrap();
        }
        fs::write(tmp.join("bin").join("winws2.exe"), b"EVIL_BINARY").unwrap();
        let bad = verify_bundled_manifest(&tmp);
        assert!(!bad.is_ok());
        assert!(bad.mismatched.iter().any(|f| f == "bin/winws2.exe"));

        // verify_before_launch должен автоматически восстановить из bundled_dir
        verify_before_launch(&tmp, Some(&bundled_dir), true, "2.0.0", "2.0.0", None)
            .expect("auto-repair should succeed");
        assert!(verify_bundled_manifest(&tmp).is_ok());

        // Без эталонного источника запуск должен быть заблокирован
        fs::write(tmp.join("bin").join("winws2.exe"), b"EVIL_BINARY").unwrap();
        assert!(verify_before_launch(&tmp, None, true, "2.0.0", "2.0.0", None).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(windows)]
    #[test]
    fn windivert_authenticode_passes_on_real_and_fails_on_fake() {
        let real_sys = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("zapret")
            .join("zapret-discord-youtube-2.0.0")
            .join("bin")
            .join("WinDivert64.sys");
        assert_eq!(
            verify_authenticode_signature(&real_sys),
            AuthenticodeStatus::Valid
        );

        let tmp = unique_temp_dir("zapret_fake_sys");
        fs::create_dir_all(tmp.join("bin")).unwrap();
        let fake_sys = tmp.join("bin").join("WinDivert64.sys");
        fs::write(&fake_sys, b"fake unsigned driver").unwrap();
        assert_ne!(
            verify_authenticode_signature(&fake_sys),
            AuthenticodeStatus::Valid
        );
        assert!(verify_windivert_driver(&tmp).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }
}

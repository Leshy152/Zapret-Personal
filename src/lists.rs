use crate::bundled::ensure_default_user_lists;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct UserListData {
    pub kind: String, // "general" | "exclude" | "ipset_exclude"
    pub file_name: String,
    pub content: String,
    pub entry_count: usize,
}

fn resolve_list_file(zapret_dir: &Path, kind: &str) -> Result<(String, PathBuf), String> {
    let file_name = match kind {
        "general" => "list-general-user.txt",
        "exclude" => "list-exclude-user.txt",
        "ipset_exclude" => "ipset-exclude-user.txt",
        _ => return Err(format!("Неизвестный тип списка: {kind}")),
    };
    Ok((
        file_name.to_string(),
        zapret_dir.join("lists").join(file_name),
    ))
}

fn default_placeholder(kind: &str) -> &'static str {
    match kind {
        "ipset_exclude" => "203.0.113.113/32\r\n",
        "general" => "# Never leave this file empty\r\ndomain.example.abc\r\n",
        _ => "domain.example.abc\r\n",
    }
}

fn count_entries(content: &str) -> usize {
    content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .count()
}

pub fn read_user_list(zapret_dir: &Path, kind: &str) -> Result<UserListData, String> {
    ensure_default_user_lists(zapret_dir);
    let (file_name, path) = resolve_list_file(zapret_dir, kind)?;
    let content =
        fs::read_to_string(&path).unwrap_or_else(|_| default_placeholder(kind).to_string());
    let entry_count = count_entries(&content);
    Ok(UserListData {
        kind: kind.to_string(),
        file_name,
        content,
        entry_count,
    })
}

pub fn save_user_list(
    zapret_dir: &Path,
    kind: &str,
    raw_content: &str,
) -> Result<UserListData, String> {
    let lists_dir = zapret_dir.join("lists");
    fs::create_dir_all(&lists_dir).map_err(|e| format!("Не удалось создать папку lists: {e}"))?;

    let (file_name, path) = resolve_list_file(zapret_dir, kind)?;

    let cleaned_lines: Vec<&str> = raw_content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    // Flowseal winws2 requires non-empty user list files; keep safe placeholder if cleared.
    let final_content = if cleaned_lines.iter().all(|l| l.starts_with('#')) {
        default_placeholder(kind).to_string()
    } else {
        let mut s = cleaned_lines.join("\r\n");
        s.push_str("\r\n");
        s
    };

    fs::write(&path, &final_content)
        .map_err(|e| format!("Не удалось сохранить {file_name}: {e}"))?;

    let entry_count = count_entries(&final_content);
    Ok(UserListData {
        kind: kind.to_string(),
        file_name,
        content: final_content,
        entry_count,
    })
}

pub fn add_user_list_entry(
    zapret_dir: &Path,
    kind: &str,
    entry: &str,
) -> Result<UserListData, String> {
    let clean = normalize_entry(kind, entry)?;
    let current = read_user_list(zapret_dir, kind)?;

    let already_present = current
        .content
        .lines()
        .map(str::trim)
        .any(|l| l.eq_ignore_ascii_case(&clean));

    if already_present {
        return Ok(current);
    }

    let mut updated = current.content;
    if !updated.ends_with('\n') && !updated.is_empty() {
        updated.push_str("\r\n");
    }
    updated.push_str(&clean);
    updated.push_str("\r\n");

    save_user_list(zapret_dir, kind, &updated)
}

fn normalize_entry(kind: &str, raw: &str) -> Result<String, String> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return Err("Введите домен или IP-адрес.".to_string());
    }
    if kind != "ipset_exclude" {
        if let Some(rest) = s
            .strip_prefix("https://")
            .or_else(|| s.strip_prefix("http://"))
        {
            s = rest.to_string();
        }
        if let Some((host, _)) = s.split_once('/') {
            s = host.to_string();
        }
        s = s.trim_start_matches("www.").to_lowercase();
    }
    if s.contains(char::is_whitespace) {
        return Err("Запись не должна содержать пробелы.".to_string());
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn saves_normalizes_and_protects_empty_user_list() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("zapret_lists_{nanos}_{}", std::process::id()));
        fs::create_dir_all(dir.join("lists")).unwrap();

        let added = add_user_list_entry(&dir, "general", "https://www.ChatGPT.com/path").unwrap();
        assert!(added.content.contains("chatgpt.com"));

        // Clearing file keeps safe placeholder
        let cleared = save_user_list(&dir, "general", "   \n  ").unwrap();
        assert!(cleared.content.contains("domain.example.abc"));
        assert!(cleared.entry_count >= 1);

        let _ = fs::remove_dir_all(&dir);
    }
}

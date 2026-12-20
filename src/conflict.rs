use crate::AppHandle;
use serde::{Deserialize, Serialize};
use std::{os::windows::process::CommandExt, path::Path, process::Command};

pub const BUSY: &str = "Фильтр уже занят другим экземпляром winws2.";
pub fn duplicate(text: &str) -> bool {
    text.to_ascii_lowercase()
        .contains("winws2 is already running with the same filter")
}
#[derive(Serialize, Deserialize)]
struct Plan {
    kind: String,
    id: u32,
    path: String,
    born: String,
}
pub fn free_filter(
    app: &AppHandle,
    exe: &Path,
    args: &[String],
    live: &impl Fn() -> bool,
) -> Result<bool, String> {
    let filters: Vec<_> = args.iter().filter(|v| v.starts_with("--wf-")).collect();
    if filters.is_empty() {
        return Err(BUSY.into());
    }
    let bundled = crate::bundled::resolve_ascii_runtime_dir(app)
        .join("bin")
        .join("winws2.exe");
    let ps = std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or(BUSY)?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut cmd = Command::new(ps);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        include_str!("conflict.ps1"),
    ])
    .env("ZP_FILTERS", serde_json::to_string(&filters).unwrap())
    .env(
        "ZP_BUNDLED",
        if exe == bundled {
            bundled.as_os_str()
        } else {
            std::ffi::OsStr::new("")
        },
    )
    .env_remove("ZP_CONFIRM")
    .creation_flags(0x08000000);
    let found = cmd.output().map_err(|e| format!("{BUSY} {e}"))?;
    if !found.status.success() {
        return Err(BUSY.into());
    }
    let plan: Plan = serde_json::from_slice(&found.stdout).map_err(|_| BUSY.to_string())?;
    let service = plan.kind == "service";
    if plan.kind != "orphan" {
        if cfg!(test) {
            return Err(format!("Test refuses to switch: {}", plan.kind));
        }
        let kind = if service {
            "службу Windows «zapret» до следующего запуска службы"
        } else {
            "другую копию winws2"
        };
        let answer=rfd::MessageDialog::new().set_title("Zapret — фильтр занят")
 .set_description(format!("Остановить {kind} и включить выбранную стратегию?\n\n{}  ·  PID {}\n\nНастройки автозапуска не изменятся.",plan.path,plan.id))
 .set_buttons(rfd::MessageButtons::YesNo).show();
        if answer != rfd::MessageDialogResult::Yes {
            return Err(format!("{BUSY} Существующий процесс оставлен включённым."));
        }
    }
    if !live() {
        return Err("Запуск отменён".into());
    }
    let stopped = cmd
        .env("ZP_CONFIRM", serde_json::to_string(&plan).unwrap())
        .output()
        .map_err(|e| e.to_string())?;
    if !stopped.status.success() {
        #[cfg(test)]
        eprintln!(
            "stop failed {:?}: {}",
            stopped.status,
            String::from_utf8_lossy(&stopped.stderr)
        );
        return Err(format!(
            "{BUSY} Процесс изменился или Windows не разрешила остановку. Повторите запуск."
        ));
    }
    Ok(service)
}
pub fn restore_service() {
    if let Some(root) = std::env::var_os("SystemRoot") {
        let _ = Command::new(std::path::PathBuf::from(root).join(r"System32\sc.exe"))
            .args(["start", "zapret"])
            .creation_flags(0x08000000)
            .output();
    }
}

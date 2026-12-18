use std::path::PathBuf;
use std::{
    io,
    mem::{size_of, zeroed},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, Threading::*},
};
pub const NAME: &str = "TgWsProxy_windows.exe";
const KNOWN: &str = "859575ced24c65fadfa189bef8c75611f3f0a149633e553320434625fa84d67a";
pub fn path() -> PathBuf {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
        .join("ZapretPersonal")
        .join("Proxy")
        .join(NAME);
    let old = PathBuf::from(std::env::var_os("USERPROFILE").unwrap())
        .join("Desktop")
        .join(NAME);
    if !local.exists() && old.is_file() {
        old
    } else {
        local
    }
}
pub fn installed() -> Option<(String, String)> {
    let p = path();
    if !p.is_file() {
        return None;
    }
    if let Ok(s) = std::fs::read_to_string(p.with_extension("verified")) {
        if let Ok(pair) = serde_json::from_str::<(String, String)>(&s) {
            return Some(pair);
        }
    }
    Some(("1.12.0".into(), KNOWN.into()))
}
pub fn intact() -> bool {
    let Some((_, expected)) = installed() else {
        return false;
    };
    std::fs::read(path()).is_ok_and(|b| crate::updates::hash(&b) == expected)
}
struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn find(stop: bool) -> io::Result<Vec<Owned>> {
    unsafe {
        let expected = path();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snap = Owned(snap);
        let mut e: PROCESSENTRY32W = zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as _;
        let mut found = vec![];
        check(Process32FirstW(snap.0, &mut e))?;
        loop {
            let name = String::from_utf16_lossy(&e.szExeFile);
            if name
                .trim_end_matches('\0')
                .eq_ignore_ascii_case("TgWsProxy_windows.exe")
            {
                let h = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | if stop { PROCESS_TERMINATE } else { 0 },
                    0,
                    e.th32ProcessID,
                );
                if !h.is_null() {
                    let h = Owned(h);
                    let mut buf = [0; 1024];
                    let mut len = 1024;
                    if QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut len) != 0
                        && String::from_utf16_lossy(&buf[..len as usize])
                            .eq_ignore_ascii_case(&expected.to_string_lossy())
                    {
                        found.push(h)
                    }
                } else if io::Error::last_os_error().raw_os_error() == Some(5) {
                    return Err(io::Error::from_raw_os_error(5));
                }
            }
            if Process32NextW(snap.0, &mut e) == 0 {
                break;
            }
        }
        Ok(found)
    }
}
pub fn running() -> bool {
    find(false).is_ok_and(|v| !v.is_empty())
}
pub fn set(on: bool) -> io::Result<()> {
    let processes = find(!on)?;
    if !on {
        for h in processes.into_iter().rev() {
            unsafe {
                if TerminateProcess(h.0, 0) == 0 && running() {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        return Ok(());
    }
    if !processes.is_empty() {
        return Ok(());
    }
    if !intact() {
        return Err(io::Error::other(
            "Файл отсутствует или изменён. Откройте Сервис → Проверить обновления.",
        ));
    }
    let file = path();
    let dir = file.parent().unwrap();
    if !crate::admin::is_elevated() {
        std::process::Command::new(&file).current_dir(dir).spawn()?;
        return Ok(());
    }
    // This task has no triggers. It runs only on demand with standard user privileges.
    use std::os::windows::process::CommandExt;
    let script = r#"
$ErrorActionPreference='Stop'
$id=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$service=New-Object -ComObject Schedule.Service
$service.Connect()
$task=$service.NewTask(0)
$task.Principal.UserId=$id
$task.Principal.LogonType=3
$task.Principal.RunLevel=0
$task.Settings.DisallowStartIfOnBatteries=$false
$task.Settings.StopIfGoingOnBatteries=$false
$task.Settings.ExecutionTimeLimit='PT0S'
$task.Settings.MultipleInstances=2
$action=$task.Actions.Create(0)
$action.Path=$env:TGWS_FILE
$action.WorkingDirectory=Split-Path -LiteralPath $env:TGWS_FILE
$folder=$service.GetFolder('\')
$t=$folder.RegisterTaskDefinition("ZapretPersonalTgWs-$id",$task,6,$id,$null,3,$null)
$null=$t.Run($null)
"#;
    let ps = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let status = std::process::Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("TGWS_FILE", &file)
        .creation_flags(0x08000000)
        .status()?;
    if status.success() {
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if running() {
                return Ok(());
            }
        }
    }
    Err(io::Error::other(
        "Не удалось запустить прокси через Планировщик Windows",
    ))
}

use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};

pub fn flag(action: &str) -> Option<&'static str> {
    match action {
        "toggle" => Some("--uac-start"),
        "auto" => Some("--uac-auto"),
        "on" => Some("--uac-enable"),
        "off" => Some("--uac-disable"),
        _ => None,
    }
}
pub fn resume(arg: &str, admin: bool) -> Option<&'static str> {
    if !admin {
        return None;
    }
    match arg {
        "--uac-start" => Some("toggle"),
        "--uac-auto" => Some("auto"),
        "--uac-enable" => Some("on"),
        "--uac-disable" => Some("off"),
        _ => None,
    }
}
fn message(e: std::io::Error) -> String {
    if e.raw_os_error() == Some(1223) {
        "Запуск отменён. Чтобы повторить, нажмите кнопку ещё раз.".into()
    } else {
        format!("Не удалось запросить права администратора. {e}")
    }
}
pub fn request(arg: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(message)?;
    let file: Vec<_> = exe.as_os_str().encode_wide().chain([0]).collect();
    let verb: Vec<_> = "runas".encode_utf16().chain([0]).collect();
    let params: Vec<_> = arg.encode_utf16().chain([0]).collect();
    // Only the current executable and one constant action flag are passed to Windows.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of_val(&info) as u32;
    info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = 1;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(message(std::io::Error::last_os_error()));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_start_and_auto_request_rights() {
        for c in ["toggle", "auto"] {
            let f = flag(c).unwrap();
            assert_eq!(resume(f, true), Some(c));
            assert_eq!(resume(f, false), None);
        }
        for c in ["probe", "strategy", "update", "save", ""] {
            assert!(flag(c).is_none());
            assert!(resume(c, true).is_none());
        }
    }
    #[test]
    fn cancellation() {
        assert!(message(std::io::Error::from_raw_os_error(1223)).contains("отменён"));
    }
}

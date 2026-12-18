use std::{ptr::null_mut, time::Duration};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, HANDLE},
    Security::{
        Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES,
    },
    System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
};
pub struct Signal(HANDLE);
impl Drop for Signal {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
impl Signal {
    // The only operation exposed across integrity levels is bringing the window back.
    pub fn acquire(name: &str, handoff: bool) -> std::io::Result<Option<Self>> {
        let name: Vec<_> = name.encode_utf16().chain([0]).collect();
        let label: Vec<_> = "S:(ML;;NW;;;ME)".encode_utf16().chain([0]).collect();
        for attempt in 0..=100 {
            let mut sd = null_mut();
            let (handle, code) = unsafe {
                if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    label.as_ptr(),
                    1,
                    &mut sd,
                    null_mut(),
                ) == 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                let sa = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: sd,
                    bInheritHandle: 0,
                };
                let h = CreateEventW(&sa, 0, 0, name.as_ptr());
                let code = GetLastError();
                LocalFree(sd);
                (h, code)
            };
            if handle.is_null() {
                return Err(std::io::Error::from_raw_os_error(code as i32));
            }
            let event = Self(handle);
            if code != ERROR_ALREADY_EXISTS {
                return Ok(Some(event));
            }
            if !handoff || attempt == 100 {
                unsafe {
                    SetEvent(handle);
                }
                return Ok(None);
            }
            drop(event);
            std::thread::sleep(Duration::from_millis(50));
        }
        unreachable!()
    }
    pub fn listen(self, show: impl Fn() + Send + 'static) {
        let h = self.0 as usize;
        std::mem::forget(self);
        std::thread::spawn(move || {
            let signal = Self(h as HANDLE);
            while unsafe { WaitForSingleObject(signal.0, u32::MAX) } == 0 {
                show();
            }
        });
    }
}
#[test]
fn duplicate_requests_restore() {
    let name = format!("Local\\ZapretPersonalTest{}", std::process::id());
    let first = Signal::acquire(&name, false).unwrap().unwrap();
    assert!(Signal::acquire(&name, false).unwrap().is_none());
    assert_eq!(unsafe { WaitForSingleObject(first.0, 500) }, 0);
    drop(first);
    assert!(Signal::acquire(&name, false).unwrap().is_some());
}

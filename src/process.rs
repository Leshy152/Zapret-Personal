use crate::strategy::ParsedCommand;
use crate::AppHandle;
use serde::Serialize;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize)]
pub struct ProcessStatus {
    pub state: String, // "stopped" | "starting" | "running" | "error"
    pub strategy: Option<String>,
    pub engine: Option<String>,
    pub pid: Option<u32>,
    pub error: Option<String>,
}

impl Default for ProcessStatus {
    fn default() -> Self {
        Self {
            state: "stopped".to_string(),
            strategy: None,
            engine: None,
            pid: None,
            error: None,
        }
    }
}

#[cfg(windows)]
struct JobObject {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for JobObject {}

#[cfg(windows)]
impl JobObject {
    fn create_kill_on_close() -> Option<Self> {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }

    fn assign(&self, child: &Child) {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        unsafe {
            let proc_handle = child.as_raw_handle();
            let _ = AssignProcessToJobObject(self.handle, proc_handle.cast());
        }
    }
}

#[cfg(windows)]
impl Drop for JobObject {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

struct RunningHandle {
    generation: u64,
    child: Arc<Mutex<Option<Child>>>,
    #[cfg(windows)]
    _job: Option<JobObject>,
}

pub struct ProcessManager {
    generation: u64,
    running: Option<RunningHandle>,
    status: ProcessStatus,
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self {
            generation: 0,
            running: None,
            status: ProcessStatus::default(),
        }
    }
}

impl ProcessManager {
    pub fn status(&self) -> ProcessStatus {
        self.status.clone()
    }

    pub fn stop(&mut self) -> ProcessStatus {
        self.generation = self.generation.wrapping_add(1);
        if let Some(handle) = self.running.take() {
            if let Ok(mut guard) = handle.child.lock() {
                if let Some(mut child) = guard.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            // Dropping `_job` closes the Job Object handle and terminates any descendants.
        }
        self.status = ProcessStatus {
            state: "stopped".to_string(),
            strategy: self.status.strategy.clone(),
            engine: None,
            pid: None,
            error: None,
        };
        self.status.clone()
    }
}

pub fn start_process(
    manager: &Arc<Mutex<ProcessManager>>,
    app: &AppHandle,
    strategy_name: String,
    parsed: ParsedCommand,
) -> ProcessStatus {
    start_serial(manager, app, strategy_name, parsed, None)
}

fn start_serial(
    manager: &Arc<Mutex<ProcessManager>>,
    app: &AppHandle,
    strategy_name: String,
    parsed: ParsedCommand,
    expected: Option<u64>,
) -> ProcessStatus {
    // Serialize the entire launch, including the interval before child registration.
    static LAUNCH: Mutex<()> = Mutex::new(());
    let _launch = LAUNCH.lock().unwrap_or_else(|e| e.into_inner());
    let ticket = {
        let mut m = manager.lock().unwrap();
        if expected.is_some_and(|n| m.generation != n) {
            return m.status();
        }
        m.stop();
        m.status = ProcessStatus {
            state: "starting".into(),
            strategy: Some(strategy_name.clone()),
            engine: Some(parsed.engine.clone()),
            ..Default::default()
        };
        m.generation
    };
    let live = || manager.lock().unwrap().generation == ticket;
    let mut restore = false;
    let result = (|| -> Result<ProcessStatus, String> {
        let args = if crate::config::load_config(&app.0.join("config.json")).happ
            && parsed.engine == "winws2"
        {
            crate::happ::apply(&parsed.args, &crate::happ::adapters()?)?
        } else {
            parsed.args.clone()
        };
        for attempt in 0..3 {
            if attempt != 0 {
                std::thread::sleep(Duration::from_millis(450));
            }
            if !live() {
                return Err("Запуск отменён".into());
            }
            let mut child = Command::new(&parsed.executable)
                .args(&args)
                .current_dir(&parsed.working_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("Не удалось запустить процесс: {e}"))?;
            let job = JobObject::create_kill_on_close();
            if let Some(j) = &job {
                j.assign(&child);
            }
            std::thread::sleep(Duration::from_millis(350));
            match child.try_wait() {
                Ok(None) => {
                    return Ok(watch(
                        manager,
                        app,
                        strategy_name.clone(),
                        parsed.clone(),
                        child,
                        job,
                        ticket,
                        expected.is_none() && attempt == 0,
                    ))
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("Ошибка проверки процесса: {err}"));
                }
                Ok(Some(status)) => {
                    let msg = read_child_failure(&mut child, status.code());
                    if parsed.engine != "winws2" || !crate::conflict::duplicate(&msg) {
                        return Err(msg);
                    }
                    if attempt == 2 {
                        break;
                    }
                    if attempt == 1 && live() {
                        match crate::conflict::free_filter(app, &parsed.executable, &args, &live) {
                            Ok(service) => restore = service,
                            Err(e) if e == crate::conflict::BUSY => {}
                            Err(e) => return Err(e),
                        }
                    }
                }
            }
        }
        Err(format!(
            "{} Закройте другую копию Zapret и повторите запуск.",
            crate::conflict::BUSY
        ))
    })();
    if restore && !matches!(&result,Ok(s) if s.state=="running") {
        crate::conflict::restore_service()
    }
    result.unwrap_or_else(|message| {
        let mut m = manager.lock().unwrap();
        if m.generation == ticket {
            m.status = ProcessStatus {
                state: "error".into(),
                strategy: Some(strategy_name),
                engine: Some(parsed.engine),
                pid: None,
                error: Some(message),
            };
        }
        m.status()
    })
}

fn watch(
    manager: &Arc<Mutex<ProcessManager>>,
    app: &AppHandle,
    strategy_name: String,
    parsed: ParsedCommand,
    child: Child,
    job: Option<JobObject>,
    ticket: u64,
    allow_retry: bool,
) -> ProcessStatus {
    let pid = child.id();
    let child_arc = Arc::new(Mutex::new(Some(child)));
    let generation: u64;

    let running_status = ProcessStatus {
        state: "running".to_string(),
        strategy: Some(strategy_name.clone()),
        engine: Some(parsed.engine.clone()),
        pid: Some(pid),
        error: None,
    };

    {
        let mut guard = manager.lock().unwrap();
        if guard.generation != ticket {
            if let Some(mut c) = child_arc.lock().unwrap().take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            return guard.status();
        }
        guard.generation = guard.generation.wrapping_add(1);
        generation = guard.generation;
        guard.running = Some(RunningHandle {
            generation,
            child: Arc::clone(&child_arc),
            #[cfg(windows)]
            _job: job,
        });
        guard.status = running_status.clone();
    }

    // Background watcher detects unexpected crashes while running.
    let manager_bg = Arc::clone(manager);
    let app_bg = app.clone();
    let strategy_bg = strategy_name;
    let engine_bg = parsed.engine.clone();

    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(600));

        // Check if this generation is still active.
        let is_current = {
            let guard = manager_bg.lock().unwrap();
            guard
                .running
                .as_ref()
                .map(|r| r.generation == generation)
                .unwrap_or(false)
        };
        if !is_current {
            break;
        }

        let exited: Option<Option<i32>> = {
            if let Ok(mut cg) = child_arc.lock() {
                if let Some(ref mut c) = *cg {
                    match c.try_wait() {
                        Ok(Some(st)) => Some(st.code()),
                        Ok(None) => None,
                        Err(_) => Some(None),
                    }
                } else {
                    break;
                }
            } else {
                break;
            }
        };

        if let Some(code) = exited {
            let reason = {
                if let Ok(mut cg) = child_arc.lock() {
                    if let Some(mut c) = cg.take() {
                        read_child_failure(&mut c, code)
                    } else {
                        "Процесс неожиданно завершился.".to_string()
                    }
                } else {
                    "Процесс неожиданно завершился.".to_string()
                }
            };

            if allow_retry && engine_bg == "winws2" && crate::conflict::duplicate(&reason) {
                let st = start_serial(&manager_bg, &app_bg, strategy_bg, parsed, Some(generation));
                let _ = app_bg.emit("zapret-state-changed", st);
                break;
            }
            let reason = if crate::conflict::duplicate(&reason) {
                crate::conflict::BUSY.to_string()
            } else {
                reason
            };
            let updated = {
                let mut guard = manager_bg.lock().unwrap();
                let still_same = guard
                    .running
                    .as_ref()
                    .map(|r| r.generation == generation)
                    .unwrap_or(false);
                if !still_same {
                    break;
                }
                guard.running = None;
                let st = ProcessStatus {
                    state: "error".to_string(),
                    strategy: Some(strategy_bg),
                    engine: Some(engine_bg),
                    pid: None,
                    error: Some(reason),
                };
                guard.status = st.clone();
                st
            };

            let _ = app_bg.emit("zapret-state-changed", updated);
            break;
        }
    });

    running_status
}

fn read_child_failure(child: &mut Child, code: Option<i32>) -> String {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_end(&mut bytes);
    }
    bytes.push(b'\n');
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_end(&mut bytes);
    }
    let err_buf = String::from_utf8_lossy(&bytes);
    if crate::conflict::duplicate(&err_buf) {
        return "A copy of winws2 is already running with the same filter".into();
    }
    let cleaned = err_buf
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" | ");

    if !cleaned.is_empty() {
        if cleaned.to_lowercase().contains("access is denied")
            || cleaned.to_lowercase().contains("windivert")
        {
            return format!(
                "Нет доступа к драйверу WinDivert (запустите от имени администратора). Детали: {cleaned}"
            );
        }
        return cleaned;
    }

    match code {
        Some(c) => format!(
            "Процесс завершился с кодом {c}. Проверьте права администратора и выбранную стратегию."
        ),
        None => "Процесс неожиданно завершился.".to_string(),
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    #[test]
    fn narrow_error_detection() {
        assert!(crate::conflict::duplicate(
            "A copy of winws2 is already running with the same filter\r\n"
        ));
        assert!(!crate::conflict::duplicate("WinDivert: access is denied"));
        assert!(!crate::conflict::duplicate(
            "A copy of winws2 is already running with a different filter"
        ));
    }
    #[test]
    fn stale_retry_does_not_override_stop() {
        let manager = Arc::new(Mutex::new(ProcessManager::default()));
        let (tx, _) = std::sync::mpsc::channel();
        let app = AppHandle(std::env::temp_dir(), tx);
        manager.lock().unwrap().stop();
        let cmd = ParsedCommand {
            executable: "invalid".into(),
            working_dir: "invalid".into(),
            args: vec![],
            engine: "winws2".into(),
        };
        assert_eq!(
            start_serial(&manager, &app, String::new(), cmd, Some(0)).state,
            "stopped"
        );
    }
    #[test]
    #[ignore = "Windows integration test using a dedicated dummy engine"]
    fn simulate_conflicts() {
        let (tx, _) = std::sync::mpsc::channel();
        let app = AppHandle(
            std::env::current_dir()
                .unwrap()
                .join(format!("target/simulation-{}", std::process::id())),
            tx,
        );
        assert!(app.0.to_string_lossy().is_ascii());
        let bin = crate::bundled::resolve_ascii_runtime_dir(&app).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("winws2.exe");
        let built = Command::new("rustc")
            .args(["--edition=2021", "tests/fixtures/dummy.rs", "-o"])
            .arg(&exe)
            .status()
            .unwrap();
        assert!(built.success());
        let manager = Arc::new(Mutex::new(ProcessManager::default()));
        let flag = format!("--wf-test-only={}", std::process::id());
        let run = |mode: &str| {
            start_process(
                &manager,
                &app,
                "test".into(),
                ParsedCommand {
                    executable: exe.clone(),
                    working_dir: bin.clone(),
                    args: vec![flag.clone(), mode.into()],
                    engine: "winws2".into(),
                },
            )
        };
        let first = run("transient");
        assert_eq!(first.state, "running", "{:?}", first.error);
        manager.lock().unwrap().stop();
        let other = run("unrelated");
        assert!(other.error.unwrap().contains("invalid test argument"));
        // Even matching arguments must not trigger automatic takeover from a live parent.
        let mut managed = Command::new(&exe)
            .current_dir(&bin)
            .args([&flag, "holder"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let denied =
            crate::conflict::free_filter(&app, &exe, std::slice::from_ref(&flag), &|| true);
        assert!(denied.unwrap_err().contains("external"));
        assert!(managed.try_wait().unwrap().is_none());
        let mismatch =
            crate::conflict::free_filter(&app, &exe, &[format!("{flag}-different")], &|| true);
        assert_eq!(mismatch.unwrap_err(), crate::conflict::BUSY);
        assert!(managed.try_wait().unwrap().is_none());
        managed.kill().unwrap();
        managed.wait().unwrap();
        let fake_parent = Command::new(&exe)
            .current_dir(&bin)
            .args([&flag, "parent"])
            .status()
            .unwrap();
        assert!(fake_parent.success());
        std::thread::sleep(Duration::from_millis(250));
        let result = run("conflict");
        assert_eq!(result.state, "running", "{:?}", result.error);
        manager.lock().unwrap().stop();
        println!(
            "Verified automatic recovery from an orphaned matching fixture, PID {:?}",
            result.pid
        );
    }
}

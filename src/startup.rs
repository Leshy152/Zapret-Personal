use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};
const SCRIPT: &str = r#"
$ErrorActionPreference='Stop'
$id=[Security.Principal.WindowsIdentity]::GetCurrent()
$name="ZapretPersonal-"+$id.User.Value
$exe=$env:ZAPRET_PERSONAL_EXE
$service=New-Object -ComObject Schedule.Service
$service.Connect()
$folder=$service.GetFolder('\')
$existing=$null
try{$existing=$folder.GetTask($name)}catch{if($_.Exception.HResult -ne -2147024894){throw}}
if($env:ZAPRET_PERSONAL_MODE -eq 'query'){
 if($existing -and $existing.Enabled -and $existing.Definition.Actions.Item(1).Path -eq $exe -and $existing.Definition.Actions.Item(1).Arguments -eq '--startup'){Write-Output 'ON'}else{Write-Output 'OFF'}
 exit 0
}
if($env:ZAPRET_PERSONAL_MODE -eq 'off'){
 if($existing){$folder.DeleteTask($name,0)}
 exit 0
}
if($env:ZAPRET_PERSONAL_MODE -ne 'on'){throw 'unknown operation'}
$task=$service.NewTask(0)
$task.RegistrationInfo.Description='Zapret Personal - restore selected strategy at user logon'
$task.Principal.UserId=$id.User.Value
$task.Principal.LogonType=3
$task.Principal.RunLevel=1
$task.Settings.DisallowStartIfOnBatteries=$false
$task.Settings.StopIfGoingOnBatteries=$false
$task.Settings.ExecutionTimeLimit='PT0S'
$task.Settings.MultipleInstances=2
$trigger=$task.Triggers.Create(9)
$trigger.UserId=$id.User.Value
$action=$task.Actions.Create(0)
$action.Path=$exe
$action.Arguments='--startup'
$action.WorkingDirectory=Split-Path -LiteralPath $exe
$null=$folder.RegisterTaskDefinition($name,$task,6,$id.User.Value,$null,3,$null)
"#;
pub fn task(mode: &str) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let ps = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("ZAPRET_PERSONAL_EXE", exe)
        .env("ZAPRET_PERSONAL_MODE", mode)
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(
            "Планировщик Windows недоступен. Откройте приложение от имени администратора.".into(),
        );
    }
    Ok(if mode == "query" {
        String::from_utf8_lossy(&output.stdout).trim() == "ON"
    } else {
        mode == "on"
    })
}

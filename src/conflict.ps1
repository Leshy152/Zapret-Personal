$ErrorActionPreference='Stop'
$me=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$session=[Diagnostics.Process]::GetCurrentProcess().SessionId
$expected=@($env:ZP_FILTERS | ConvertFrom-Json | Sort-Object)
function Get-FilterArguments([string]$line){
    # Handles both "--wf-raw-filter=value with spaces" and --wf-raw-filter="value with spaces".
    $fields=[regex]::Matches($line,'(?:[^\s"]+|"[^"]*")+')
    foreach($field in $fields){
        $arg=$field.Value.Replace('"','')
        if($arg.StartsWith('--wf-')){$arg}
    }
}
function Get-Plan($candidate){
    if($candidate.Name -ine 'winws2.exe' -or !$candidate.ExecutablePath -or !$candidate.CommandLine){return}
    $filters=@(Get-FilterArguments $candidate.CommandLine | Sort-Object)
    if(!$expected.Count -or $filters.Count -ne $expected.Count){return}
    for($i=0;$i -lt $filters.Count;$i++){if($filters[$i] -cne $expected[$i]){return}}
    $id=[int]$candidate.ProcessId
    $services=@(Get-CimInstance Win32_Service -Filter "ProcessId=$id" -OperationTimeoutSec 4)
    $kind='external'
    if($services.Count){
        if($services.Count -ne 1 -or $services[0].Name -ine 'zapret' -or $services[0].State -ne 'Running'){return}
        $kind='service'
    }else{
        if($candidate.SessionId -ne $session -or (Invoke-CimMethod -InputObject $candidate -MethodName GetOwnerSid).Sid -ne $me){return}
        $parent=Get-CimInstance Win32_Process -Filter "ProcessId=$($candidate.ParentProcessId)" -OperationTimeoutSec 4
        if($env:ZP_BUNDLED -and [IO.Path]::GetFullPath($candidate.ExecutablePath) -ieq [IO.Path]::GetFullPath($env:ZP_BUNDLED) -and (!$parent -or $parent.CreationDate -gt $candidate.CreationDate)){
            $kind='orphan'
        }
    }
    [pscustomobject]@{kind=$kind;id=$id;path=$candidate.ExecutablePath;born=$candidate.CreationDate.ToUniversalTime().Ticks.ToString()}
}
$plans=@(Get-CimInstance Win32_Process -Filter "Name='winws2.exe'" -OperationTimeoutSec 4 | ForEach-Object {Get-Plan $_})
if($plans.Count -ne 1){exit 2}
$plan=$plans[0]
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
if(!$env:ZP_CONFIRM){
    [Console]::WriteLine(($plan|ConvertTo-Json -Compress))
    exit 0
}
$before=$env:ZP_CONFIRM|ConvertFrom-Json
foreach($key in 'kind','id','path','born'){if($before.$key -cne $plan.$key){exit 3}}
$proc=[Diagnostics.Process]::GetProcessById($plan.id)
$null=$proc.Handle
if($proc.HasExited -or $proc.MainModule.FileName -ine $plan.path -or
    [math]::Abs($proc.StartTime.ToUniversalTime().Ticks-[long]$plan.born) -gt 10000){exit 4}
if($plan.kind -eq 'service'){
    $service=Get-CimInstance Win32_Service -Filter "Name='zapret'" -OperationTimeoutSec 4
    if($service.ProcessId -ne $plan.id -or $proc.HasExited){exit 5}
    $sc=Get-Service -Name zapret
    $sc.Stop()
    $sc.WaitForStatus('Stopped',[TimeSpan]::FromSeconds(6))
}else{
    $proc.Kill()
}
if(!$proc.WaitForExit(4000)){exit 6}



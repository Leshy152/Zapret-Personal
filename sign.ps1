param([string]$Signer,[string]$Exe,[switch]$Initialize)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$dir=Join-Path $env:LOCALAPPDATA 'ZapretPersonalPublisher'
$key=Join-Path $dir 'release.dpapi'
$scope=[Security.Cryptography.DataProtectionScope]::CurrentUser
if($Initialize -and !(Test-Path $key)){
 [IO.Directory]::CreateDirectory($dir) | Out-Null
 $seed=New-Object byte[] 32
 [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($seed)
 [IO.File]::WriteAllBytes($key,[Security.Cryptography.ProtectedData]::Protect($seed,$null,$scope))
}
$seed=[Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($key),$null,$scope)
if($Initialize){
 $pub=[Convert]::ToBase64String($seed) | & $Signer
 if($LASTEXITCODE -ne 0 -or $pub.Length -ne 44){throw 'Key error'}
 if((Test-Path release.pub) -and ((Get-Content release.pub -Raw).Trim() -cne $pub)){throw 'Key mismatch'}
 $pub | Set-Content release.pub -Encoding ascii
}else{
 [Convert]::ToBase64String($seed) | & $Signer $Exe
 if($LASTEXITCODE){throw 'Signing failed'}
}

# Run from the administrator-owned bundle. WinSW hosts both console applications.
# Requires PowerShell 7.4+, WinSW and the portable PG19 bin directory.
#Requires -RunAsAdministrator
#Requires -Version 7.4
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location $PSScriptRoot
$root = $PSScriptRoot
if ((& .\bin\pg_ctl.exe --version) -notmatch ' 19\.') { throw 'PG19 required' }
if (Test-Path .\pgdata) { throw 'Existing cluster. Use the installed services.' }
$pg = 'NT SERVICE\AiFinaHubPg'
$api = 'NT SERVICE\AiFinaHubApi'
function Install-HubService($id, $account, $options) {
    Copy-Item .\WinSW.exe ".\$id.exe"
    "<service><id>$id</id><name>$id</name>$options<log mode='none'/></service>" |
        Set-Content ".\$id.xml" -Encoding utf8
    sc.exe create $id binPath= "`"$root\$id.exe`"" start= demand obj= $account password= ""
    if ((Get-CimInstance Win32_Service -Filter "Name='$id'").StartName -ne $account) {
        throw 'Service identity mismatch'
    }
}
Install-HubService AiFinaHubPg $pg @'
<executable>pwsh.exe</executable>
<arguments>-NoProfile -File "%BASE%\postgres.ps1"</arguments>
<stopexecutable>%BASE%\bin\pg_ctl.exe</stopexecutable>
<stoparguments>stop -D "%BASE%\pgdata" -m fast -w</stoparguments>
'@
Install-HubService AiFinaHubApi $api @'
<executable>%BASE%\bin\aifina-server.exe</executable>
<env name="AIFINA_LAN_HOME" value="%BASE%\office"/>
<depend>AiFinaHubPg</depend>
<onfailure action="restart" delay="5 sec"/>
'@
New-Item -ItemType Directory .\pgdata
icacls .\pgdata /inheritance:r /grant:r "${pg}:(OI)(CI)F"
icacls .\office /inheritance:r /grant:r "${api}:(OI)(CI)F" '*S-1-5-32-544:(OI)(CI)F' /T
$pw = [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
New-Item -ItemType File .\installer
icacls .\installer /inheritance:r /grant:r "${pg}:R" '*S-1-5-32-544:F'
Set-Content .\installer $pw -Encoding ascii
Start-Service AiFinaHubPg
$env:AIFINA_LAN_PG_PASSWORD = $pw
$env:AIFINA_LAN_HOME = "$root\office"
try {
    $PSNativeCommandUseErrorActionPreference = $false
    foreach ($attempt in 1..60) {
        & .\bin\pg_isready.exe -h 127.0.0.1 -p 5432 -q
        if ($LASTEXITCODE -eq 0) { break }
        Start-Sleep -Seconds 1
    }
    $PSNativeCommandUseErrorActionPreference = $true
    & .\bin\aifina-server.exe --lan-provision | Out-Null
} finally {
    Remove-Item Env:AIFINA_LAN_PG_PASSWORD
    icacls .\installer /remove:g $pg
}
Set-Service AiFinaHubPg -StartupType Automatic
Set-Service AiFinaHubApi -StartupType Automatic
Start-Service AiFinaHubApi

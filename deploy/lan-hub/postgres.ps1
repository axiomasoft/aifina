$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if ($identity.Name -ne 'NT SERVICE\AiFinaHubPg' -or
    ([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole('Administrators')) {
    throw 'Restricted PG service identity required'
}
Set-Location $PSScriptRoot
if (!(Test-Path .\pgdata\PG_VERSION)) {
    & .\bin\initdb.exe -D pgdata -U postgres --auth=scram-sha-256 --pwfile=installer
}
& .\bin\pg_ctl.exe start -D pgdata -w -o '-h 127.0.0.1 -p 5432' -l pgdata\server.log
Wait-Process -Id (Get-Content .\pgdata\postmaster.pid -TotalCount 1)

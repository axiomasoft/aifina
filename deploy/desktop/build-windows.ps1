# Run in a Windows SDK shell with both HSM-backed signing identities available.
param([Parameter(Mandatory)][string]$InnoInstaller,
      [Parameter(Mandatory)][string]$Bundle,
      [Parameter(Mandatory)][string]$OutputDir,
      [switch]$SmokeInstall)
$ErrorActionPreference = 'Stop'
# https://github.com/jrsoftware/issrc/releases/tag/is-6_4_3
$sha = 'f3c42116542c4cc57263c5ba6c4feabfc49fe771f2f98a79d2f7628b8762723b'
if ((Get-FileHash $InnoInstaller -Algorithm SHA256).Hash -ne $sha) { throw 'Inno Setup SHA-256' }
$compiler = Join-Path $env:TEMP ([guid]::NewGuid().ToString())
$Bundle = (Resolve-Path $Bundle).Path
$version = (Get-Content -Raw "$PSScriptRoot/release-compatibility.json" | ConvertFrom-Json).releaseVersion
$setup = "$OutputDir\AiFina-$version.exe"
foreach ($file in 'aifina-parser-worker.exe','aifina_client.exe','aifina-launcher.exe') {
    if (!(Test-Path "$Bundle\$file" -PathType Leaf)) { throw "Missing $file" }
}
(Get-FileHash "$Bundle\aifina-parser-worker.exe" -Algorithm SHA256).Hash | Set-Content -Encoding ascii "$Bundle\worker.sha256"
try {
    $proc = Start-Process $InnoInstaller -Wait -PassThru -ArgumentList "/CURRENTUSER /VERYSILENT /NORESTART /DIR=`"$compiler`""
    if ($proc.ExitCode) { throw 'Inno Setup installation failed' }
    & "$compiler\ISCC.exe" "/DBundle=$Bundle" "/DRelease=$version" "/O$OutputDir" "$PSScriptRoot\windows.iss"
    if ($LASTEXITCODE) { throw 'ISCC failed' }
    signtool sign /sha1 $env:OV_HSM_THUMBPRINT /fd SHA256 /tr $env:TIMESTAMP_URL /td SHA256 $setup
    if ($LASTEXITCODE) { throw 'OV signature failed' }
    signtool sign /as /sha1 $env:SECONDARY_THUMBPRINT /fd SHA256 /tr $env:TIMESTAMP_URL /td SHA256 $setup
    if ($LASTEXITCODE) { throw 'Secondary signature failed' }
    signtool verify /pa /all $setup
    if ($LASTEXITCODE) { throw 'Signature verification failed' }
    if ($SmokeInstall) {
        $p = Start-Process $setup -Wait -PassThru -ArgumentList '/VERYSILENT /CURRENTUSER /NORESTART'
        if ($p.ExitCode -or !(Test-Path "$env:LOCALAPPDATA\Programs\AiFina\slot_a\aifina_client.exe")) { throw 'Install failed' }
    }
} finally {
    if (Test-Path "$compiler\unins000.exe") {
        Start-Process "$compiler\unins000.exe" -Wait -ArgumentList '/VERYSILENT /NORESTART'
    }
}

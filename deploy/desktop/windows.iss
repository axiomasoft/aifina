#if (Ver >> 8) != (EncodeVer(6,4,3,0) >> 8)
  #error Inno Setup 6.4.3 required
#endif
[Setup]
AppId=AiFina
AppName=AiFina
AppVersion={#Release}
DefaultDirName={autopf}\AiFina
DisableDirPage=yes
UsePreviousAppDir=no
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputBaseFilename=AiFina-{#Release}
Compression=lzma2
SolidCompression=yes
UninstallDisplayIcon={app}\slot_a\aifina_client.exe

[Files]
Source: "{#Bundle}\aifina-launcher.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bundle}\*"; Excludes: "aifina-launcher.exe"; DestDir: "{app}\slot_a"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "release-compatibility.json"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\AiFina"; Filename: "{app}\aifina-launcher.exe"; Parameters: "start"

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then
    if not Exec(ExpandConstant('{sys}\icacls.exe'),
      '"' + ExpandConstant('{app}') + '" /grant *S-1-15-2-1:(OI)(CI)(RX) *S-1-15-2-2:(OI)(CI)(RX)',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
      RaiseException('AiFina AppContainer ACL failed');
end;

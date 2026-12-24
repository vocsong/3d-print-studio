; The setup program for Windows. `src/windows.rs` fills in what's between two @.

[Setup]
AppId={{@ID@}
AppName=@NAME@
AppVersion=@VERSION@
AppVerName=@NAME@ @VERSION@
VersionInfoVersion=@VERSION@
WizardStyle=modern
; Without rights over the whole computer. Whoever has them can still choose to install it for everybody.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\@NAME@
DisableDirPage=no
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
SetupIconFile=@ICON@
UninstallDisplayIcon={app}\@NAME@.exe
ChangesAssociations=yes
Compression=lzma2/max
SolidCompression=yes
OutputDir=@OUT@
OutputBaseFilename=Vocs-3D-Studio-@VERSION@-setup

[Tasks]
Name: "desktop"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "@STAGE@\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\@NAME@"; Filename: "{app}\@NAME@.exe"
Name: "{autodesktop}\@NAME@"; Filename: "{app}\@NAME@.exe"; Tasks: desktop

[Registry]
; `file_types` in `src/windows.rs` writes these.
@FILE_TYPES@
; Whose messages these are. `app/src/tell.rs` uses the same name.
Root: HKA; Subkey: "Software\Classes\AppUserModelId\Vocs3DStudio"; ValueType: string; ValueName: "DisplayName"; ValueData: "@NAME@"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\AppUserModelId\Vocs3DStudio"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\Icon.png"; Flags: uninsdeletekey

[Run]
Filename: "{app}\@NAME@.exe"; Description: "{cm:LaunchProgram,@NAME@}"; Flags: nowait postinstall skipifsilent

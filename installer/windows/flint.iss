; Inno Setup 6 script for the Windows installer. From the repo root, after cargo build --release:
;   iscc /DAppVersion=0.2.4 installer\windows\flint.iss
; makes Flint-<version>-windows-x86_64-setup.exe in the repo root.
; The zip stays the update format; this is only for first installs.

#ifndef AppVersion
  #error Pass the version: iscc /DAppVersion=x.y.z
#endif
#define Root SourcePath + "..\.."
#define Art SourcePath + "art"

[Setup]
; never change the AppId: upgrades and the uninstaller find the install by it
AppId={{3698BCA2-9952-4A97-9948-DE4135D38F2D}
AppName=Flint
AppVersion={#AppVersion}
AppVerName=Flint {#AppVersion}
AppPublisher=Flint
AppPublisherURL=https://flint.mouse.pw
AppSupportURL=https://flint.mouse.pw
; per-user and no UAC prompt: the self-updater swaps flint.exe in place, so the folder must be the user's
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Flint
DisableProgramGroupPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; closes a running Flint before replacing it. Not restarted: the finish page offers to launch it
CloseApplications=yes
RestartApplications=no
UninstallDisplayName=Flint
UninstallDisplayIcon={app}\flint.exe
SetupIconFile={#Art}\flint.ico
; forced dark, needs Inno Setup 6.6+ (the runner has 6.7)
WizardStyle=modern dark
WizardImageFile={#Art}\wizard-100.bmp,{#Art}\wizard-125.bmp,{#Art}\wizard-150.bmp,{#Art}\wizard-200.bmp
WizardSmallImageFile={#Art}\wizard-small-100.bmp,{#Art}\wizard-small-125.bmp,{#Art}\wizard-small-150.bmp,{#Art}\wizard-small-200.bmp
; the small header images are 32-bit with a transparent background
WizardImageAlphaFormat=defined
Compression=lzma2/ultra64
SolidCompression=yes
OutputDir={#Root}
OutputBaseFilename=Flint-{#AppVersion}-windows-x86_64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Root}\target\release\flint.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\THIRD-PARTY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\assets\fonts\CascadiaCode-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\assets\fonts\CaskaydiaMono-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\assets\icons\LUCIDE-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Flint"; Filename: "{app}\flint.exe"
Name: "{autodesktop}\Flint"; Filename: "{app}\flint.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\flint.exe"; Description: "{cm:LaunchProgram,Flint}"; Flags: nowait postinstall skipifsilent

[Code]
procedure InitializeWizard;
begin
  { the dark header has no band, so pull the page up over its empty bottom strip }
  WizardForm.InnerNotebook.Top := WizardForm.InnerNotebook.Top - ScaleY(10);
  WizardForm.InnerNotebook.Height := WizardForm.InnerNotebook.Height + ScaleY(10);
  WizardForm.InnerNotebook.BringToFront;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  { Cancel is hidden on the finish page, so Finish takes its place }
  if CurPageID = wpFinished then
    WizardForm.NextButton.Left := WizardForm.CancelButton.Left;
end;

[UninstallDelete]
; the self-updater leaves the replaced exe here until the next start
Type: files; Name: "{app}\flint.exe.old"

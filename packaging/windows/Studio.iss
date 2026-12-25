; The Windows installer for Ouroboros Studio (Inno Setup)
;   iscc /DVersion=0.9.0 packaging\windows\Studio.iss
; expects "dist\windows\Ouroboros Studio.exe"

[Setup]
; how Windows recognises the app: never change this
AppId={{E3C95A18-4F7B-4D62-8A0E-72B1D6F4C903}
AppName=Ouroboros Studio
AppVersion={#Version}
AppVerName=Ouroboros Studio {#Version}
AppPublisher=William Maitland
AppPublisherURL=https://williammaitland.net/apps.html
AppSupportURL=https://github.com/anotherwildo/ouroboros-studio/issues
; the app holds this while it's open (src/desktop.rs), so Setup asks you to quit it first
AppMutex=OuroborosStudioIsOpen
SourceDir=..\..
OutputDir=dist
OutputBaseFilename=Ouroboros-Studio-{#Version}-Windows-Setup
DefaultDirName={autopf}\Ouroboros Studio
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\Ouroboros Studio.exe
SetupIconFile=packaging\windows\ouroboros-studio.ico
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
MinVersion=10.0.17763
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Messages]
SetupAppRunningError=Ouroboros Studio is open.%n%nQuit it first: right-click its icon by the clock and choose Quit. Then click OK to go on, or Cancel to stop.
UninstallAppRunningError=Ouroboros Studio is open.%n%nQuit it first: right-click its icon by the clock and choose Quit. Then click OK to go on, or Cancel to stop.

[Tasks]
Name: "desktopicon"; Description: "Add a desktop shortcut"; Flags: unchecked

[Files]
Source: "dist\windows\Ouroboros Studio.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Ouroboros Studio"; Filename: "{app}\Ouroboros Studio.exe"
Name: "{autodesktop}\Ouroboros Studio"; Filename: "{app}\Ouroboros Studio.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Ouroboros Studio.exe"; Description: "Open Ouroboros Studio"; Flags: nowait postinstall skipifsilent

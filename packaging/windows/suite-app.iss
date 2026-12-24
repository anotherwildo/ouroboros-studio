; The Windows installer (Inno Setup) for one of the suite's apps with its CLAP and VST3 plugins.
;   iscc /DName="Ouroboros Pedalboard" /DZip=Ouroboros-Pedalboard /DIcon=ouroboros-pedalboard /DVersion=0.3.0 packaging\windows\suite-app.iss
; expects dist\windows (Name.exe, Name.clap, Name.vst3)

; how Windows recognises each app: never change these
#if Name == "Ouroboros Pedalboard"
  #define Id "{A41D7C83-2E95-4F60-B1C8-6D03E7F52A19}"
#elif Name == "Ouroboros Vocal Booth"
  #define Id "{5F82B0E6-C37A-4D19-9A54-E1B76C08D3F2}"
#elif Name == "Ouroboros Sampler"
  #define Id "{D9063EA7-7B14-48C5-8F2D-34A9C5E1B670}"
#else
  #error Give this app an Id of its own
#endif

[Setup]
AppId={{#Id}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher=William Maitland
AppPublisherURL=https://williammaitland.net/apps.html
AppSupportURL=https://github.com/anotherwildo/ouroboros-studio/issues
SourceDir=..\..
OutputDir=dist
OutputBaseFilename={#Zip}-{#Version}-Windows-Setup
DefaultDirName={autopf}\{#Name}
DefaultGroupName={#Name}
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\{#Name}.exe
SetupIconFile=packaging\windows\{#Icon}.ico
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
MinVersion=10.0.17763
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Types]
Name: "full"; Description: "The app and the plugins"
Name: "custom"; Description: "Choose what to install"; Flags: iscustom

[Components]
Name: "app"; Description: "{#Name} app"; Types: full custom
Name: "clap"; Description: "CLAP plugin (for DAWs that use CLAP)"; Types: full custom
Name: "vst3"; Description: "VST3 plugin (most DAWs)"; Types: full custom

[Tasks]
Name: "desktopicon"; Description: "Add a desktop shortcut"; Components: app; Flags: unchecked

[Files]
Source: "dist\windows\{#Name}.exe"; DestDir: "{app}"; Components: app; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "dist\windows\{#Name}.clap"; DestDir: "{commoncf64}\CLAP"; Components: clap; Flags: ignoreversion
Source: "dist\windows\{#Name}.vst3\*"; DestDir: "{commoncf64}\VST3\{#Name}.vst3"; Components: vst3; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\{#Name}"; Filename: "{app}\{#Name}.exe"; Components: app
Name: "{autodesktop}\{#Name}"; Filename: "{app}\{#Name}.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\{#Name}.exe"; Description: "Open {#Name}"; Components: app; Flags: nowait postinstall skipifsilent

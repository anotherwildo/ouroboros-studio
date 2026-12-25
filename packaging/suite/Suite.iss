; The Ouroboros suite for Windows (Inno Setup): one installer that runs each app's own, so every
; app shows up by itself in Settings > Apps, and is updated and uninstalled on its own.
;   iscc /DVersion=2026.12 packaging\suite\Suite.iss
; expects build\suite\<key>.exe for each app (packaging\suite\fetch.py)

[Setup]
AppId={{6B2E8F17-0C4D-4A95-9D3B-F7A10C5E8264}
AppName=Ouroboros suite
AppVersion={#Version}
AppVerName=Ouroboros suite {#Version}
AppPublisher=William Maitland
AppPublisherURL=https://williammaitland.net/apps.html#suite
AppSupportURL=https://github.com/anotherwildo/ouroboros-studio/issues
SourceDir=..\..
OutputDir=dist
OutputBaseFilename=Ouroboros-Suite-{#Version}-Windows-Setup
; the suite itself leaves nothing behind: only the apps are installed
CreateAppDir=no
Uninstallable=no
SetupIconFile=packaging\windows\ouroboros-pedalboard.ico
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
MinVersion=10.0.17763
; the apps' installers are compressed already
Compression=none
WizardStyle=modern
CloseApplications=no

[Messages]
SelectComponentsDesc=Which apps should be installed?
SelectComponentsLabel2=Untick any you don't want. You can add them later by running this again, and uninstall each one by itself in Settings > Apps.
FinishedHeadingLabel=The Ouroboros suite is installed
FinishedLabelNoIcons=You'll find the apps in the Start menu, and the plugins in your DAW after it scans for new ones.
FinishedLabel=You'll find the apps in the Start menu, and the plugins in your DAW after it scans for new ones.

[Types]
Name: "full"; Description: "Everything"
Name: "custom"; Description: "Choose the apps"; Flags: iscustom

; the order here is the order in the arrays below
[Components]
Name: "studio"; Description: "Ouroboros Studio: rooms with pedals and loops, in the browser"; Types: full custom
Name: "ouroboros"; Description: "Ouroboros: six-track live looper"; Types: full custom
Name: "synth"; Description: "Ouroboros Synth: modular synth"; Types: full custom
Name: "beatpad"; Description: "Ouroboros BeatPad: drum machine for pad controllers"; Types: full custom
Name: "pedalboard"; Description: "Ouroboros Pedalboard: pedals, amps, delays and reverbs"; Types: full custom
Name: "vocalbooth"; Description: "Ouroboros Vocal Booth: a vocal chain in a room"; Types: full custom
Name: "sampler"; Description: "Ouroboros Sampler: SFZ, SoundFonts and your own recordings"; Types: full custom
Name: "midibridge"; Description: "Ouroboros MIDI Bridge: connects controllers to synths and DAWs"; Types: full custom
Name: "taecontrol"; Description: "Ouroboros TAE Control: editor for the BOSS WAZA Tube Amp Expander"; Types: full custom
Name: "controllers"; Description: "Ouroboros Controllers: sets up controllers and foot pedals"; Types: full custom

[Tasks]
Name: "clap"; Description: "CLAP plugins (for DAWs that use CLAP)"; GroupDescription: "Plugins for your DAW:"
Name: "vst3"; Description: "VST3 plugins (most DAWs)"; GroupDescription: "Plugins for your DAW:"
Name: "desktopicon"; Description: "Add desktop shortcuts"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "build\suite\*.exe"; Flags: dontcopy

[Code]
var
  Failed: String;

procedure InstallApp(Key, Title: String; Plugins: Boolean);
var
  Params, Parts: String;
  Code: Integer;
  Ok: Boolean;
begin
  if not WizardIsComponentSelected(Key) then
    exit;
  WizardForm.StatusLabel.Caption := 'Installing ' + Title + '...';
  WizardForm.Refresh;
  Params := '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP-';
  if Plugins then begin
    Parts := 'app';
    if WizardIsTaskSelected('clap') then Parts := Parts + ',clap';
    if WizardIsTaskSelected('vst3') then Parts := Parts + ',vst3';
    Params := Params + ' /TYPE=custom /COMPONENTS="' + Parts + '"';
  end;
  if WizardIsTaskSelected('desktopicon') then
    Params := Params + ' /TASKS="desktopicon"'
  else
    Params := Params + ' /TASKS=""';
  Ok := False;
  Code := -1;
  try
    ExtractTemporaryFile(Key + '.exe');
    Ok := Exec(ExpandConstant('{tmp}\') + Key + '.exe', Params, '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
  except
    Log(GetExceptionMessage);
  end;
  DeleteFile(ExpandConstant('{tmp}\') + Key + '.exe');
  Log(Title + ': exit code ' + IntToStr(Code));
  if not Ok then
    Failed := Failed + #13#10 + Title;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep <> ssInstall then
    exit;
  InstallApp('studio', 'Ouroboros Studio', False);
  InstallApp('ouroboros', 'Ouroboros', True);
  InstallApp('synth', 'Ouroboros Synth', True);
  InstallApp('beatpad', 'Ouroboros BeatPad', True);
  InstallApp('pedalboard', 'Ouroboros Pedalboard', True);
  InstallApp('vocalbooth', 'Ouroboros Vocal Booth', True);
  InstallApp('sampler', 'Ouroboros Sampler', True);
  InstallApp('midibridge', 'Ouroboros MIDI Bridge', False);
  InstallApp('taecontrol', 'Ouroboros TAE Control', True);
  InstallApp('controllers', 'Ouroboros Controllers', False);
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and (Failed <> '') then begin
    WizardForm.FinishedHeadingLabel.Caption := 'Some apps weren''t installed';
    WizardForm.FinishedLabel.Caption := 'These didn''t install:' + #13#10 + Failed + #13#10#13#10 +
      'Close them if they''re open, then run this again. The others are ready.';
  end;
end;

function GetCustomSetupExitCode: Integer;
begin
  if Failed <> '' then
    Result := 1
  else
    Result := 0;
end;

# Ouroboros Studio and the Ouroboros Pedalboard (standalone app, CLAP and VST3).
# Built on Fedora Copr from a source RPM made by .copr/Makefile. The build
# downloads the Rust crates pinned in Cargo.lock, so it runs with networking on
# (copr-cli --enable-net on): the git dependencies and nih-plug can't be vendored.
%global fallback_version 0.10.0
%global debug_package %{nil}

Name:           ouroboros-studio
Version:        %{?pkg_version}%{!?pkg_version:%{fallback_version}}
Release:        1%{?dist}
Summary:        Looper studio with instrument rooms, a virtual pedalboard and a vocal booth

License:        GPL-3.0-or-later
URL:            https://github.com/anotherwildo/ouroboros-studio
Source0:        %{name}-%{version}.tar.gz

ExclusiveArch:  x86_64
BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  git-core
BuildRequires:  pkgconfig(alsa)
BuildRequires:  pkgconfig(jack)
BuildRequires:  pkgconfig(opus)
BuildRequires:  pkgconfig(lilv-0)
BuildRequires:  pkgconfig(x11)
BuildRequires:  pkgconfig(x11-xcb)
BuildRequires:  pkgconfig(xcb)
BuildRequires:  pkgconfig(xcursor)
BuildRequires:  pkgconfig(gl)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(xkbcommon-x11)
BuildRequires:  desktop-file-utils
Requires:       pipewire-jack-audio-connection-kit
Requires:       xdg-utils

%description
Ouroboros Studio grows the Ouroboros looper into a studio. Each instrument has
a room with its own pedalboard, and you play it from a browser on any device.
The pedalboard has 65 pedal types: drives and fuzzes, modulation, wahs and
envelope filters, pitch shifters and harmonizers, rack delays, reverbs and
compressors, Neural Amp Modeler amps, cabinet IRs, LV2 plugins and hardware
inserts. Pedals can be reordered and saved as presets, and knobs can follow an
expression pedal.

The same board is also packaged as Ouroboros Pedalboard, a standalone app and
a CLAP and VST3 plugin that share presets with the studio. Ouroboros Vocal
Booth, a vocal chain in a room (strip, de-esser, pitch correction, compressor,
doubler and an acoustic space), is here too, as an app and a plugin.

%package -n ouroboros-suite
Summary:        The whole Ouroboros suite: looper, studio, pedalboard, vocal booth, drums, synth and MIDI tools
BuildArch:      noarch
Requires:       ouroboros-studio = %{version}-%{release}
Requires:       ouroboros
# The rest are installed with the suite too (dnf installs recommended
# packages by default); each can still be removed on its own.
Recommends:     ouroboros-synth
Recommends:     beatpad
Recommends:     beatpad-plugin
Recommends:     midi-bridge
Recommends:     tae-control
Recommends:     tae-control-plugin
Recommends:     akai-configurator

%description -n ouroboros-suite
Installs every member of the Ouroboros suite in one go: the Ouroboros looper,
Ouroboros Studio with the Pedalboard, Vocal Booth and Sampler apps and plugins, the
Ouroboros Synth, BeatPad and its plugin, MIDI Bridge, TAE Control and its
plugin, and the controller configurator. Each app keeps updating on its own.

%prep
%autosetup -n %{name}-%{version}

%build
export CARGO_HOME=$PWD/.cargo-home
cargo build --release --locked -p ouroboros-studio -p ouroboros-pedalboard -p ouroboros-vocal-booth -p ouroboros-sampler

%install
install -Dpm 0755 target/release/ouroboros-studio %{buildroot}%{_bindir}/ouroboros-studio
install -Dpm 0755 target/release/ouroboros_pedalboard %{buildroot}%{_bindir}/ouroboros-pedalboard
install -Dpm 0755 target/release/libouroboros_pedalboard.so "%{buildroot}%{_prefix}/lib/clap/Ouroboros Pedalboard.clap"
mkdir -p "%{buildroot}%{_prefix}/lib/vst3/Ouroboros Pedalboard.vst3/Contents/x86_64-linux"
ln -s "../../../../clap/Ouroboros Pedalboard.clap" \
    "%{buildroot}%{_prefix}/lib/vst3/Ouroboros Pedalboard.vst3/Contents/x86_64-linux/Ouroboros Pedalboard.so"
install -Dpm 0755 target/release/ouroboros_vocal_booth %{buildroot}%{_bindir}/ouroboros-vocal-booth
install -Dpm 0755 target/release/libouroboros_vocal_booth.so "%{buildroot}%{_prefix}/lib/clap/Ouroboros Vocal Booth.clap"
mkdir -p "%{buildroot}%{_prefix}/lib/vst3/Ouroboros Vocal Booth.vst3/Contents/x86_64-linux"
ln -s "../../../../clap/Ouroboros Vocal Booth.clap" \
    "%{buildroot}%{_prefix}/lib/vst3/Ouroboros Vocal Booth.vst3/Contents/x86_64-linux/Ouroboros Vocal Booth.so"
install -Dpm 0755 target/release/ouroboros_sampler %{buildroot}%{_bindir}/ouroboros-sampler
install -Dpm 0755 target/release/libouroboros_sampler.so "%{buildroot}%{_prefix}/lib/clap/Ouroboros Sampler.clap"
mkdir -p "%{buildroot}%{_prefix}/lib/vst3/Ouroboros Sampler.vst3/Contents/x86_64-linux"
ln -s "../../../../clap/Ouroboros Sampler.clap" \
    "%{buildroot}%{_prefix}/lib/vst3/Ouroboros Sampler.vst3/Contents/x86_64-linux/Ouroboros Sampler.so"
for app in ouroboros-studio ouroboros-pedalboard ouroboros-vocal-booth ouroboros-sampler; do
    install -Dpm 0644 data/$app.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/$app.svg
    desktop-file-install --dir=%{buildroot}%{_datadir}/applications data/$app.desktop
done

%check
export CARGO_HOME=$PWD/.cargo-home
cargo test --release --locked -p ouroboros-pedals -p ouroboros-studio -p ouroboros-pedalboard -p ouroboros-vocal-booth -p ouroboros-sampler -p ouroboros-sampler

%files
%license LICENSE
%doc README.md
%{_bindir}/ouroboros-studio
%{_bindir}/ouroboros-pedalboard
%{_bindir}/ouroboros-vocal-booth
%{_bindir}/ouroboros-sampler
%dir %{_prefix}/lib/clap
"%{_prefix}/lib/clap/Ouroboros Pedalboard.clap"
"%{_prefix}/lib/clap/Ouroboros Vocal Booth.clap"
"%{_prefix}/lib/clap/Ouroboros Sampler.clap"
%dir %{_prefix}/lib/vst3
"%{_prefix}/lib/vst3/Ouroboros Pedalboard.vst3"
"%{_prefix}/lib/vst3/Ouroboros Vocal Booth.vst3"
"%{_prefix}/lib/vst3/Ouroboros Sampler.vst3"
%{_datadir}/applications/ouroboros-studio.desktop
%{_datadir}/applications/ouroboros-pedalboard.desktop
%{_datadir}/applications/ouroboros-vocal-booth.desktop
%{_datadir}/applications/ouroboros-sampler.desktop
%{_datadir}/icons/hicolor/scalable/apps/ouroboros-studio.svg
%{_datadir}/icons/hicolor/scalable/apps/ouroboros-pedalboard.svg
%{_datadir}/icons/hicolor/scalable/apps/ouroboros-vocal-booth.svg
%{_datadir}/icons/hicolor/scalable/apps/ouroboros-sampler.svg

%files -n ouroboros-suite
%license LICENSE

%changelog
* Sun Dec 27 2026 anotherwildo - 0.10.0-1
- The studio runs as an app on Windows and macOS
- Pedalboard, Vocal Booth and Sampler for Windows, with ASIO
- Loop tracks, drums and MIDI: the looper 0.5, BeatPad 0.5 and MIDI Bridge 0.4

* Wed Dec 23 2026 anotherwildo - 0.9.0-1
- SoundFonts (.sf2) in the Sampler, with a preset chooser
- Ouroboros Sampler: the Sampler as an app and a CLAP/VST3 instrument plugin for any DAW

* Wed Dec 23 2026 anotherwildo - 0.8.0-1
- Compose: tracks, patterns and linked clips, a piano roll with velocity, loop, metronome, recording from MIDI, MIDI file import and export; the sequencer plays the Samplers on the sample and hardware synths through the MIDI outputs
- Sound library and Sampler: SFZ instruments, folders of WAV recordings named by note (with velocity layers), single WAVs; on-screen and computer-key playing; MIDI notes now reach instruments on the boards
- Big-box pedals: Chronos delay (10 machines), Aether reverb (10 machines) and Mercury modulation (12 machines), each with a display, two rows of knobs and three footswitches
- Hardware studio look: rack faceplates, pedals with screws and real knobs, a wooden pedalboard, LED meters, a looper rack
- Fix: empty loop tracks no longer squash their Rec buttons

* Tue Dec 22 2026 anotherwildo - 0.5.1-1
- Jam: partners no longer hear themselves back; the studio sends its mix minus their rooms
- Waveform editor for every loop: trim, cut, copy, paste, silence, fades, normalize, gain, reverse, half/double speed, WAV import and export, undo

* Mon Dec 21 2026 anotherwildo - 0.5.0-1
- Rooms by type, none or many of each; any interface channel in and out; jam partners as room inputs

* Sun Dec 20 2026 anotherwildo - 0.4.1-1
- Controller profiles on the MIDI page: program a Morningstar MC6 Pro or an Akai MIDImix in one click

* Sun Dec 20 2026 anotherwildo - 0.3.2-1
- Program a Morningstar MC6 Pro from the MIDI page; ROOM -/+ moves it between rooms

* Sun Dec 20 2026 anotherwildo - 0.4.0-1
- Tutor button in the web UI: learn the studio with a local AI tutor through
  Ollama, answering from its manual (optional: shown only while Ollama answers)

* Sun Dec 20 2026 anotherwildo - 0.3.1-1
- New ouroboros-suite package: installs every Ouroboros app and plugin at once

* Sat Dec 19 2026 anotherwildo - 0.3.0-1
- Ouroboros Vocal Booth: a vocal chain in a room, as an app and CLAP/VST3 plugin
- Loop tracks in every room, saved as you go
- An acoustic space for every room; vocal pedals; Room and Room IR pedals
- MIDI clock out and follow, footswitch tap tempo, up to four expression pedals

* Sat Dec 19 2026 anotherwildo - 0.2.0-1
- Ouroboros Pedalboard: the board as a standalone app and CLAP/VST3 plugin
- Runs on macOS (CoreAudio and CoreMIDI)
- Drums room on BeatPad's drum engine
- MIDI page: routes from controllers to the studio and MIDI outputs
- Menu entry that starts the studio and opens it in the browser

* Fri Dec 18 2026 anotherwildo - 0.1.0-1
- First release: the pedalboard, rooms and web UI

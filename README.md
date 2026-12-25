# Ouroboros Studio

The studio version of [Ouroboros](https://github.com/anotherwildo/ouroboros): a
looper-first studio with a room for each instrument and a pedalboard in every
room. The engine runs on Chunk (natively or in a container) and you play it
from a browser on any device, from your footswitches and from an expression
pedal.

This first release is the **pedalboard**. Looping in the rooms, scenes and the
song timeline come next (see the Ouroboros Studio plan).

![The Guitar room's pedalboard](docs/screenshot-board.png)

## The pedalboard

- **Drag pedals** into any order by their grip (⠿). Works with a mouse or a finger.
- **Stomp** the footswitch to bypass; switching crossfades, so it never clicks.
- **Knobs**: drag up and down (Shift for fine), scroll, double-click for the default.
  The ⋯ button opens every control, the pedal's presets and its footswitch.
- **Presets**: save the whole board, or one pedal's settings. Board presets load
  into any room, with the knobs on every expression pedal (a pedal the studio
  doesn't have yet is added; learn its CC).
- **Expression pedals**: up to four, each with its own MIDI CC and its own
  controls from any room, each control with its own heel and toe positions.
  Pick a pedal's tab in the dock to learn its CC, assign knobs or move it on
  screen (double-click a tab to rename it). Volume, wah and whammy pedals go on
  the first pedal automatically.
- **Footswitches**: any pedal can be learnt to a MIDI CC from any controller (64–127 on, 0–63 off).
  One switch can turn several pedals on and off together; otherwise each CC
  does one job across the studio (a pedal switch, a loop job, tap tempo or an
  expression pedal).
- **Rooms**: Guitar, Bass, Keys, Vocals and Drums to start, each with its own
  input (In 1–4 or a stereo pair), level, mute and board. Add more with +.
- **Drums room**: BeatPad's drum machine (`beatpad-core`, through Ouroboros's
  rhythm guide) at the front of the board, in time with the studio's tempo:
  patterns, BeatPad's kits (and kits you saved in BeatPad), level, and the room's
  pedals after it. The **Drums** pedal works in any room and in the plugin too.

## Rooms and routing

**+ Room** adds a room of any type: Guitar, Bass, Keys, Vocals, Drums, Acoustic,
Jam partner or an empty room, each with a starting board. Have as many of each
as you like ("Bass", "Bass 2"…), or none: **Remove room** takes any room away,
down to an empty studio.

Each room's **Input** can be any input on your interface (up to 16), any pair of
them in stereo, or a jam partner. **To** sends the room into the master mix, or
straight out to any output or pair of outputs (a headphone mix, an amp, a
recorder), up to 16. **Master** in the top bar picks the pair of outputs the
master mix goes to.

## Jam partners as inputs

**Jam** joins an [Ouroboros Jam](https://github.com/anotherwildo/ouroboros)
session (your own server, say, or a friend's). Each partner comes in on their own,
so a room can take one as its input, with its own pedals, loops and level, and
your master mix goes out to them. **Add a Jam partner room** gives each partner
a room. The session code stays on this computer: the page never shows it.

The jam needs the studio at 48 kHz, and a jam server from Ouroboros 0.4.1 or later
(older servers still work for the looper's jam, but send only the mix).

## Waveform editor

Every loop track has a **Waveform** button that opens the whole loop on its own
page. Drag across the waveform to select part of it, then:

| | |
|---|---|
| Edit | Trim (keep the selection), Cut, Copy, Paste, Silence, Undo (ten steps) |
| Level | Fade in, Fade out, Normalize, change the level by any number of dB |
| Time | Reverse; the whole loop at half speed (an octave down) or double speed (an octave up) |
| Files | Import a WAV into the loop (any rate, mono or stereo), export the loop or the selection as a WAV |

Level and reverse edits work on the whole loop when nothing is selected. What you
copy can be pasted into any loop in any room. The loop keeps playing while you
edit, and its length in beats follows its new length so it stays in time.
Keys: Ctrl+X / C / V / Z, Delete cuts, Esc goes back.

## Controller profiles

The **MIDI** page sets up a controller for the studio in one click: it writes
the layout into the controller over USB and maps it here. Both work on the room
chosen under *Controllers control*; ROOM −/+ on either moves them.

### Akai MIDImix

The Ouroboros looper's MIDImix layout, for the studio:

| Strip | Fader | Top knob | Mute | Rec Arm | Solo + Mute |
|---|---|---|---|---|---|
| 1–6 | loop level | loop pan | record/dub/play | stop (again: clear) | undo/redo |
| 7 | the room's level | | all start/stop | stop all | room − |
| 8 | | | undo last loop | tap tempo | room + |
| master | studio output | | | | |

The other knobs and fader 8 send CCs 1–18 and 116, free for Learn (an expression
pedal slot, say).

### Morningstar MC6 Pro

Plug the MC6 Pro in over USB, pick an empty bank on it, open the **MIDI** page
and press **Program MC6 Pro**. The studio writes a bank of four pages:

| Page | Switches | Press | Hold |
|---|---|---|---|
| 1 | TRK 1–6 | record / dub / play | undo / redo |
| 2 | STOP 1–6 | stop | clear |
| 3 | ALL, UNDO, TAP, ROOM −, ROOM +, CLR ALL | all start/stop, undo last, tap tempo, previous / next room | ALL: stop all; CLR ALL: clear every loop |
| 4 | PDL 1–6 | the room's first six pedals on/off | |

The MC6 controls one room at a time; ROOM −/+ (or the list on the MIDI page)
moves it. Double tap isn't used: the MC6 sends a switch's press on the first
tap anyway, so a double tap would also record or stop. Any other controller
works with the **Learn** buttons. The MC6 and the MIDImix send the same CCs for
the same jobs, so you can use both at once.

## Ouroboros Vocal Booth

![Ouroboros Vocal Booth](docs/screenshot-vocal-booth.png)

A vocal chain in a room, as its own app and CLAP/VST3 plugin, and as the
Vocals room's sound in the studio (the same engine, `pedals/src/booth.rs`):
strip → de-esser → Tune (pitch correction) → opto compressor → doubler →
acoustic space → output. Each stage switches on and off without clicks; every
control is a DAW parameter. Start from **Natural**, **Pop vocal**, **Hard
tune**, **Radio**, **Big ballad** or **Dry booth**. For **Your IR**, pick a room
IR from the library's `irs/` folder; it's saved with your project.

```sh
cargo xtask bundle ouroboros-vocal-booth --release   # target/bundled/: app, .clap, .vst3
```

The macOS build (Apple Silicon and Intel) and the Windows installer are on the
releases page with the Pedalboard's.

## Acoustic space

Every room has an acoustic space after its pedals and before its loop tracks:
where the instrument sounds like it's played. **Vocal booth**, **Studio**,
**Live room**, **Hall**, **Church** and **Plate** are modelled (early
reflections from the room's walls, then a tail whose length and darkness fit
the room), with mix, size, decay, tone, width and pre-delay. **Your IR** loads a
room IR you recorded or downloaded (upload a WAV right on the card); long IRs
are convolved in two stages, so even a few seconds of hall stays light on the
CPU with no added latency beyond 64 samples.

The space is switched on and off with its footswitch like a pedal, its knobs
can go on an expression pedal, and it's saved in board presets.

The **Vocals** room starts as a vocal booth: vocal strip, de-esser, Tune (off),
an opto rack compressor and the doubler (off), in the Vocal booth space.

## Loop tracks

Every room has six loop tracks after its pedalboard: Ouroboros's looper, with
record, dub, play, stop, clear and undo on each track. Every room follows the
studio's one clock, so loops in different rooms stay in time. Presses land on
the next bar, the next beat or right away (**When presses land**), and the dots
next to **Loop tracks** show the beat.

**Footswitches** gives any MIDI footswitch a loop job: rec/dub/play, stop/clear
or undo on a track, or all start/stop, undo last, stop all and clear all. The
switch is read on the audio thread, so a press lands where you played it.
**Monitor** turns off to hear only the loops.

Loops are saved as you go, in `loops/<room>/` in your library (a WAV per
track), and come back stopped, ready to play, when the studio starts again.
They're copied out of the audio thread a small piece at a time, so saving never
causes a dropout.

## The pedalboard as a plugin

**Ouroboros Pedalboard** is the same board as a CLAP/VST3 plugin and a
standalone app, for Linux, macOS (Apple Silicon and Intel) and Windows. It has every
pedal except the two that need the studio's interface and MIDI links (the
outboard insert and the TAE pedal), and LV2 plugins on Linux.

![Ouroboros Pedalboard](docs/screenshot-plugin.png)

- Board and pedal presets are the same files the studio uses
  (`~/Music/Ouroboros Studio/presets`), so a board moves between your DAW and the studio.
- **Expression** and **Macros 1–8** are plugin parameters: automate them in your
  DAW or map hardware to them. Pick one under **Assign** and click knobs to put
  them on it, each with its own range.
- MIDI CCs reach it too: learn the expression pedal's CC and footswitches per pedal.
- Delays and modulation follow the DAW's tempo. The board is saved in your project.

Build it with `cargo xtask bundle ouroboros-pedalboard --release` (Linux needs
the X11 and GL development packages, like Ouroboros). The **Plugins**
workflow builds the macOS and Windows versions and attaches them to each `v*` release.

## Pedals

| Group | Pedals |
|---|---|
| Instruments | **Sampler** (plays sounds from your library from MIDI), drums (BeatPad's engine) |
| Utility | Tuner (mutes while tuning), volume |
| Dynamics | Noise gate, compressor |
| Drive | Overdrive, fuzz, and ten circuits: Triangle Sustainer (Big Muff), Fuzz Station (BOSS FZ, with octave), Orange Box (DS-1), Rodent (RAT, with clipping-diode choice), Green Drive (Tube Screamer), Dawn Bloom (Morning Glory), Delta Drive (Riverside), MOSFET Distortion (Mostortion), Natural Drive (ODR-1), Gilded Drive (Klon) |
| Filter | Parametric EQ, wah (classic, British, wide, bass voicings), envelope filter |
| Pitch | Pitch shifter, pitch bend (whammy), harmonizer (two in-key voices), octaver, detune/doubler |
| Modulation | **Mercury** (big box, Mobius / MD-500 style: twelve machines, a second speed you ramp to from its Fast footswitch, tap), chorus, dimension chorus, flanger, through-zero flanger, phaser (4–12 stages), uni-vibe, vibrato, tremolo, harmonic tremolo, rotary speaker, auto-pan, ring modulator; all tempo-syncable with six wave shapes |
| Delay | **Chronos** (big box, TimeLine / DD-500 style: digital, dual, ping-pong, analog, tape, lo-fi, reverse, swell, pattern and filter machines; tap and hold footswitches), Rack 83 (SDE-3000 style), Bucket Brigade (Brigadier style) |
| Reverb | **Aether** (big box, BigSky / RV-500 style: room, hall, plate, spring, bloom, cloud, shimmer, swell, reverse and lo-fi machines; freeze footswitch), Starfield (NightSky style: shimmer, resonant filter, freeze), Event Horizon (Blackhole style: gravity, reverse swell, feedback, freeze), Room (vocal booth, studio, live room, hall, church, plate), Room IR (your own room impulse response) |
| Rack | Rack compressor (FET, opto, VCA bus, vari-mu, multiband), dimension rack (four buttons) |
| Amp & cab | NAM captures (.nam) and cabinet IRs (.wav); upload them from the browser |
| Real gear | The Tube Amp Expander (TAE Control's controls, via `tae-core`), and **outboard inserts** through your interface |
| Plugins | Any LV2 effect installed on Chunk (Guitarix, Dragonfly, x42, Calf …) |
| Ouroboros FX | The looper's 18 effects |
| Vocals | **Vocal Booth** (the whole chain in one: strip, de-esser, Tune, opto compressor, doubler and a space, with six starting points), vocal strip (low cut, mud, presence, air), de-esser, Tune (pitch correction to a key and scale, retune speed from natural to robotic), doubler |

Names are original; the circuit each one follows is in its description.

### Sound library and the Sampler

The **Sounds** button opens your sound library (the `sounds` folder in the studio's library). A sound can be:

- **your own recordings**: one WAV per note, named by the note (`C3.wav`, `F#3.wav`, `Bb3.wav`, or `Tele C4.wav`). The Sampler fills in the notes between, and several takes of one note become velocity layers, softest to loudest. Make one from the Sounds page: name the instrument, choose the WAVs.
- **an SFZ instrument**: the open format most free sample libraries use. Unzip a library (its `.sfz` and samples folder) into `sounds`. The Sampler reads regions, key and velocity ranges, root keys and tuning, loops, envelopes, release samples, round robins and choke groups.
- **a SoundFont** (.sf2): pick its preset on the Sampler.
- **a single WAV**, played across the keyboard from its root note (from the file's sampler chunk, its name, or middle C).

Put a **Sampler** pedal on any room's board (a Keys room with no input is the usual place) and play it from your MIDI keyboard (through the MIDI page's routes to the studio), the keys on the pedal, or your computer keys (A W S E D F T G … ; Z and X change octave). It has volume, tone, its own envelope or the sound's, velocity, transpose and fine tune, pan and width, glide, bend range, poly/mono/legato, polyphony up to 64 voices, the sustain pedal, and a MIDI channel. The effects after it on the board process it like any instrument.

### Ouroboros Sampler (app and plugin)

The Sampler is also its own app and a CLAP/VST3 **instrument plugin** for any DAW. On macOS and Windows the app plays from any MIDI keyboard you plug in, before or after opening it; on Linux, connect one in qpwgraph. It plays the same sound library (`sounds` in `~/Music/Ouroboros Studio`): pick a sound, and a SoundFont's preset, at the top of its window; every control is a DAW parameter, and the sound is saved with the project.

### Compose

The **Compose** page writes music with MIDI: tracks, patterns and a piano roll, played in time with the studio's tempo.

- **Tracks** play instruments in the studio (Samplers on that MIDI channel, or set to Omni) or go out of MIDI output 1 or 2 to hardware synths, each on its own channel. Mute, solo, and ● to choose the track recording goes to.
- **Clips and patterns**: double-click a track's timeline to make a clip. A clip plays a pattern and repeats it if you stretch it. *Linked copy* shares the pattern (edit one, they all change); *Copy* gets its own. Drag clips to move them (Shift: by the beat), drag the end to stretch, Ctrl-drag to copy, Alt-drag for a linked copy.
- **Piano roll**: click to add a note (drag right to make it longer), drag to move or stretch, right-click to delete, Ctrl-drag to select, arrows to move and transpose (Shift: octave), Ctrl+C/V/D to copy, paste and duplicate, Q to quantize. The velocity lane sets how hard each note plays.
- **Transport**: Space plays and stops, Home goes to the start, the ruler sets where play starts, and dragging on the ruler marks the loop. Metronome, and Rec: play your MIDI keyboard (or the page's keys) and the notes go into the armed track, snapped if you set Rec snap.
- **Songs**: Save, Open and New; Import .mid and Export .mid for other DAWs and notation programs. The song is also saved with the session.

### Big-box pedals

Chronos, Aether and Mercury are big pedals like the multi-machine boxes: a display where you pick the machine (◀ ▶ or tap the name), a top row of main knobs, a second row of fine-tuning knobs, and three footswitches (on, tap tempo, and hold, freeze or fast). Each machine has two or three knobs of its own (Tweak and Tweez); their names change with the machine. Every machine is ready in memory, so switching machines is instant.

### MIDI routes

The **MIDI** button opens the studio's MIDI page: routes from your controllers
to the studio itself (the expression pedal, footswitches and MIDI learn) or to
MIDI out 1 and 2 (synths and hardware), each with MIDI Bridge's processing:
channel filter and remap, transpose, velocity scale or fixed velocity, and which
kinds of message pass. On JACK the outputs are the ports `midi_out_1` and
`midi_out_2`; on the native backend (Windows and macOS) you pick the device for each.

### MIDI clock and tap tempo

Also on the MIDI page:

- **Send clock** on MIDI out 1 and/or 2: 24 ticks a beat at the studio's tempo.
  Start goes out on the next bar, so drum machines and sequencers begin in time;
  turning it off sends Stop. On JACK each tick lands on its exact sample.
  **Restart on the next bar** lines drifted gear up again.
- **Follow incoming MIDI clock**: the studio takes its tempo from a drum machine
  or DAW, and the sender's Start lines up the bar. Delays, modulation and loop
  tracks all follow.
- **Tap tempo footswitch**: learn a footswitch to tap the tempo. It's timed on
  the audio thread. The **Tap** button in the header does the same on screen.

### Outboard inserts

Four stereo inserts: `insertN_send_L/R` go to interface outputs, and
`insertN_return_L/R` come back from inputs. Put an **Outboard insert** pedal on
the board, wire the ports in qpwgraph, then press **Measure round trip** and
**Use it**: the dry signal is delayed by the measured time so blends stay in phase.

## Install

One package has both the studio and the pedalboard (its standalone app and the
CLAP and VST3 plugins):

- **Fedora:** `sudo dnf copr enable anotherwildo/apps && sudo dnf install ouroboros-studio`
- **Debian 13 and Ubuntu 26.04:** add [Wildo's apt repository](https://github.com/anotherwildo/Packages#install), then `sudo apt install ouroboros-studio`
- **Arch:** the AUR package is on the way; until then, build it from source (below)
- **macOS:** the pedalboard (app, CLAP and VST3, for Apple Silicon and Intel)
  is on the [releases page](https://github.com/anotherwildo/ouroboros-studio/releases),
  and the studio itself will be, from the next release ([more](#on-windows-and-macos)).
- **Windows 10 or 11:** the Pedalboard, Vocal Booth and Sampler each have a setup
  program on the same page, with the app and the CLAP and VST3 plugins. Until they're
  signed, Windows warns you: click **More info**, then **Run anyway**. The studio itself
  gets one with the next release ([more](#on-windows-and-macos)).

**The whole suite in one go** (the Studio, Ouroboros, Synth, BeatPad, Pedalboard, Vocal Booth, Sampler,
MIDI Bridge, TAE Control and Controllers, with their plugins): for Windows and macOS there's an
**Ouroboros suite** installer, which will be on the [releases page](https://github.com/anotherwildo/ouroboros-studio/releases)
once every app has a release for them.
Leave out any you don't want; each app is updated and uninstalled on its own. On Linux,
install the `ouroboros-suite` package.

The Pedalboard and Vocal Booth apps play your default audio input through your default
output as soon as they open, so use headphones with a microphone. On Windows, sound that
goes through the app has some extra delay; for the least, use the plugin in a DAW with
your interface's ASIO driver. If an app hears nothing, `log.txt` in
`%APPDATA%\ouroboros-pedalboard` (or `-vocal-booth`, `-sampler`) says which devices it opened.

**Ouroboros Studio** in the app menu starts the studio and opens it in your
browser. Choosing it again while the studio runs just opens the browser.

## Run it

```sh
cargo build --release
./target/release/ouroboros-studio            # PipeWire/JACK, UI on http://localhost:7878
./target/release/ouroboros-studio --demo     # no audio device: a built-in player strums into the rooms
./target/release/ouroboros-studio render "My board" in.wav out.wav   # run a board preset over a file
```

Options: `--open` (also open the browser), `--port 7878`, `--bind 0.0.0.0`, `--home DIR`, `--no-autoconnect`,
`--backend native` (WASAPI, CoreAudio or ALSA; the default when built without JACK),
`--no-tray` (no icon; Windows and macOS).
Build needs `jack-audio-connection-kit-devel lilv-devel alsa-lib-devel` on Fedora
(`libjack-jackd2-dev liblilv-dev libasound2-dev` on Debian).

### On Windows and macOS

The studio is an app there: open **Ouroboros Studio** and it opens in your browser, with an
icon by the clock (Windows) or in the menu bar (macOS) to open it again or quit it. The app
is made by the *Studio app* workflow, as a Windows installer and a Mac app for Apple Silicon
and Intel, and comes with the releases from the next one on.

- **Audio** in the top bar picks the input and the output. They can be two devices, even at
  two sample rates; one interface for both has the least delay. If the one you chose isn't
  connected the usual one is used, and it changes over when you plug yours in.
- **ASIO** (Windows): most audio interfaces come with an ASIO driver, which has the least
  delay for playing live. Pick it as the **Driver** in **Audio**, then the smallest block size
  that doesn't crackle. Its own settings open from there too. Other programs may not be able
  to use the interface meanwhile. If it isn't connected, Windows' own audio takes over.
  The Pedalboard, Vocal Booth and Sampler apps have the same choice in their **Audio** menu,
  which shows once an ASIO driver is installed. There you also pick which of the interface's
  inputs (two, or one heard on both sides) and outputs the app uses; in the studio each room
  has its own.
- **MIDI controllers** are found by themselves, plugged in before or after you open the
  studio. Windows lets one program at a time use a controller, so close the looper (or
  whatever else has it) first.
- Only that computer can open the studio, until you tick **Use it from my phone or tablet**
  in the icon's menu, which then shows the address. Windows asks once whether to allow it;
  anybody on the same network can open it, so leave it off on networks you don't trust.
- Without ASIO it uses the system's own audio (WASAPI and CoreAudio). JACK and LV2 plugins are
  Linux-only, and so are the outboard inserts: there the outboard pedal passes the sound
  straight through. The TAE pedal reaches the unit over USB MIDI.

To build it yourself (CMake is needed, for Opus):

```sh
cargo build --release --no-default-features --features tae,jam
./target/release/ouroboros-studio
```

ASIO is a trademark and software of Steinberg Media Technologies GmbH; `asio/` follows the
ASIO SDK, used under the GPLv3.

On Linux, `--backend native` uses the same code through ALSA instead of JACK.

### In a container

```sh
export UID GID=$(id -g)
docker compose up -d
```

`compose.yml` runs as your user, shares your PipeWire socket, `/dev/snd` (MIDI
and the TAE), your LV2 folder and `~/Music/Ouroboros Studio`, with real-time
priority. The same file works on Fedora and Arch (on Arch, change the LV2 path
to `/usr/lib/lv2`).

**Updates:** GitHub publishes a new image with every change and release. The
`updater` service in `compose.yml` checks at 4:00 each morning and, if there's
a new one, downloads it and restarts the studio on it (your library folder
carries over). To update right away instead: `docker compose pull && docker
compose up -d`. Change the time with `WATCHTOWER_SCHEDULE` (seconds, minutes,
hours, ...), or leave the `updater` service out to update only by hand.

## Your library

`~/Music/Ouroboros Studio/`: `nam/` captures, `irs/` cabinet IRs,
`presets/boards/`, `presets/pedals/`, and `session.json` (saved as you go).

## Inside, and how it stays in step with the other apps

- **`pedals/`** is the `ouroboros-pedals` crate: the real-time board engine
  (rooms, slots, expression, footswitches, changed only through a lock-free
  command queue) and every pedal. It's pure Rust with no audio-device, web or
  OS-specific code, so the studio, the pedalboard plugin and Mac or iOS
  versions all run it. LV2 hosting and the TAE pedal's controls are optional
  features.
- **`plugin/`** is the pedalboard plugin and standalone app (nih-plug, egui).
- **`src/`** is the studio: `studio.rs` (rooms, presets, expression, MIDI learn),
  `backend.rs` (PipeWire/JACK and the demo player), `web.rs` and `web/index.html`.

The studio uses each app's own engine instead of copies:

| Crate | From | Used for |
|---|---|---|
| `ouroboros-engine` | [ouroboros](https://github.com/anotherwildo/ouroboros) | Ouroboros's effects (the looper rooms next) |
| `beatpad-core` | [beatpad](https://github.com/anotherwildo/beatpad) | the Drums room and Drums pedal (through ouroboros-engine) |
| `tae-core` | [tae-control](https://github.com/anotherwildo/tae-control) | the TAE pedal |
| `midi-bridge-core` | [midi-bridge](https://github.com/anotherwildo/midi-bridge) | the MIDI page's routes |

Each app keeps releasing on its own. The **Update shared crates** workflow
checks those repos every day (or when you run it from the Actions tab) and
opens a pull request here when one has changed, so improvements reach the
studio without copying code.

`cargo test --release` covers the DSP (tuner pitch, EQ, convolution against
direct convolution, NAM, reverb decay and freeze, delay timing and tempo sync,
compressor styles, drives, pitch shifting and diatonic harmony, modulation),
LV2 hosting, outboard latency measurement, and the engine (reorder, bypass,
expression and footswitches).

GPL-3.0-or-later, like Ouroboros.

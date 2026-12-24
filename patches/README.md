# Patched crates

`nih-plug-standalone-audio.patch` changes how nih-plug's standalone apps use sound and
MIDI on macOS and Windows: `--input-device default` opens the default audio input,
`--midi-input all` listens to every keyboard and controller (also those plugged in
later), and any sample rate, number of channels and block size works. It's only used
for those apps; `packaging/native-audio.sh` applies it. Ouroboros has the same patch
without the MIDI part, since it has MIDI code of its own.

`nih_plug_egui/` is nih-plug's egui adapter (ISC license, (c) Robbert van der
Helm), copied from nih-plug commit de42101. The only change is `srgb: false` in
`src/editor.rs`. baseview's X11 code panics if the GLX driver has no
sRGB-capable framebuffer config, and in a plugin that panic takes the DAW down
with it. egui looks the same without one.

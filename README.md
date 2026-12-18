# Vela Player (Rust)

A fan rewrite of the Vela Player media player in Rust. Playback uses libVLC, the
interface uses Slint, and the target is Windows 64-bit.

**Design credit:** the user interface design is by **Juxtopposed**, from the
Figma community file "VLC Redesign". The goal here is a close replica of that design.

This is a **fan implementation**. It is not affiliated with VideoLAN, the original
Vela Player author (Stan Otermans) or Juxtopposed. "VLC" is a trademark of VideoLAN.

## Run it (Windows)

- Needs a 64-bit Windows 10 or 11 PC.
- No installation is needed: download `Vela-Player-win64.zip` from the Releases page,
  extract it to a folder, and run `vela-player.exe`. The Visual C++ runtime is built in,
  and the libVLC files are in the same folder.

## Status (v0.2.1, early)

First playable build. Built and self-tested only on a GitHub Actions Windows runner,
not on a real Windows PC.

v0.1.1 fixes the start-up error "VCRUNTIME140.dll was not found" on clean PCs: the exe
now links the C runtime statically, and CI checks that the package imports only Windows
system DLLs and files that are inside the zip.

Working on the CI runner:

- The app builds, packages with libVLC, and starts libVLC.
- A self-test plays a generated clip through libVLC into the video frame.
- The replica screens render at 1440x900 and are compared with the original screenshots
  (see the comparison images in the CI artifacts).
- Basic layout: title bar, icon rail, side panel, library grid, player stage,
  bottom controls, settings, onboarding, equalizer and about screens.

Measured against the original screenshots (lower difference is better, higher SSIM is better).
v0.2.1 numbers from the CI run: library SSIM 0.897, player 0.544 (0.864 outside the video area),
settings 0.690 (mean difference 12.0 to 8.1), light theme 0.773. v0.2.0 is superseded by v0.2.1.
Previous text:
library, player, onboarding, settings, equalizer and light theme are all rendered at the same
size; the player and light theme differ most. Full numbers are in the CI artifact `fidelity.json`.

Not done yet or partial:

- Pixel-faithful match: text, spacing and some panels still differ from the original.
- Library folder scanning is partial (demo items are shown; real folder scanning is not finished).
- Opening files by drag and drop is not finished.
- Player quick settings panel (video, audio, subtitles) is not built.
- Settings persistence is partial.
- Fullscreen behaviour and the custom title-bar drag are not verified.
- Arabic interface (TODO; the interface is English only for now).
- Everything in the original feature list that is not listed here (DVD, MIDI,
  online sources, extensions, TV channels, and so on) is out of scope.

## Build (Windows)

Build on Windows with stable Rust and the official VLC 3.x win64 files (libvlc.dll,
libvlccore.dll, plugins/). The CI workflow in `.github/workflows/ci.yml` shows the
exact steps and packages `Vela-Player-win64.zip`.

```
cargo build --release
target\release\vela-player.exe --selftest
target\release\vela-player.exe --selftest clip.mp4
```

## Licence

Code: MIT, copyright (c) 2026 Stan Otermans. See `LICENSE`.
Third-party notices, including libVLC (LGPL 2.1 or later): see `NOTICE`.

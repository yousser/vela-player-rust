# Vela Player (Rust)

A fan rewrite of the Vela Player media player in Rust. Playback uses libVLC, the
interface uses Slint, and the target is Windows 64-bit.

**Design credit:** the user interface design is by **Juxtopposed**, from the
Figma community file "VLC Redesign". The goal here is a close replica of that design.

This is a **fan implementation**. It is not affiliated with VideoLAN, the original
Vela Player author (Stan Otermans) or Juxtopposed. "VLC" is a trademark of VideoLAN.

## Status (v0.1.0, early)

Work in progress. The first release is a skeleton: the window opens, libVLC starts,
and the CI builds and packages the app. The features below are not done yet.

Unimplemented or in progress:

- Pixel-faithful replica of the original screens (library, player, onboarding,
  settings, menus, audio and video panels)
- Library folder scanning and grid of items
- Opening files and drag and drop
- Video and audio playback controls, seek bar, volume, mute, speed, track menus, queue
- Settings persistence
- Arabic interface (TODO; the interface is English only for now)
- Screenshot comparison against the original design
- Everything in the original feature list that is not listed here (DVD, MIDI,
  online sources, extensions, TV channels, and so on) is out of scope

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

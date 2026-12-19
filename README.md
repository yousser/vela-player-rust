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
- Open a video or audio file by dragging it onto the window, with the Open button,
  by clicking a file in the library, or with "Open with" / a command line argument.
- If something goes wrong, the program writes `vela-player.log` next to `vela-player.exe`
  (or in `%LOCALAPPDATA%\VelaPlayer` when that folder is read-only) and shows a message box.

## Status (v0.4.4, early)

Built and self-tested only on a GitHub Actions Windows runner, not on a real Windows PC.
v0.2.0 and v0.2.1 are superseded by v0.4.4. v0.3.2 never shipped.

New in v0.4.4:

- The settings audio page scrolls in a window shorter than its content (720 px high), so its last rows
  (Compressor, Spatial sound, Stereo widening) can be reached and are not cut off.
- A library card that would be cut by the right edge of the window is hidden instead of shown half
  clipped.

Also in v0.4.3:

- The start page is the empty Videos page, as in the member's real Windows 11 screenshot of the
  original: "No media yet" with Open files, Add media folder and Network stream... buttons.
  The library has no demo items any more. Items appear only from the folders that were scanned.
- Open files opens the file picker and plays the chosen file.
- Add media folder opens a folder picker and scans the folder in the background.
- Network stream... opens a dialog. The address (http, https, rtsp, rtmp or mms) plays through libVLC.
- The bottom bar, the toolbar and the grid are placed as in the original. The grid has five columns
  that fit the window, so the last column is no longer cut off.
- Fidelity against the member's real screenshot: mean difference 1.45 (was 11.88 in v0.4.2).
  This is a pixel comparison of one screen, not proof that every pixel matches.

Known issues in v0.4.3:

- Rounded corners and the border need Windows 11. Not checked on a real PC; CI only checks that the
  calls return and the window runs.
- Drag and drop: the empty state says "drag files here", but dropping files is not wired yet.
- The welcome and theme screen still shows once on the first start.
- - Network streams are checked in CI only with an address that does not answer. Real streams
  are not tested.

## Status (v0.4.1, early)

Built and self-tested only on a GitHub Actions Windows runner, not on a real Windows PC.
v0.2.0 and v0.2.1 are superseded by v0.4.1. v0.3.2 never shipped.

New in v0.4.1:

- Lengths for every format are asked from libVLC in the background, with a 5-second limit per
  file, and cached in settings. MP4 and MOV files still use the fast header read first.
- Start-up resumes the last file at the saved position, paused (not playing). The library stays
  on screen. A file that is no longer there is skipped without a message, and a position near the
  start or the end starts from the top.
- The settings and icon rail match the original's icons, widths and corner radius more closely.

Known issues in v0.4.1:

- Lengths for big libraries arrive a few files at a time, so the list can show `--:--` for a
  while after the scan. At most 500 files are asked per scan.
- A file that libVLC cannot read in 5 seconds shows no length, and that one probe is left running
  in the background until it returns.
- The resume jump is checked on the CI runner only, with a 4-second test clip. Long films and
  files without a usable seek point may land a little away from the saved place.
- The Arabic interface (right-to-left) is not in this release. The interface is English.
- Pixel fidelity is still not exact: the video behind the settings panel and some text differ.

New in v0.4.0:

- Add folder opens a folder picker. The folder is scanned on a background thread (sub-folders
  included, hidden files and links skipped). The screen stays responsive during the scan.
- MP4 and MOV lengths are read from the file header in the background and cached.
  Other formats show no length yet.
- Settings are saved as JSON in `%LOCALAPPDATA%\VelaPlayer\config.json`: library folders,
  theme, volume, playback speed, equalizer, and the last file and position. A file that cannot
  be read is kept as `config.json.broken` and the defaults are used.
- The equalizer sliders change the sound through libVLC and are saved.

What works on the CI runner:

- The app builds, packages with libVLC, and starts libVLC.
- The exe is a Windows GUI program (no console window), and it imports only Windows
  system DLLs and files that are inside the zip (checked in CI).
- The real window opens a test clip through the same path as the Open button and
  double-click, and video frames reach the window (CI runs this for about two seconds,
  both from the build folder and from the unpacked zip).
- The self-test plays a generated clip through libVLC into a video frame.
- The replica screens render at 1440x900 and are compared with the original screenshots
  (comparison images are attached to the Release).
- Icons are drawn from the original app's icon set (generated from its `Icons.js`),
  and the program icon is embedded in the exe.
- Basic layout: title bar, icon rail, side panel, library grid, player stage,
  bottom controls, settings, onboarding, equalizer and about screens.

Not verified:

- Drag and drop onto the window, and "Open with", are coded but CI cannot drop a file
  on the window, so they are untested on a real PC.
- Pixel fidelity: text, spacing and some panels still differ from the original.
  The numbers from the CI run are in the artifact `fidelity.json`.

Not done yet or partial:

- Lengths are read only for MP4 and MOV files. Other formats show no length.
- Playback does not resume the last file at startup yet. The last file and position are saved
  but not used.
- The equalizer is tested only for the saved values and the sliders. Its sound has not been
  listened to on a real PC.
- Player quick settings panel (video, audio, subtitles) is not built.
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
target\release\vela-player.exe --selftest-window clip.mp4
```

The icon set is generated from the original app's `qt/qml/Icons.js` by
`tools/gen_icons.py` into `ui/icons.slint`.

## Licence

Code: MIT, copyright (c) 2026 Stan Otermans. See `LICENSE`.
Third-party notices, including libVLC (LGPL 2.1 or later): see `NOTICE`.

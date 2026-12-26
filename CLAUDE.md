# Totems

Instant search and preview for every audio file on the machine (Rust, egui, symphonia, cpal).
Two features only: **search** and **playback**. Both must be as fast as possible. Windows is
the shipping target.

Two packages: `core/` (`totems-core`: index, search, decoding, playback engine, playlists; no
UI dependency, so a phone can build it) and the desktop app at the root (`src/`). The commands
below, run at the root, cover both.

Read `docs/ARCHITECTURE.md` before changing anything. It has the module map, the thread model,
the invariants that must never break (bit-exact playback at 0 dB, the click-free no-handshake
switch, nothing in the audio callback that can cause a dropout, the cache format magic) and the
measured performance budgets.

For any UI change, read `docs/STYLE_GUIDE.md` (colours, type, layout, egui traps, Liam's
UI decisions). It's also the brief for styling another app like Totems.

## Commands

```sh
cargo build --release              # target/release/totems(.exe)
cargo test --release               # unit + engine tests (no sound card needed)
cargo clippy --release             # lints
```

Benchmarks are `#[ignore]` tests; see the budgets table in `docs/ARCHITECTURE.md`, for example
`cargo test --release bench_1m -- --ignored --nocapture`.

Always build and measure with `--release`. Dependencies are optimised even in debug, but the
app's own code isn't.

## Environment notes

- **On Windows (the normal case):** verify UI changes in the real app through the preview driver
  below: drag-out, audio device and file dialogs are only fully testable here. Optional tools for
  stress testing: `ffmpeg` and Python with numpy, to generate test audio.
- **See every UI change yourself before reporting it.** Liam's running `totems.exe` locks
  `target/release`, so build a second copy and drive that:
  `CARGO_TARGET_DIR=target/preview cargo build --release`, then
  `pwsh -STA -NoProfile -File .claude/tools/drive-preview.ps1 -Dir <folder for shots> -Steps '<steps>'`
  (steps: `click:x,y`, `rclick:x,y`, `wheel:x,y,notches` (`cwheel` with Ctrl, `swheel` with Shift), `keys:^v`, `clip:text`, `getclip`, `wait:ms`, `shot:name`;
  x,y in physical pixels of the client area). The preview is born and shown only on
  Liam's second screen (`-Screen`, default `DISPLAY2`, client 2160x3734), never the main one. It puts the preview on top, clicks with the real
  mouse, sends keys only while the preview is the foreground window, captures with
  `PrintWindow`, restores the clipboard and stops the preview. The preview runs on its own copy of
  Liam's settings (`target\preview\data`, made new each run; `-KeepData` keeps the last run's), so
  settings may be changed in it, and Phone Sync in it listens to this PC only. It has a small library,
  index and playlists of its own (`target\preview\data`), so playlists may be edited in it; only the
  sound card is shared. **[Liam] Never open his backup drive (I:), and never start a copy of Totems on
  his real folders for a test** (`cargo run`, `target\release`): each start reads all his drives.
- **Liam's desktop shortcut opens `target/latest/totems.exe`.** It must always be the newest build that
  passed its tests: after every such build run `pwsh -NoProfile -File .claude/tools/update-latest.ps1`
  (copies the preview build there; works while he has it open). He starts a new copy to see the change.
- **On Linux:** needs `libasound2-dev` to build. Check the Windows build with
  `cargo build --release --target x86_64-pc-windows-gnu` (mingw-w64), and run the GUI under
  Xvfb + openbox with a PulseAudio null sink.

## Project skills (`.claude/skills/`)

- `audio-bug-hunter`: stress-tests and reports verified bugs; fixes only trivial ones.
- `audio-engine-builder`: implements features and fixes, with a definition of done.
- `audio-perf-reviewer`: measured performance review, plus correctness and style notes.

The usual flow is hunter → builder → reviewer: every bug gets a regression test, every change
gets numbers.

## Conventions

- Keep `docs/ARCHITECTURE.md` and `README.md` current in the same commit when invariants,
  budgets or user-visible behaviour change.
- Commit messages say what changed and include measured numbers where relevant.

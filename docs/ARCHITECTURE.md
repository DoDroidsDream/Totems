# Totems architecture

Shared reference for anyone (human or agent) changing, reviewing or testing Totems.
Keep this file current: when an invariant or a performance budget changes, update it in the
same commit.

Totems does two things: **search** every audio file on the machine, and **play** the selected
one, both as fast as possible. Windows is the shipping target. Linux builds exist for
development and CI. Drag-out is Windows-only.

## Modules

Two packages in one workspace. **`core/` (`totems-core`) is Totems without a window**: the index,
search, decoding, the playback engine, playlists. It has no UI code and no UI dependency, so it
can be built for a phone. The package at the root (`totems`, `src/`) is the desktop app on top of
it. `src/main.rs` imports the core's modules, so the app's code says `crate::player`,
`crate::index`… as before the split. Build, test and clippy at the root cover both.

**Never add egui, eframe or anything else for a window to `core/Cargo.toml`.**

**Test helpers the app's tests share** (`cache_path` and `regions_dir` in the temp folder,
`Player::new`, `query::search`…) are behind the core's `test-support` feature, not `cfg(test)`
alone: a dependency's `cfg(test)` is off while another package's tests run. The root package
switches the feature on as a dev-dependency only, so the shipped build never has it;
`these_tests_never_touch_the_users_files` fails if that link is lost.

| File | Role |
|---|---|
| `core/src/index.rs` | In-memory database: columnar, name-sorted entries; rank tables; cache file (`TOTEMIX7`); filesystem scan (parallel `std::fs::read_dir` walk on rayon; each folder listed once, size/mtime taken from the listing, free on Windows, never a per-file stat) |
| `core/src/indexer.rs` | Index lifecycle: cache load → background rescan → live updates via `notify`, batched and debounced |
| `core/src/query.rs` | Query language (lexer, parser, AST) and the parallel search engine |
| `core/src/decode.rs` | `Source`: symphonia wrapper: open, decode to interleaved f32, sample-accurate seek (each buffer starts at `pts + trim_start`; audio is dropped up to the target across packets; see "Seeking" below). Files symphonia refuses or opens with no length get a second try: MP3 inside WAV (tag 0x55/0x50) through a window on the data chunk, and RF64/BW64, sizes of 0 / 0xFFFFFFFF or more than the file holds through a patched header (`wav_repair`). A header claiming over 256 channels or 2^20 frames a packet is refused before there's a decoder to make room for it. A cover in the file is kept out of the open (`artwork.rs`) |
| `core/src/artwork.rs` | The cover inside an audio file: where it is (`walk`: ID3v2 tags, FLAC picture blocks, an MP4's `covr`), so that `decode` opens the file without symphonia reading it, and `artwork(path)`, the picture itself for whoever shows it. See "Covers in files" |
| `core/src/dsp.rs` | Channel mapping/downmix and the streaming Kaiser-windowed sinc resampler |
| `core/src/player.rs` | Preview engine: decoder thread, lock-free ring buffer, markers, audio callback, volume/clip |
| `core/src/workers.rs` | Background header probes (Length column) and waveform peak computation |
| `core/src/region.rs` | Export a waveform selection to WAV; cleanup of exported files |
| `core/src/export.rs` | File › Export for Phone: where each file goes in the export folder (`mirror`), counting (`plan`), copying and writing the playlists (`run`), each on an `export` thread. See "Export for Phone" |
| `core/src/sync/` | Phone Sync, both ends but the phone's transport: `manifest.rs` (what is on offer, as JSON), `server.rs` (the PC's read-only server, pairing, tokens), `http.rs` (as much HTTP/1.1 as that needs), `key.rs` (how the two prove to each other that they are paired), `phone.rs` (what a phone removes, fetches and writes; the list of what sync wrote), `round_trip_tests.rs`. See "Phone Sync" |
| `core/src/playlist.rs` | Playlists: `.m3u8` files in one folder, parsed and written; the `playlists` I/O thread. Also which row plays when a file ends (`next_row`, `shuffled_row`) and a playlist's search (`playlist_query`): the desktop and the phone share them |
| `core/src/selection.rs` | Several selected rows as sorted ranges (`Multi`), kept across new results; the text Ctrl+C copies |
| `core/src/tap.rs` | The spectrum analyser's tap: the ring the audio callback copies its output into while the analyser is on |
| `core/src/spectrum.rs` | Spectrum analyser without its drawing: the FFT, the curve's motion, the callouts, when it listens. The desktop and the phone draw from it |
| `src/spectrum.rs` | Spectrum analyser (View › Spectrum, off by default): the drawing |
| `src/config_backup.rs` | The safety copy of the settings: written at every save that changed something, read at start-up when eframe's own file can't be |
| `src/fonts.rs` | Which face draws what, and what stands in for a character it lacks: sized and moved to stand on the same line; the three CJK fonts are read only when a character needs one |
| `src/faces.rs` | The two faces that are built in (Grenze Gotisch, Jacquard 12), from `ios/TotemsProof/Fonts`: one copy for both apps, one place for the path. Their licence texts are in `licenses/` and go with every copy that is handed on |
| `src/app.rs` | egui UI: search box, table, waveform, status bar, keyboard, drag-out |

### Where things live in `src/app.rs`

`app.rs` is about a quarter of the code and holds every UI job. Search for the name below and
read that part, plus `struct App` (its state) and `App::ui` (the frame: what is drawn in what
order). Read in full whatever you change and whatever calls it. Names, not line numbers: line
numbers go stale.

| Job | Search for |
|---|---|
| Saved settings, bookmarks | `struct Config`, `struct Bookmark`, `fn load_config`, `fn readable_config`; the safety copy is `src/config_backup.rs` |
| Colours, sizes, spacing | `struct Palette`, `fn apply_style`, `fn menu_style`, the `_FONT` constants; the faces are `src/fonts.rs` |
| Search: send a query, take in results, keep the selection | `struct SearchReq`, `fn spawn_searcher`, `fn pump_search`, `fn reselect` |
| Row selection and copying paths | `fn select`, `fn set_current`, `fn toggle_row`, `fn extend_to`, `fn copy_selection`, `fn select_all` |
| What plays, and when | `fn play_selected`, `fn play_selected_or_range`, `fn autoplay_next`, `struct ClickPlay` |
| The playback keys (previous, play / pause, stop, next) | not in `app.rs`: `src/app/keys_ui.rs` (`fn playback_keys`, `fn step`, `fn shuffled`); their icons are `fn transport_shapes` |
| Playlists | `fn pump_playlists`, `fn edit_playlist`, `fn playlist_menu`, `fn playlist_keys`, `fn playlists_window`, `fn complete_playlists` |
| Keyboard shortcuts | `fn handle_keys`, `fn raw_input_hook`, `fn keyboard_is_ours` |
| Menu bar, output device menu | `fn menu`, `fn output_menu` |
| File › Phone Sync…, and the server's life in the app | not in `app.rs`: `src/app/sync_ui.rs` (`fn sync_window`, `fn pump_sync`; the playlist tick rows and the wording of counts are `export_ui.rs`'s); announcing the PC on the network is `src/advert.rs` |
| File › Export for Phone… | not in `app.rs`: `src/app/export_ui.rs` (a child module, so it uses `folder_entry_row`, `tick_square`, `Notice`) |
| Results list: headings, rows, clicks, scrolling | `fn header_cell`, `fn table`, `fn name_job`, `struct NameFonts`, `fn on_line` (a row's text on one baseline), `fn list_top_row`, `fn bar_handle`, `struct ScrollIntent` |
| Waveform strip, time selection, scrub, wheel zoom | `fn waveform`, `fn wave_frame`, `fn selection_for`, `fn consume_seek`, `struct WaveView` (wheel events are taken in `raw_input_hook`, as the list's are); the drawing (peaks, the loudness in them, the play mark) is `src/app/wave_ui.rs`, the scrub's seeks and level `src/app/scrub.rs`, applied in `fn level` (as on the phone: the press seeks at once at full level, then one seek per 120 ms, 12 dB down, and the level comes back over 0.25 s) |
| Rows dragged into another order or out of the window, the places in the gutter | `src/app/reorder.rs` (`fn carry_rows`, `fn put_down`, `fn places`) |
| Album artwork above the waveform | `src/app/art_ui.rs` |
| Spectrum analyser: its place, on and off | `fn section_ui` (the artwork's place too), `above` in `fn table`, `cfg.spectrum` in `App::ui`; the drawing is `src/spectrum.rs`; the analysis and the motion are `core/src/spectrum.rs`, the tap `core/src/tap.rs` |
| Status bar, transport icon, messages | `fn status`, `fn player_status`, `fn paint_transport`, `struct Times`, `struct Notice`, `fn go_to_playing` |
| Volume fader | `fn volume_ui`, `fn fader_db`, `fn fader_pos` |
| Search box caret, bars between pasted paths | `fn paint_caret`, `fn search_job` |
| Dialogs and Help | `fn folders_window`, `fn bookmarks_window`, `fn help_window`, `fn folder_entry_row`, `fn tick_square` |
| Drag a file out, show in Explorer | `enum DragOut`, `fn start_os_drag`, `fn reveal_in_explorer` |
| Number, size, date, time text | `fn fmt_size`, `fn fmt_date`, `fn fmt_len`, `fn fmt_time` |
| Playback going on with no frame drawn (minimised) | `fn logic`, `fn next_look` |
| Tests | `mod tests`; `mod app_tests`, at the end of the file, runs the whole app without a window; what it looks like (baselines, sizes, colours, edges) is `src/app/look_tests.rs` |

## iPhone proof (`ios/`)

`ios/ffi` (`totems-ffi`, a workspace member that the root's build, test and clippy leave out) is a
C interface to the core (`ios/ffi/include/totems.h`): index one folder, search, play, pause, seek,
the waveform's peaks (`workers::Waves`, folded to one (min, max) a column as the desktop draws it
unzoomed), what plays when a file ends, playlists, and finding what is copied in later. `ios/TotemsProof` is a one-screen SwiftUI
app on it, in the dark theme's colours (`Style.swift`). `ios/build.sh` builds both static
libraries and the Xcode project (full Xcode and XcodeGen needed). Test the interface on a Mac with
`cargo test --release -p totems-ffi`. One file a job in `ios/ffi/src/`: `lib.rs` (the state, starting
and stopping, what the app asks), `c.rs` (the C functions), `lookout.rs` (finding what was copied
in), `playback.rs` (results, ticks, what plays next), `playlists.rs`, `sync.rs` (Phone Sync),
`panel.rs` (the section above the waveform: the analyser's frames, the file's picture),
`waves.rs` (the waveforms kept on the disk, and files read ahead), `watch.rs` (naming a stall), `demo.rs` (the four test sounds), `tests.rs`. The formats are the core's, all of symphonia's:
`a_flac_plays` has macOS's encoder write a FLAC from a demo sound and finds the WAV's length and
peaks in it.

- **The rules are the desktop's, kept in `ios/ffi/src/` (`playback.rs`, `playlists.rs`), not in Swift:** `autoplay_next`,
  `add_to_playlist`, `remove_from_playlist`, `undo_remove`, `move_in_playlist` and
  `pump_playlists` follow `App`'s of the same names. `totems_poll` (30 times a second, also while
  the list is scrolled and while the app is in the background) is what `App::logic` is there: it
  starts the next file. The search's rows stay in Rust (`totems_rows` hands them out 500 at a
  time), so the next file is found in all of them.
- **One file is selected: the one last played.** The playlist commands act on it, as the
  desktop's keys act on the selection. There is no selecting without playing (no Autoplay on
  Select tick). **While + is open for it the next file waits** (`waitForAdd`, the same
  `totems_hold` as a finger on the waveform; two flags in `Engine`, as a finger lifted must not
  end the menu's): a short sound ended while a name was typed, and the one after it was added,
  taken out or moved, with nothing on the screen saying so. Unlike a finger it does not keep the
  audio from being let go. Behind, music goes on to the next file, and + is gone on return if
  it did; not with a name half typed (a dictation keyboard changes apps to listen), nor for a
  sound that had ended. For ticked files or all the results nothing waits.
- **Next and Previous go on from a file that was taken out** of the playlist shown, playing,
  stopped or ended: beside the place it would have if it were put back (`after_removed` searches
  such a copy of the playlists when a key asks). Before, only Next while it still played did;
  the others started again from the first row.
- **Several files are ticked** (`Inner::multi`, the desktop's `Multi`): a long press (0.4 s,
  `Reorder.tickHold`) ticks a row
  and plays it (Ctrl+click), and while any is ticked a touch ticks or unticks. (For a day it was
  0.15 s, the time after which a row in a playlist is lifted: a slow touch ticked the row it
  meant to play, in every list, and with a row ticked nothing plays on.) Add then adds them
  all and unticks them; in a playlist view Remove takes them all out, one Undo putting them back.
  Unlike the desktop's, the ticks are kept by path through other searches, so files of several
  searches go in together, in the order ticked (the desktop: list order). While any is ticked
  nothing moves on when a file ends, as on the desktop with several rows selected.
- **The screen:** [Liam, 2026-12-26: "I want the Jacquard only for the Totems heading and then
  Grenze Gotisch for the file names", the two faces of his notes; on his phone: "this is all so
  dope"] a heading, "Totems" in Jacquard 12 at 36 points (a multiple of its grid of 12, so its
  squares stay whole), 40 points high, on the search box's left side; the
  search box with a `pl:` button (File › Playlists as a pop-out: a touch searches
  one); the list, its names in Grenze Gotisch ExtraLight (weight 200 of the one variable file)
  at 18 points, where the system's face stood at 16: its letters are lower. Folders and all
  else stay in the system's face. Both are Google Fonts under the Open Font Licence, in
  `ios/TotemsProof/Fonts` with their licences beside them (`Faces.swift`, `UIAppFonts` in
  `project.yml`). [Liam, 2026-12-26, approved on his phone] As on the desktop, the list stands
  between the search box's left and right sides (the style guide's columns L and A, 12 points
  in), from under the gap below the box to the waveform's top line; names and folders stay
  between them, 6 points in, and a selected row is lit between them ("always keep this
  positioning the same"). The two sides were first drawn down as black lines one pixel wide; he
  had the lines taken out and the positions kept, so the edge is only the list's grey against
  the frame's. Outside is the frame's grey with no line across it: the gutter on the left holds the playing marker, the tick
  boxes (10 points there) and a playlist's numbers. The section above the waveform and the
  waveform itself still run from screen edge to screen edge. A name too long for its row has no
  three dots: it is drawn whole as far as 6 points before the list's right side and fades out over its
  last 24 points; the folder under it fades at the right too, never at the left. **The fade is
  the row's own colour laid over the text's end, clear to solid, and not a mask**
  (`fading(_:font:color:over:)`): [Liam, 2026-12-26, of entering and leaving the app: "a bit
  jagged or sticky, kind of stuttery"] a mask is composited off screen in every frame in which
  the system moves or scales the whole app, and there were two a row: a count of the layers
  on a screen of 13 rows with folders gave 217 layers with 26 masks, and gives 139 with none
  now; the list is the same picture to within 3 of 255 in one value. So no `.mask`, `.blur`
  or `.shadow` on anything there is one of per row. A lifted row is see-through as one group
  (`compositingGroup`), or the fade would show on it as a patch. `≡` › File
  Path, ticked at first and kept between runs: unticked, a row is its name alone, in line with
  its number, and 36 points high instead of 44 (his figure, after 28 and 32);
  the waveform strip (from screen edge to screen edge [Liam, 2026-12-26]; the playhead's crown is
  a small play mark, 5.4 points, white like the line with a thin black outline [Liam,
  2026-12-26, in three steps: the desktop's 6-point orange square, kept whole inside the strip,
  stood beside the line at a file's start and end, "gets pushed", so a play mark a tenth
  smaller with its back on the line, which never leaves it and runs out over the right edge in
  the last 5 points; then "white with a very thin black outline like it has now"]; [Liam,
  2026-12-26: a loud file was "a block of bright blue", every peak being near the top] it is
  drawn in purple, grey once played: the peaks dark (`#5A3FB0`) with the loudness of each
  column light (`#B497FF`) inside them, a column a pixel (1,170 on his phone; the RMS at 1.4
  times its height, never out of the peaks). The loudness comes from the core's
  `Waves::wanting` with `Want::power` (the mean square of each block, read under the peaks' guard) and
  `totems_wave` gives it beside the (min, max) pairs; a touch seeks at once, at full level. A
  drag scrubs [Liam, 2026-12-26: it "sounds like a garbled mess ... It should fade much more
  smoothly or we should dim the volume or something"; a seek for every point crossed had cut
  the sound into pieces a few milliseconds long]: it seeks at most once in 0.12 s
  (`Engine.scrubEvery`), 12 dB quieter (`Engine.scrubDim`, through the core's own volume glide)
  until the finger lifts, the playhead standing under the finger meanwhile; the lift seeks to
  where the finger was and brings the level back over 0.25 s, evenly in dB (`scrubBack`; left
  to the core's 30 ms glide it was back in under 0.1 s). [Liam, on his phone: "I like this
  scrub now", then "Fade the track back in ... slightly slower ... Not much more but just a
  little bit more".] The columns are two pictures, made when the file's columns change
  (`WaveColumns`: what is to come, and over it what has played, uncovered as far as the
  playhead; `WavePicture` fills them pixel by pixel), so nothing is drawn as it plays. A file that ends under the finger waits for it to lift; [Liam, 2026-12-26] its top edge is dragged to make it taller or
  shorter, as on the desktop: 32 to 400 points, never so tall that the list has fewer than
  three rows, kept between runs; the edge takes a finger 24 points high and draws nothing); previous / play or pause / stop / next, and right of Next [Liam, 2026-12-26] a key for Loop
  Playlist (the same setting as the menu's tick; Totems' blue while it's on, white while it's off); `+` (Ctrl+P's menu: "Add
  to" or "Add 3 to", the playlists, "New…", "All N Results…", and in a playlist view Remove, Move
  Up, Move Down, Undo Remove); `≡` (the Playback menu's ticks, kept between runs). The five
  playback keys light up as they are pressed [Liam, 2026-12-27: "the subtle, very subtle blue
  flash" of a row that was moved, "when the user presses any one of the playback keys"]: the
  same faint blue (`Landed`: 16 % of the accent) over the key from the touch on, gone 0.2 s
  after the finger (`KeyFlash`; the row's 0.8 s at first, and then [Liam, the same day] "the
  fade-out needs to be a lot quicker here"). Not `+` and `≡`, which open a menu.
- **The keys are the last row** [Liam, 2026-12-27: "I don't think we need the file count or the
  search time at the bottom ... we remove that completely. When the keyboard's up, the playback
  keys will sit nicely in line with the top of the iOS keyboard"]. The status line under them is
  gone, with the counts, the search time and the ticks that count for this list (those are in
  `≡`, and Loop Playlist has its key). 52 points high (his, 2026-12-26; they were 44), they end
  where the safe area does: at the home bar's room, or on the keyboard's top edge (seen in the
  simulator with its keyboard up). What has to be said at times is said at the right end of the
  name's line, over nothing and moving nothing (`said` in `ContentView`): what the last
  command did, with its Undo (first, being gone in seconds), why a file won't play, "3 selected" with Clear, a sync's progress
  with Stop (deaf for a second where Undo or Clear stood before it) and how it ended, "2 missing" in a playlist view, and "indexing…" only while there
  is no file at all. Two lines at most, then cut
  in the middle. The counts are the name's accessibility value: heard, and read by the UI tests.
- **Upright only** [Liam, 2026-12-27: "Lock totems to portrait"]:
  `UISupportedInterfaceOrientations` in `ios/project.yml`. On its side the phone had room for
  four rows, and for none with the keyboard up.
- **What is worked out again as a file plays** [Liam, 2026-12-26, with a recording: the app
  "when entering and exiting, is also pretty laggy"; in the recording the screen stood still for
  100, 133 and 83 ms each time Totems came on]. `Engine` is the one object the whole screen
  watches, and its `status` held the playhead: 30 times a second, while a file played, the
  whole of `ContentView` was worked out again, list and all, and the strip's full-size Canvas
  drawn again for the playhead. Now the playhead is an object of its own (`Playhead`, watched
  by `TimeLabel` and by `Played` in `WaveStrip.swift` and by nothing else), and so are the
  waveform's columns (`WaveFeed`, for the strip alone: they come 30 times a second while a
  file is read). `status` is published when anything but the position changes, so
  **`status.position` is stale: read `playhead.position`.** In the strip nothing is drawn again
  as the playhead moves: the played tones are cut off at it by a frame (it was a mask) and the
  mark is a picture that is moved (`PlayMark`). In the background the playhead is
  not sent to the views at all, and the columns once, when all are read (asking
  `totems_wave` goes on there: it is also what has the file read and its true length told
  to the player). Measured in the simulator with `sample`, a long MP3 playing while the app
  is left and come back to seven times (`testInAndOut`), 20 s: the main thread was busy 31 %
  of the time before and 14 % after; of that the system's own wait for its picture of the app
  on leaving is 6 points both times and the test's questions 1, so the app's own share went
  from about 24 % to about 6 %; `ContentView.body` from 231 samples to 6, RenderBox's drawing
  from 695 to 164. The phone build is now made with `-configuration Release` (it was Debug).
  `LateFrames` writes a line in the audio log (`late: the screen waited N ms`) whenever the
  main thread keeps the screen waiting more than 50 ms in the first 4 s after the app came on,
  the wait for the first frame included, and
  `wave: N s of sound read in M ms` says how long a file's waveform took: both are there to
  be read off his phone. A second model read the change before it went on his phone and found
  that skipping `totems_wave` in the background (the first version) left a file started
  there without waveform or true length; that is mended above.
- **What was drawn as the app came and went** [Liam, 2026-12-27, of the build with all that:
  "There is still an awkward lag when entering or exiting the app ... I feel like it hasn't
  improved at all"]. It hadn't: the simulator had been asked about the main thread, and the time
  went on the graphics chip. A trace of his phone (Animation Hitches, 45 s, 11 times in and out,
  with his yes) had 50 hitches, 2.9 s of standing still, the same ones at every visit: some 65
  to 100 ms as Totems came on, 100 ms as it became active, up to 100 ms as a swipe away began.
  SwiftUI draws a `Canvas` again whenever anything in its environment changes, and whether the
  app is active is in it: the waveform's two, 2,340 bars each, took the chip 68 ms a time
  (62 draws, 3.8 s in all), and the compositor waited for them to show the app at all. So the
  strip is a picture now, made by the processor (`WavePicture`): moving it costs nothing, and
  a file being read, which had the bars drawn anew up to 30 times a second at that price, only
  fills pixels. Against the old drawing it differs in 51 of 262,908 pixels, at the ends of
  bars. **What reads `scenePhase` is worked out again at each change of it**, so only a
  modifier does (`Phases`); it had been the whole screen. And whether the folders are being
  looked through is published only while there is no file. A second trace of
  his phone (45 s, 5 times in and out): **no draw of Totems' own on the graphics chip** and 8
  hitches, 3 of them on coming on (83, 17 and 17 ms, the 83 a frame of iOS's own that took the
  chip 39 ms) and none on leaving: from some 265 ms of standing still a visit to 23. The
  others: 100 ms as `≡` was opened for the first time, 33 ms after a stop of 505 ms as
  Spectrum was (the analyser was a `Canvas` too, and the first of a run now that the
  waveform is none; it no longer is, see there), and three of one or two frames.
- **The list stays where it is when it is only read again.** While files come in (a sync, a
  cable copy) or a playlist changes, the same search is asked again, several times a second.
  It is then asked for as many rows as the list has (`search(_:again:)`; it was 500, and a
  list scrolled past them was cut back under the finger), and the list goes to the selected
  file only when another file is selected or another search is shown, or the selected file was just moved (Move Up,
  Move Down, Undo) (`Engine.sameList`,
  `followed` in `ContentView`; it went back to it at every reading, as the row is unknown for
  a moment each time). The desktop's rule is `ScrollIntent`. With a search typed that the
  engine refused ("size:>"), it is the last good one that is read again, as the engine's rows
  are that one's: the list showed the old rows and no touch on them did anything. Not checked
  by a test: none scrolls 500 rows or copies files in under a finger.
  **Nor does it go anywhere while a row is lifted**: a file that ended during a drag took the
  list to the next one, and the row was put where that had left the finger (place 27 instead of
  9 in `testALongPlaylistIsCrossedInOneDrag`), with no Undo.
- **Rows are split by bytes** (`Hit.init`, `search`, `loadMore`). By `Character` that was 18 of
  the 20 ms the search queue worked in `testABigLibrary`, and 12 ms on the main thread when the
  selected file is at row 1,372 (every row down to it is read); that jump is 5 ms now, Debug, in
  the simulator.
- **One length, also the second time.** A file played again is loaded again and the player
  says its header's length, for an MP3 without a table a guess; the waveform had been read
  once and was not asked again, which is what puts the length right ("One length for a file").
  Now a length from the player that is not the one read has the waveform asked for once more.
  "No preview" is asked again once a second (the core tries a file again when its time has
  come). What the engine says is wrong (`totems_error`) goes when it is no longer so; it stayed
  until another row was touched, over a sync's Stop.
- **The phone keeps no finer peaks** (`Waves::wanting(_, Want { fine: false, power: true })`
  in `ios/ffi`): its strip never zooms, and the 64 waves kept held 34 MB of them (67 at
  most; the core's figures, e405375).
- **A pop-out is never wider than the screen** (`PopOut`, `ViewThatFits`): one with a very long
  row ("Remove from" and every playlist's name) ran off both sides, 94 points of every row gone
  at the left in `testAPopOutStaysOnTheScreen` before; now that row is cut short. One that fits
  is drawn as it was, to the pixel.
- **The bars, put by.** [Liam, 2026-12-26: "save the design somewhere but remove waveform bars as
  an option. I like the other version more"] A second drawing of the waveform that was on his
  phone beside the one above, under `≡` › Waveform Bars (commits `c34524c` to `46643ef` hold
  the code; `docs/phone-waveform-bars.png` is the app drawing it). Bars 2 points wide, one
  every 3 points, `#9A6BFF`, grey `#55606C` once played, on the strip's middle line: each as
  tall, up and down, as the mean of the RMS of the columns it covers (9 pixel columns on his
  phone) times 1.9, at most the strip's height less 4 points at each edge, and never under one
  pixel. No peaks are drawn. It needs only `totems_wave`'s loudness, which the drawing in use
  needs too.
- **The waveform at once** (`ios/ffi/src/waves.rs`). [Liam, 2026-12-26 and 27: "slowness with
  the waveform drawing on longer files", "no progress on the waveform drawing speed"] Each wave
  that has been read is kept in `Library/Caches`, in a folder `waves` beside the index: 32 bits
  a block (lowest and highest in 724 steps each, the RMS in 13 bits), 16 KB a file, no column
  off by half a pixel on a strip of 1,200. It is asked for as the file is selected, so the
  first `totems_wave` after a touch has the whole of it. That call waits for the disk 5 ms at
  most, once, with the engine's lock let go; after 250 ms the file is read as if none was kept.
  A kept wave counts only if format, size, date, path and checksum are right. The path is the
  one inside the app's folder, since that folder's own changes with every update of the app.
  **Files without one are read ahead** while the app is in front: the rows after the selected
  one, those before it, then the whole index; one at a time, on a thread of the class that the
  system runs last, and put back as soon as a file the user has touched is being read. A file's
  place (`.new`) is taken before it is read, so one that the decoder can't survive ends the app
  once and is left alone for 30 days. A disk that is full stops it until the app is in front
  again. A wave of no file in the index goes when it is 30 days old; iOS may empty the folder
  at any time. Measured on an M1 Max (`bench_waves`, 2026-12-27): 857 s of MP3 is whole after 672 ms
  with nothing kept, and in the first call with it kept (median of 1,000 calls 37 µs, at most
  108 µs asked for with the touch, 2.5 ms asked for 5 ms after it); reading ahead takes 121 ms of
  processor time a minute of sound, 1 % of it on the performance cores, and nothing once every
  file has been read. Not measured on a phone.
- **The section above the waveform** (`Panel.swift`, `ios/ffi/src/panel.rs`). [Liam, 2026-12-26,
  from mock-ups; on his phone the same day: "I really like the spectrum analyzer and the album
  artwork looks good as well"] Two ticks at the foot of `≡`, Spectrum and Album Artwork: one or the other, never
  both, kept between runs. The ticked one is a section over the bottom of the list
  (`safeAreaInset`: the list scrolls clear of it and neither the list nor the waveform moves),
  from screen edge to screen edge, with the waveform's own line under it. Album Artwork has a
  black line along its top; Spectrum has none ([Liam, 2026-12-26] nothing there "distinct from
  the rest of the analyzer": it begins where the list's grey ends). Its top edge is dragged like the waveform's: 200 points to start with, 90 at least,
  never so tall that the list has fewer than three rows.
  - **Spectrum is the desktop's analyser, drawn again and worked out once.** `totems_spectrum`
    is `spectrum::Spectrum::step` and what it holds (the curve, the peak line, the two traces, up
    to three callouts with their notes); `SpectrumPlot` is the desktop's `paint` with the same
    sizes, scaled by the same rule from the section's height, in shape layers: a frame is five
    paths handed over, and a word is set again only when it changes. (It was a `Canvas` until
    the trace of his phone on 2026-12-27: its first drawing in a run stopped the screen for
    505 ms, as iOS readied the graphics chip for it, and while it ran the main thread was busy
    35 % of the time, half of that setting the eight numbers along the foot in type for every
    frame. Now, in the simulator over a long file, 13.5 % where the `Canvas` took 32.8; the
    same picture, but that a box stands on whole pixels. **Not measured on a phone**: what the
    layers cost the compositor.) `apart` is
    worked out from the section's width as on the desktop (30 bands at 390 points wide and 200
    high, where the desktop's least is 20). The tick is `Tap::set_on`: unticked, the audio
    callback pays nothing. A `CADisplayLink` asks for frames only while `step` says the next one
    differs, so an idle analyser draws nothing; a change of state or file (`tick`) starts it
    again, and the app in the background stops it (not one on its way in or out: it froze
    there). The frames go straight to the plot (`SpectrumFeed`), past SwiftUI. The tick itself
    is off the main thread (`analyse`): the first one works out its tables, 30 ms on his phone. Idle is the
    line along the foot; the desktop's hint "Runs while a sound plays" is left out (Liam's rule
    against explaining text; open to him).
  - **Album Artwork is the selected file's picture** (`totems_artwork`: the core's
    `decode::artwork`, the front cover else the first picture, as stored), whole and never
    cropped or stretched, in the section's middle and as high as it (as wide, once the section
    is too tall for that), on the list's background. A file without one leaves the section
    there, empty (mine in the approved mock-ups; open to Liam). The picture goes the moment the
    selection changes, and the next one is read and made small off the main thread
    (`CGImageSourceCreateThumbnailAtIndex`, 1,320 pixels at most on its longer side: a 3,512
    pixel cover is never 49 MB of bitmap); an answer for a selection that has moved on is
    dropped by `TotemsStatus.shown`. Nothing is read while the tick is off.
    `the_selected_files_picture` (ffi) puts a picture block into a FLAC from macOS's encoder:
    the bytes come back as they went in, and the file plays at its length.
  - Measured on a Mac (M-series), `bench_spectrum_frame`: one frame through the C interface
    while a sound plays, called 60 times a second, median 96 µs, p99 1.2 ms (the PC's figure for
    `step` alone in a tight loop: 21 µs). Not measured: on a phone, and the drawing.
- **A playlist in the order the user gives it** (`Reorder.swift`; `places` and `order_by_name` in
  `playback.rs`, `move_row` in `playlists.rs`). [Liam, 2026-12-26] A playlist view has a header
  between the search box and the list, `#` and `Name`, the lit one in Totems' blue, kept between
  runs. `#` is the playlist's own order (`SortKey::Playlist`, the start); `Name` sorts by name
  (`totems_playlist_order`). Under `#` every row says its place in its playlist, from 1 and in hexadecimal
  (`hex`: 9, A to F, 10 [Liam, 2026-12-27: "I want hexadecimal"], as on the PC; how many files
  there are stays decimal), in
  either order (the third field of a row's line; with several playlists in view, its place in the
  first that holds it; the desktop has no such column). The number stands in the grey gutter
  left of the list's left side, where the playing marker and the tick boxes are, in 9-point
  digits (made smaller still for a playlist of a hundred or more: the gutter is 12 points and
  no wider), and the file that plays shows the marker in its place. [Liam, 2026-12-26, on his
  phone] It was a column of its own three times, each "too wide" (26 points, 28, then 20 with a
  line); what he approved is the desktop's gutter. With so small a `#` in the header, `Name` is
  touched again to go back to it. In the playlist's own order, with nothing
  ticked, a row that is pressed (0.15 s; 0.4 s was "very slightly too long", then 0.3 and 0.25 s) is lifted and follows the finger: the rows between its
  place and the finger stand aside by one (in 0.1 s) [Liam, 2026-12-26: moving it "feels too laggy and not
  responsive ... quite sluggish": the finger's height is now an object of its own
  (`Reorder.Finger`) that only the lifted row reads, where each of its moves had the whole
  screen worked out again; the row to go to is told only when it changes; not measured, and
  not yet felt by him], and it goes where it is let go
  (`totems_playlist_move_to`: taken out and put in where that row is, saved as every playlist
  edit is; refused across two playlists, as Move Up is). Let go where it was (within 8 points) it
  is ticked, as a long press does everywhere else, if the finger was down 0.4 s in all; sooner
  than that it was a slow touch, and the row is played. A drop moves nothing if the row no
  longer holds the file that was lifted (files came in under the finger: the row's number was
  all that was kept, and the file now standing there was moved and saved). By name nothing
  moves, by Move Up and Move Down neither (they swapped the file with its neighbour by name,
  somewhere else in the playlist, with nothing seen to move: `move_in_playlist` now refuses
  as `move_row` does, and the two rows are faint). Held within a row of the list's top or bottom,
  the list moves a row every 0.12 s, so a playlist is crossed in one drag. The lifted row is
  drawn over the list, not in it, so it stays when its place scrolls out of sight; after a drop
  the list does not go to the selected file.
  - **A drop shows at once.** The search that follows a move is answered some frames later, and
    until then the rows stood in the old order again ([Liam, 2026-12-26, on his phone] "other
    files will flicker when I place it"). `totems_playlist_move_to` now says whether it moved,
    and `Engine.move` puts its own rows in the new order in the same turn. Measured in a
    recording of the simulator's screen (`testPlaylistOrder`, each frame's four rows read back):
    before, one frame of the old order at a drop; after, none at any of three drops.
  - **A drop shows where.** [Liam, 2026-12-26] The row put down "should very, very, very subtly
    flash blue": Totems' blue at 16 % over it, between the list's two sides, fading evenly to nothing
    in 0.8 s (`Landed`). Measured the same way: the row is 45,61,73 in the first frame after a
    drop and the list's 43,43,43 again about 0.75 s later, at each of three drops.
  - The press is UIKit's `UILongPressGestureRecognizer` on the rows as a whole
    (`UIGestureRecognizerRepresentable`, so the app needs iOS 18, was 17): a SwiftUI
    `DragGesture` on the rows, in a sequence after the long press or beside the other gestures
    (`simultaneousGesture`), took the list's scrolling in the iOS 26.5 simulator (a swipe over
    the rows did nothing; `testTheListScrolls` failed with either).
  - Phone Sync keeps such an order (the core's rule, "a playlist's order is the phone's to
    change"): `a_sync_through_the_c_interface` drags a row and plans (nothing to do, nothing to
    put back), then has the PC swap one file for another (the one goes, the other comes at the
    end, the order stays).
  - Checked in the simulator: `testPlaylistOrder` (the numbers, a drag up and one down, a press
    alone ticks, by name, both kept over a restart), `testALongPlaylistIsCrossedInOneDrag` (30
    rows: a swipe still scrolls; a row held at the bottom edge for 4 s goes from 1 to beyond 20),
    and `a_playlist_in_the_order_given` (ffi). Not checked: on a phone, under a real finger.
- **The lock screen's keys** (`Remote.swift`). [Liam, 2026-12-26] `MPRemoteCommandCenter`'s play,
  pause, play/pause, next, previous, stop and position bar are the transport's (`Engine.press`,
  `seek(seconds:)`); `MPNowPlayingInfoCenter` is told the file's name, its folder, the length,
  the position and the rate, and only when one of them changes or the position jumps (the system
  moves the bar on by the clock). iOS draws the keys and has no Stop among them (a headset or a
  car may send one). The simulator shows no player on its lock screen or in Control Centre, so
  this is checked on a phone only: **on Liam's iPhone 12 Pro (iOS 27.3.1, `7ea3763`,
  2026-12-26) the keys are there, Pause turns to Play when it pauses and back when it plays, and
  Next and Previous work.** That settled a doubt of the time, when the core's output stream ran on at rest
  (since `5543926` it is stopped while nothing plays, and the keys have not been looked at
  again since): iOS was reported to take "playing" from the audio running,
  not from the rate it is told (Apple's developer forums, for apps on `AVAudioEngine`). It goes
  by the rate here, so the core needs nothing for it, and each key does nothing where it has
  nothing to do (a pause while paused stays paused). Not checked: the position bar, a headset's
  keys, a car.
- **Another app takes the audio** (`Engine.audioTaken`, `wake`; the core's side is under "Device
  loss"). [Liam, 2026-12-26: "If I have Totems open, I'm not able to use voice dictation"] A
  dictation keyboard's microphone arrives here as an interruption, playing or paused, never as a
  turning down. The phone's log showed it: 1.3 s after each one the core had opened its output
  again (cpal reports the route change that follows as a dead stream), which took the session
  back and ended the dictation, time after time. Now the core leaves the output alone
  (`56e3e3c`), and the app does what any player does: when an interruption begins a file that
  plays is paused where it is; when it ends with the system's word to resume, the session is
  made active, the output started (`totems_output_wake`, the core's `Player::wake_output`,
  `aedd25d`) and the file goes on; after one that was not given back, the same is done before
  anything the user starts. **Seen on Liam's iPhone 12 Pro (2026-12-26, his words: "It
  works"): three dictations over a playing track, each paused within 5 ms of the interruption
  and going on 0.07 to 0.11 s after it ended, at the same position.** The fade before the
  interruption and the 0.4 to 0.5 s until the other app's microphone is in the route are the
  system's: nothing tells the app before its audio is stopped. Not checked: a call, Siri.
  **The system's word does not always come** [Liam, 2026-12-26, a recording and his phone's
  log: playback "will completely stop if I'm turning dictation on and off ... When I click on
  the waveform ... it'll play a tiny click and then still won't restart"]: after 4 of 9
  dictations in that log the microphone left the route and no "interruption ended" followed
  (after the other 5 it came 0.41 to 0.67 s later), so the file stayed paused, and a touch on
  the waveform only moved it. A held file now also goes on (`goOn`) 1 s (`heldWait`) after the
  other app's microphone has been in the route and left it, with no other app's audio
  playing, if the word has not come by then (a route without a microphone before one was
  seen does not count: the log has one 0.14 s before the microphone came); when the app comes
  to the front with nothing else playing; and at a touch on the waveform or a seek from the
  lock screen. A background task is held from the pause until then, so that the phone lets
  the app see the route change. If the output will not start (`wake: output NOT started` in
  the log), the file stays held for the next of these. An interruption that is the output
  going away (headphones, a car: reason `routeDisconnected`, from iOS 17) pauses the file
  and does not hold it: it is not to go on from the loudspeaker. Nor is a held file whose
  headphones went away while it was held (`heldAway`): looked at again 1 s later, as a headset
  may be off the route for a moment after a call, it then stays paused. (Not seen: his log has
  no output but the loudspeaker.) Pause from a headset and
  Stop end a hold. **Not seen on a phone yet**: the simulator has no other app to take the
  audio.
  **The audio is let go while nothing plays** [Liam, 2026-12-26: "It should let go of audio
  when it isn't playing anything"; the figures that led to it are below]. **From the start,
  too:** the app opens with its output at rest (`totems_start_resting`, the core's
  `Player::start_resting`, `a08530e`) and its session not active, and takes the audio at the
  first thing played; it used to take it on opening, from whatever was playing, for the 5 s
  until the rest. In the simulator the UI suite plays from that rest in every test. **Not
  heard on a phone: whether another app's music now plays on when Totems is opened** (nothing
  of the output is made before the first wake, `5720a0a`, so nothing of ours is left that
  could stop it but the category). `Engine.rest`: once
  nothing has played for 5 s in front (`restAfter`) or 0.5 s in the background, not under a
  finger on the waveform and not while a file is held, the core's output is stopped
  (`totems_output_rest`, `Player::rest_output`, `5543926`) and the session made inactive,
  telling the others. `taken` then says the audio is not ours, as after an interruption.
  Whatever the user does goes to the engine first; if the engine then says it plays, the
  session is made active and the output started (`sounding`, `startOutput`), so a row
  unticked, Next on the last row or a touch on a paused file takes the audio from no one.
  **Both, and the letting go, are on a thread of their own** (`audioQueue`, one change after
  the other): on the main thread the screen stood still meanwhile. The log of his phone has 27
  starts: 18 from rest in 55 to 108 ms, 3 with another app's audio to end first (a dictation
  still recording in 923 and 936, other audio as Totems was opened in 871), the others in 12 to 26; and letting go took 6 to 33, twice just as the app was come
  back to. With the thread, the same phone, the same day: 6 starts from rest in 52 to 86 ms (the
  session 5 to 22, the output 46 to 65), two of them within 2 s of a launch and the screen not
  50 ms late at either, where a start of 108 ms had held it for 130; two dictations while a
  file played, each paused at once and gone on with 52 and 67 ms after the audio was given back. The row that was touched shows first. While a change holds the engine's lock the
  main thread does not look at the engine (`engineBusy`). Another app may take the audio
  while a start is under way: every change and every interruption has a number
  (`audioTurn`), and a start that is no longer the latest puts the output to rest again and
  lets the session go. `testAnotherAppTakesTheAudio` has the system's word for an interruption
  sent round the app 0, 10, 50 and 150 ms after a touch (`Staged.swift`, Debug only): silent
  until the audio is given back, then going on; without the number it plays over the other app
  or stands still after it (at 10 and 50).
  Should the engine play into an output at rest all the same (the output would not start, or
  the engine started the next file itself), `tend` starts it, once a second. When an
  interruption begins the core is put to rest too, so that it opens no output again while
  the audio is another app's; when one ends with nothing to go on with, the session, which
  cpal makes active again at that word, is let go again 0.3 s later. In the simulator the
  UI suite rests 17 times and starts the output again 13 times in 1 to 4 ms, never failing. The whole of it was read by a second model before it went on his phone
  (2026-12-26): five faults it found are mended in the above (the loudspeaker after
  headphones; the session left active after an interruption with nothing to resume; a
  reopen during an interruption; a hold dropped by an action that plays nothing; the audio
  taken by an action that plays nothing).
  **Dictation starts slower beside any app that holds the audio**, measured frame by frame in
  his two recordings against the log: the keyboard's "Starting..." appears within 0.03 s of
  our "interruption began", and "Listening..." 1.07 to 1.30 s after it while Totems played
  (4 times) and 1.03 and 1.17 s with Totems open and silent since its launch; with Totems in
  the background and its session no longer in use (no interruption reached it), 0.20 to
  0.23 s (3 times). Of the 1.1 s, the pause here is under 10 ms and the microphone is in the
  route 0.33 to 0.38 s after the interruption; the rest is the other app starting its
  capture again. My reading, not checked: that app keeps its capture warm, and any player
  that takes the audio (ours does at launch and whenever it plays) makes its next start a
  cold one. Not compared with another music app.
- **`tmp/totems-audio.txt`** (`AudioLog.swift`): a line for each thing the audio session reports
  (interruptions, route changes with their reason and the ports by kind, never by name, a reset)
  and for each change of the engine's state, with the session as it stood (read on the log's
  own thread, so a moment after the line's time: each word of it is asked of another process);
  it starts again past 256 KB. A line that can't be written is dropped (`write(contentsOf:)`;
  `write(_:)` stops the app, at every start on a phone that is full). When the phone starts
  its audio afresh (`mediaServicesWereReset`) the category is set again; not seen happen. For faults that show only beside another app, which the simulator cannot run. Read it
  off a phone with `xcrun devicectl device copy from --domain-type appDataContainer
  --domain-identifier app.totems.TotemsProof --source tmp/totems-audio.txt`.
- **Not the desktop's, decided here (2026-12-25) and open to Liam:** Next and Previous follow
  Loop Playlist round the ends and Shuffle Playlist's order (Previous goes back through what
  played); playlists are in `Documents/Playlists`; `UIBackgroundModes: audio`, so Autoplay Next
  goes on with the screen locked.
- **Playlists hold relative paths** (`Io::save_relative`): an iPhone app's folder has another
  path after an install, and a playlist of full paths would lose every file
  (`playlists_through_the_c_interface` moves the folder).
- **A playlist made on the PC holds `F:\…` paths, which name nothing on a phone. [Liam,
  2026-12-25] The PC does the mapping when it sends** (the desktop's Export for Phone): each file
  is copied into a tree that mirrors its PC path, `F/Samples/Kicks/a.wav` for
  `F:\Samples\Kicks\a.wav` and `UNC/server/share/…` for a network path, beside a `Playlists`
  folder whose lines name the files from there (`../F/Samples/Kicks/a.wav`). That tree is the
  app's Documents folder. The phone keeps no table and has no code for it: it is a folder to
  index and playlists of relative lines, both read as above
  (`what_is_copied_in_is_found` writes such a tree by hand, with a name of spaces, `#`, `%` and
  accents, a file named twice, a line for a file that isn't there, and an unfinished
  `.totems-part`; `the_pcs_export_is_read_as_it_is_written` runs the PC's own `export::run`
  into Documents while the app runs: found, listed, searched and played, a second export copies
  nothing). Change the format on neither side alone.
- **Nothing watches the files; the folders' dates are looked at** (`look_out`, a thread of
  `totems-ffi`). The core's watcher is `notify`'s kqueue on iOS, which is no good there (below),
  so the phone starts the index with `Indexer::start_unwatched` and, twice a second while the app
  is in front (`totems_front`), stats every folder: a folder's date moves when a file or folder
  in it comes, goes or is renamed. When one has moved, `Indexer::rescan` runs as soon as a look
  finds nothing new (after 10 s at the latest): a scan loses nothing. The playlist folder is
  looked at file by file (name, size, date) and read again when it differs, the app's own saves
  included (a reload is harmless: the desktop does one whenever its window gets the focus).
  Not seen: a file written over in place, which is the same name in the index anyway.
  **A file copied in place is looked at again.** A folder's date moves when a file is made in it,
  not when the file is whole, so a long file on its way in by cable was indexed with the size it
  had a second after it began, for good. After a scan the files themselves (how many, their
  bytes, their newest date) are now looked at every 10 s (`LOOK_AGAIN`), and scanned again,
  until two looks agree. Also from the start, for a copy that began before the app did: two
  counts at every start, then nothing until something is copied in. Phone Sync never needed
  it: it renames finished files into place. The strip is read again with every new index, and
  drawn again if it is another picture (it kept the half of a file that is whole now, or the
  old version of one a sync replaced); a file that has gone keeps the waveform it had.
- **Phone Sync, the phone's half** (`Sync.swift`, `SyncPanel.swift`, `totems_sync_*` in
  `ios/ffi`; the protocol and what goes where are the PC's and the core's). [Liam, 2026-12-26]
  The phone's screens are as mocked up: a row "Sync with PC" under the playlists, a panel in
  the pop-outs' style (its headings "Pc id" and "Pc Playlists" are his, 2026-12-27, in the
  file names' face and grey over names small and white), the code in six boxes, what a sync would do before it runs ("9 new · 212
  MB · 3 to remove", and each playlist of the phone's that the PC's replaces), then the panel
  goes and the name's line tells it ("Getting 4 of 9 · 96 of 212 MB", Stop; "Synced · 9 new · 3
  removed"). The PC is the hub: nothing is chosen on the phone.
  - **Finding and pairing.** The network is touched only once that row is: iOS asks about the
    local network when sync is asked for, not at launch. `NWBrowser` finds `_totems._tcp`; a
    connection to the service is opened only to read its IPv4 address and port, since
    `URLSession` wants a URL (an IPv6 link-local address needs a zone that URLs carry badly).
    The only PC found is picked by itself, if no
    other is found within 0.5 s (of two, the first was picked and the other never offered).
    Plain HTTP on the home network needs `NSAllowsLocalNetworking` (from iOS 17 an IP address is
    refused without it). The PC's token is in the Keychain by the PC's id (readable after the
    first unlock), the PC's id, name and last address in the settings. A phone has one hub: any other Totems found on the network is listed dim under
    the paired one, and a touch asks for that one's code (without this a phone whose PC is gone
    for good could never pair again). The old one is let go only when the new one has taken its
    code [Liam, 2026-12-27: "Switching to another PC unpairs the old one. Swap that order."].
    Until then it stands dim under the code boxes and stays paired, whatever happens: a touch on
    it, the panel closed, a wrong code, a PC that can't be reached. The new PC's key is kept
    first, then its name, and the old key goes last, so an app that is ended in between is
    paired with one of the two. (Ended at each of seven points of it, 2026-12-27: the old PC at
    three, the new one at four, none at no point. But settings reach the disk 3 to 31 s late: a
    phone that loses its power that soon can come up unpaired.) A yes that comes after the way
    back was taken is dropped: that PC then lists a phone that has no key of it. What the old PC
    sent stays until the new one's first sync.
  - **Both sides prove that they hold the token** ("The protocol, version 1" below; `Seal` the
    two texts and their HMAC, `Link` every sealed request and the judging of its answer,
    `Look` the search for the PC). The token is sent to nobody once it is given out, and what
    has no proof is no answer: nothing is planned from it, no address is kept from it, and it
    never unpairs. Only a pairing that succeeds removes a key.
    - **The PC is asked everywhere it may be** until it has proven itself: where it was last,
      and wherever Bonjour has its id, two of one id included, as anybody can announce one. The
      last address has the first say: another place counts once that one has failed, answered
      without a proof, or been silent for 2 s. (A second PC with the first one's settings
      copied to it proves itself too.) The address that counts is kept, the announced name not.
      It is asked again, every second after no answer and every 3 s after an unproven one,
      while the panel is open.
    - **What the panel says meanwhile**, not before those 2 s: "… doesn't know this phone" with
      the code boxes, for a 403 from a machine that says hello with the PC's id (the PC took
      the phone off its list, or was set up afresh with its id); "… runs an older Totems" for a
      401 (it asks for the key itself, and so would a machine in its place: it isn't told);
      else "Looking for …". Should the PC prove itself with the boxes open, they go.
    - **Another Totems at the last address** (another id) doesn't speak for the PC, and is
      listed under it to be touched, as those Bonjour finds.
    - A redirect isn't followed, a password not offered, and an answer over 32 MB not taken
      (`Straight`, `Short`). A file's bytes have no proof: its size is held against the list's,
      and its 404 must be proven. A 401 or 403 for a file ends the sync, since every other
      file would get it too; the next look says why.
    - **On his phone against Totems on Windows** (2026-12-27, `98f7647` over a pairing from
      before): the PC's name, its playlists and "No new files", with no code asked for. Later that day (`5b2edc8`) a sync that he
      started fetched a WAV of 5,216,780 bytes and wrote its playlist, by the phone's folders;
      a file of its length played 2 s later.
    - Not covered, on purpose: pairing itself. A machine in the PC's place that says 403 gets
      the code boxes, and a code typed into them goes to it. The rest is in the protocol.
  - **Swift moves bytes and decides nothing.** The manifest goes to `totems_sync_plan` as it
    came (off the main thread: the core looks at every file); the panel shows its `Todo`.
    `Fetcher` runs four `URLSession` download tasks at a time on one serial queue of its own and
    hands each temp file to `totems_sync_place` inside `didFinishDownloadingTo` (the file is gone
    when that returns). `clear` runs before the first request, `finish` after the last task has
    ended, also after Stop. `TotemsSync` has a lock of its own, not the engine's: a sync never
    waits on a search or the other way round. The list of what sync wrote is in Application
    Support, outside the indexed folder.
  - **The running app is told nothing.** The files land in the indexed folder and `look_out`
    finds them, as after a cable copy: the PC's playlist played in the simulator without a
    restart or a reload.
  - **With nothing to do, Sync is faint** (`TotemsSyncTodo.nothing`, the core's
    `Todo::nothing`: no file and no playlist would change). The panel asks the PC again each
    time it is opened, so a change on the PC shows the next time.
  - **Room is checked before, not found out halfway:** what comes less what goes against
    `volumeAvailableCapacityForImportantUsage`; short of it the panel says by how much and Sync
    is faint.
  - **A PC that goes away is noticed, not waited out:** four files failing one after the
    other end the sync ("Sync stopped · 2 new · the PC stopped answering") instead of every
    remaining request running to its timeout. **But a moment without Wi-Fi does not end it:** a
    file that fails is asked for once more, 3 s later (`Fetcher.retryAfter`), and only its
    second failure counts (not one that ran to its 30 s timeout: a PC that says nothing that
    long is gone, and is noticed as soon as before). Before, the four requests under way failed together and were the
    four. Checked through a relay that cuts the first four file requests off after 1,500 bytes
    of each answer: "Synced · 5 new"; with the code before, one file of five came and the sync
    stopped.
  - **A PC that isn't ready is not a PC with nothing ticked.** The manifest's 503 (the PC has
    not read its playlists; "Phone Sync" below) plans nothing: no counts, no Sync. It is asked
    again every 2 s while the panel is open, for half a minute, then "… isn't ready yet". A
    file's 503 in the middle of a sync is that file's failure, asked for once more as above
    (`testAPCThatIsNotReady`, against `sync_serve --not-ready`).
  - **Nothing the PC says can stop the app or fill the phone.** The sizes of a plan are clamped
    before they are added up (a size from 2^63 stopped the app in `Int64(_:)`), and a download
    that has more bytes than the manifest lists for it is cut off there (the core would refuse
    it at its end, which a PC that never ends it need not reach).
  - **The PC at another address** (the router gave it one, or its port changed) is found there
    by its id and kept, and **a PC that comes back** is found while the panel is open, at the
    address it had or at another port (`Look`; `testThePCGoesAndComesBack`). A browser that
    fails (after a while in the background) is started again after 2 s.
  - **When a sync ends the playlists are read at once** (`playlistsWritten`), not at the
    look-out's next look: an edit in between was made to the old list and saved over the new
    one. That narrows the gap; the cure is the core's (`Files::save`).
  - A phone that is full says so ("the phone is full"; it was "the PC stopped answering"), and
    a paired phone whose Local Network switch is off names the switch. Neither seen happen.
  - **What the panel shows is set on the main thread** (`run`'s work is `@MainActor`; it was
    not, so everything after its first wait ran elsewhere, under the views), and an answer to
    an older request than the newest changes nothing.
  - **In front only** (v1). The screen is kept on while a sync runs, and the app going to the
    background stops it as Stop does. A file cut off halfway is fetched whole next time (no
    `Range` yet); the whole files stay and the playlists name them.
  - [Liam, 2026-12-26, to the PC's session] The tree's top folders (a drive's letter, `UNC`) are
    marked `isExcludedFromBackup` after every sync; `Playlists` is not.
  - Checked in the simulator against `sync_serve` (the PC's own server code) with five of the
    Mac's tracks, 81,655,718 bytes: pair by code after a wrong one, sync, play, a second sync
    with nothing to fetch; and through a slow proxy (1.5 MB/s a connection): progress, Stop, the
    rest at the next sync, and the proxy killed in the middle (`TEST_RUNNER_SYNC_GONE=1`). `a_sync_through_the_c_interface` (ffi) covers what a UI test can't
    reach: a file the PC can't read, a playlist changed on the phone, a file sync never wrote
    left alone, a file of the wrong size refused.
  - **On a real phone** (Liam's iPhone 12 Pro, which reports iOS 27.3.1; built with Xcode 26.6
    and a free Personal Team, 2026-12-26): the app runs; of the UI tests the four that need no
    files or server pass on the device (search and transport, Autoplay Next, playlists, ticking
    several; 120 s); the layout is the simulator's at 1170×2532. Its first sync, by his own
    hand over Wi-Fi against `sync_serve` on the Mac: iOS's local-network question answered
    Allow, the server found by Bonjour, paired by code (so the Keychain and `Authorization`
    through `URLSession` work), five files of 81,655,718 bytes fetched, and the server was told
    new 5, removed 0, failed 0, all within 6 s of pairing.
  - **Its first sync against the desktop app on Windows** (2026-12-26; `ffc0f20` on the phone,
    the PC's build of `79c0af9`, the PC's network Public in Windows with the firewall answered
    for it). The phone was still paired with the stand-in, so the PC was taken from the list
    under it and its code typed: accepted at the first try. Then one sync with every playlist
    ticked on the PC. The PC's settings hold the phone's end report, 15 files of 542,366,313
    bytes, 80 s after the phone's first connection, and Liam played a synced track ("Yeah I
    managed to play back a track", to the PC's session). Not read off the phone: how many of
    the stand-in's five files it removed. From the Mac only Bonjour was checked (the PC's
    name, port, `v=1`, id): the Mac's shell is kept off the local network by macOS.
  - **Known, not changed:** the panel doesn't scroll, so some twenty PCs on one network run off
    the screen (seen with made-up ones).
  - Not checked: the local-network question refused, whether the screen stays on through a long
    sync, a later sync with the real PC that has something to remove or replace, more files than fifteen, a full disk, a name
    that differs by case alone (the simulator's file system ignores case, the phone's doesn't).
    An app signed by a free team stops opening after 7 days and is installed again by cable.
  - **Seen once, cause not found (2026-12-26):** in 1 of 13 runs of the sync UI test in the
    simulator the app's main thread stopped for good the moment the panel was opened a second
    time (after a sync and a played file); no sample was taken. The keychain read, which waits
    on another process, was on the main thread there and is now off it (`ask`); that it was the
    cause is not shown. The 12 other runs, 4 of them after the change, passed. So that the next
    one names itself, `totems_watch` (`watch.rs`) has a thread write a line to
    `tmp/totems-stall.txt` when `totems_poll` has not returned, or has not been called, for 2 s:
    which of the two, where `poll` was (waiting for the lock, in `Player::poll`, reading
    playlists...), and the line of the call that took the engine's lock last
    (`#[track_caller]` on `Totems::lock`); and a line when it goes on. An app that was suspended
    is not a stall (the watching thread slept as well). `a_stall_is_named` holds the lock and
    stops polling. One candidate from the PC's reading of the core, not seen in a sample:
    `Player::poll` reopens a dead output stream on the calling thread, here the main one.

Found on 2026-12-25, on a Mac and in the iPhone simulator (iOS 26.5); what has run on a phone
since is said where it was checked.
Not checked: whether a cable copy (Finder, Apple Devices) keeps the Unicode form of a name with
accents; if it doesn't, a playlist's line no longer finds that file.
The UI tests (`ios/TotemsProofUITests`: search and transport, the keys on the keyboard's edge and the screen upright with the phone on its side, Autoplay Next also from the home
screen, playlists with Loop Playlist and Shuffle Playlist, ticking several files, the list
scrolling, a playlist's order (the `#` column, a row dragged up and down, by name), a long playlist crossed in one drag if 30 files and a playlist of them are in `tmp/Long/Documents`, names too long for a row if such files are in `tmp/Names/Documents`, a long MP3, the waveform's height, a library of 5,000 files if one is in `tmp/Big/Documents`, the app left and come back to while a file plays, the section above the waveform (one or the other, its height, a 440 Hz tone called out as A-4 over the curve), Album Artwork if a FLAC with a 300 × 200 picture and one without are in `tmp/Covers/Documents` (shown whole, gone on the file without, back again), a tree written by `export::run`, changing to another PC if two serve (`TEST_RUNNER_SYNC_PC`, `_SYNC_OTHER`, `_SYNC_OTHER_CODE`; `_SYNC_ABSENT`, `_SYNC_LIST` and `_SYNC_OTHER_LIST` if wanted), pairing and a whole sync with a PC if one serves and
`TEST_RUNNER_SYNC_CODE` gives its code, with `TEST_RUNNER_SYNC_SLOW=1` also progress and Stop, with `TEST_RUNNER_SYNC_NOT_READY=1` a PC that answers 503, with `TEST_RUNNER_SYNC_BACK=1` one that goes and comes back; the stand-in must be named MacTest, or as `TEST_RUNNER_SYNC_PC` says: a test types its code into no other PC, since one typed it into the real one; and `SealedSyncTests`, Phone Sync among machines that aren't the PC, twelve ways of answering in its place among them: `ios/stand_ins.py` plays all of them on this Mac's loopback and says how to run them) run in a folder and with
settings of their own: `xcodebuild test -project ios/TotemsProof.xcodeproj -scheme TotemsProof
-destination 'platform=iOS Simulator,name=iPhone 17' CODE_SIGNING_ALLOWED=NO`.

- **Not known: a gap between files with the app away.** The next file starts from the app's
  timer (30 a second). In the simulator that timer comes about once a second in the background,
  and the next file started 0.8 to 1.3 s late (2026-12-27, the app's log). Whether iOS does so on
  a phone while sound plays: his phone's log has no such change of files yet.
- **Not measured: the cost of the background mode** while a file plays with the screen off: the
  audio callback runs 94 times a second and the tick 30. (At rest the output is stopped, above.)
- **iOS shows the launch screen before any code runs**, in the phone's look: white in Light mode,
  a flash before the dark screen. It is the frame's grey (`Assets.xcassets`, `LaunchBackground`).
- **Paths are compared as on Windows** (`playlist::key`: case folded). An iPhone's disk tells
  `Kick.wav` from `kick.wav`; a playlist can't hold both.
- **The core builds for `aarch64-apple-ios` and `-sim` as it is.**
- **cpal never sets up the audio session.** The app must set the category (`.playback`), or
  the mute switch silences Totems, and make the session active before the output runs: before
  `Player::start`, or, as the phone does, before the first `wake_output` after
  `Player::start_resting`.
- **Something must call `Player::poll`**: a route change (headphones out) kills the stream, and
  only `poll` opens it again (while a file plays; at rest the next `wake_output` does).
- **The core's watcher (`notify`'s kqueue on iOS) holds every file and folder open**, one
  descriptor each (553 open for 517 files in the simulator), and the entries of the folder the
  root is in too. With 256 to a process (macOS's start value, taken to be iOS's; not measured on
  a phone), a folder of 400 files was never indexed at all: the scan had none left. So the phone
  doesn't use it (above). Measured in the simulator without it: 37 descriptors open with 10,000
  files in 527 folders, and the app idle at 2.2% of a core, as with 17 files (the looking is 5 of
  2,329 samples, 0.2%).
- **It also loses changes.** In the simulator, 2,000 files written by 8 writers into a watched
  folder left the index at 1,481 of 2,517, for good. Without it the same burst on top of 10,000
  files ends at 12,000 of 12,000, and on a Mac (`what_is_copied_in_is_found`) all 2,000 are in
  the index 1.0 to 1.3 s after the first was written. On a Mac with that watcher: 281 of 2,001
  (`a_big_copy_into_a_watched_folder_is_fully_indexed`), and
  `random_changes_through_the_watcher_match_a_scan` fails. Run the core's tests with it:
  `cargo test --release -p totems-core --features notify/macos_kqueue`.
- **On a Mac (FSEvents) live updates stop under a root whose path goes through a link**
  (`/var` → `/private/var`, which the temp folder's does): events come with the resolved path.
- **The core's tests don't all pass off Windows:** 14 need `mklink`, drive letters, the ANSI code
  page, a case-sensitive disk or a path over 1,024 bytes. Two more only compiled on Windows and
  are now `#[cfg(windows)]`.
- **Speed is no problem on ARM without the AVX2 path** (Apple M-series): resampler 44.1→48 kHz
  stereo 0.70 ms per second of audio, callback 94 ns for a 480-frame buffer at 0 dB.

## Threads

| Thread | Work | Rules |
|---|---|---|
| UI (main) | egui frame; sends requests, never waits on them | No disk I/O or decoding per frame. Exceptions: drag-out (OS modal loop) and region export at drag start |
| `search` | parse + search + sort | Latest request wins; stale queries are dropped |
| `indexer` | cache load, full scan, folder changes, apply file-system change batches | Publishes a whole new `Arc<Index>`; never mutates a published one. **A partial index never replaces a complete one**: partial indexes are only published during a first scan with no cache (see "Folders" below). The watcher is armed before a scan starts, so changes during it are applied afterwards. Batches apply after 200 ms of quiet, or 10 s after their first change at the latest (a file being recorded keeps changing). A batch is a merge (`Index::with_changes`): kept entries are already in order, so only new ones are lower-cased and sorted; ranks are recomputed from integer keys. The sorted folder list (`Index::sorted_dirs`) is built once per index, not per batch. A root that disappears is polled every 2 s and rescanned (and watched again) when it comes back. The folder a root is in is watched too, by itself (`watches`): a root renamed away, or another folder put in its place, is news only there, and a renamed root takes its watch along. The callback drops whatever else happens in that folder: each change that reaches the indexer starts the 200 ms again |
| `decoder` | decode → map channels → resample → push to ring | Fills to ~250 ms of the *current* sound, then sleeps until ~150 ms are left (≈ 10 wake-ups a second; a command wakes it at once). Queued means audio after the latest Start that the callback hasn't consumed yet (`Shared::popped`, published once per callback): audio of a sound being switched away from is about to be skipped and doesn't count; coalesces commands (only the last Load matters) |
| audio callback (cpal) | `Renderer::render` + `apply_volume` (+ `Tap::write` while the spectrum analyser is on) | **Real-time**: no allocation (scratch is preallocated for 0.5 s; growing is only a fallback), no locks, no syscalls, no logging, no unbounded loops. Never wakes the UI: while playing, `App::logic` schedules the next look at the player no later than the sound's end (`Player::time_left`), minimised or not |
| `look`, `look0..3` | a folder named in the search box: walk it, compare it with the index (`Indexer::look_at`) | Never changes the index itself: what differs goes to the `indexer` as changes. A pool of its own, as a scan keeps every thread of `scan0..n` busy. Only the newest request matters |
| `scan0..n` | the folder walk of a scan (`index::scan_pool`) | Its own rayon pool. **Never run blocking or self-spawning work on rayon's global pool**: a worker takes its own jobs and steals from others before it takes one sent in from outside, so on the shared pool a typed search waited 4–7 s for the start-up rescan (now ≈ 3 ms, worst 17 ms), and so did `Multi::remap` on the UI thread and the first partial index |
| `info0..3` | header probes for visible rows | LIFO, queue capped at 256. A file isn't queued again while a worker has it (`InfoState::queued`), or one slow drive would take all four. A file that can't be read (locked, unplugged) is tried again after 1 s, 2, 4… up to 32 s apart, the `waveform` thread's too (`workers::Retry`): the worker repaints the UI when a try is due, and only what is still shown is asked for again. A file that isn't audio is final |
| `waveform` | full decode to min/max peaks: about 4,096 blocks a file, and for a file of about 95 s and up (blocks of 1,024 frames or more) also 16 times as many (`Wave::fine`) in the same pass. Where it is asked for (`Want::power`: both apps, for a drawing with the loudness inside the peaks), also how loud each block is (`Wave::power`): the mean of the squares of its samples, every channel alike, one f32 a block, block for block with `peaks` and written under `peaks`' lock, so a reader holds that lock while it reads both. Its square root is the block's RMS. It is never NaN or infinite: a sample whose square is no finite number counts as silence. Blocks merged for a header that undercounts take the mean of the two | Latest wins; cancels mid-file when a newer request arrives. The finer peaks take ≈ 0.5 MB a file, 1 MB at most (a header that undercounts), 64 files kept: ≈ 34 MB, 67 at most; the loudness 16 KB a file, 32 at most, and as much as half the finer peaks again for theirs (`Wave::fine_power`): ≈ 17 MB, 34 at most. Who never zooms does not keep the finer peaks (`Waves::wanting`, `Want { fine: false, .. }`: the phone app) |
| `wavezoom` | close-up peaks for a zoomed waveform (`workers::Details`): seek, then decode only the part in view into one (min, max) per strip column | Latest wins; cancels when a newer request arrives. Only asked for once the stored peaks have fewer than one block a column (about 2.2 times zoom for a short file, 35 for one with `Wave::fine`), or haven't been read as far as the view; until it arrives they are drawn in its place. A file that can't be read (locked, unplugged) gives no close-up, not a flat one: the overview stays, and it is tried again after 1 s, 2, 4… up to 32 s apart |
| `config-backup` | writes the safety copy of the settings | Asleep but for a save (every 30 s at most, and at exit, which waits for it 3 s at most); latest wins |
| `export` | File › Export for Phone: one thread for each count and each export (`export::spawn_plan`, `spawn_run`) | Started by a tick, the window opening or the Export button, never per frame. Latest wins by tag: what an older one reports is dropped. A copy checks `Progress::stop` every megabyte (Stop, or the app closing) |
| `sync`, `sync-conn` | Phone Sync, while it is switched on: `sync` takes connections, each connection has a `sync-conn` of its own (32 at most; one idle for 30 s is closed) | Asleep in the system until a phone connects. The stats and the placing of files for a manifest are done here, never on the UI thread. The UI thread only takes short locks (`Server::status`, the setters). See "Phone Sync" |
| `artwork` | the selected file's cover, while View › Album Artwork is on: read, decoded, shrunk (`art_ui.rs`) | Started when it is switched on, ended when it is switched off, asleep between files. Newest request wins; a decoder that panics counts as no picture |
| `playlists` | every playlist read and write | One thread, jobs in order, so a reload always sees the saves queued before it. The UI edits its in-memory copy at once and queues the save (temp file + rename); a reload asked for before the latest edit is dropped (`pl_edits` tag). See "Playlist files" |

## Data layout (index)

- Entries are sorted by `(lowercase name, lowercase dir, name)`. Row order = Name sort order.
- `names` and `lower` are concatenated name buffers, each name terminated by `\0`;
  `name_off` / `lower_off` have `n + 1` entries.
- `dir[i]` indexes `dirs` / `dirs_lower` (`dirs_lower` uses `/` separators everywhere).
- `rank_path`, `rank_size` and `rank_mtime` are permutation ranks, so sorting results is an
  integer sort.
- `lower` / `dirs_lower` are case-folded one character at a time (`index::lower`; final ς folds
  to σ), never with context-dependent `str::to_lowercase`; queries fold the same way.
- Queries nest at most 64 `< >` deep and runs of `!` fold without recursion: parsing, evaluating
  and dropping a query recurse per level on the search thread's 2 MiB stack.
- The search prefilter scans `lower` with `memmem` over 16k-entry chunks in parallel, then
  evaluates the full AST on candidates. It looks for the longest required name word, or a
  wildcard term's longest literal (`*_0123.wav` → `_0123.wav`). A word with an apostrophe is
  looked for in each way of writing it (`query::word`), and by its longest part without one
  (`don`) here.
- A path term (one with a `\`, `path:`, Match Path) is asked of each folder once (`folder_hits`),
  then only of the names: a match can only run on into a name from the folder's last `/`. The
  first 32 path terms of a query get such a table; the rest are looked for in whole paths.
- `*` is `Term::All`, folded away while parsing: ANDed it adds nothing, ORed it is every file. The
  first term that can't be compiled ends the parse.
- A search every file matches is not sorted: Name order is `0..n`, any other order is the
  rank table read backwards.
- Cache: column-wise binary with magic `TOTEMIX7`. It names the roots and the switched-off
  folders it was built for, and is refused for any others. **Bump the magic whenever the layout
  changes, or when the rules for what gets indexed change** (so a stale cache can't bring
  excluded files back).
- **What gets indexed:** `audio_ext_id` is the single gate for full scans, folder rescans and
  live updates. It rejects macOS AppleDouble files (`._name.wav`: Finder metadata with an
  audio extension). `skip_dir` skips system folders and `__MACOSX`, and on Windows folders whose name ends in a dot or a space (Windows drops the
  ending: `foo.` listed the files of `foo` again). A folder whose name isn't valid Unicode is
  left out too: its path can't be stored. `Index::load` validates
  structure, so a corrupt cache can never panic; it is rejected instead (including name offsets
  that don't start at 0: `name()` trusts them to fall on UTF-8 boundaries).
- **Case:** paths compare case-insensitively (Windows), but `Index::find` prefers an exact-case
  match, because case-sensitive folders can hold `kick.wav` and `Kick.wav`. Live updates
  resolve each event path to its on-disk spelling (Windows reports a case-only rename with
  both spellings, and both exist) and remove entries by id.
- **Folders (`indexer::Scope`):** `Config::roots_off` names the folders of `Config::roots`
  whose tick is cleared in File › Folders. The indexer gets both lists: the folders that are
  on (`Config::active_roots()`) and the ones that are off. A folder goes with the deepest
  listed folder it is, or is in (`Scope::covers`): `F:\Samples` off inside `F:\` on is not
  walked, live changes in it are ignored, and `F:\Samples\Kicks` on inside that is indexed
  again. A folder that's off outside every root is the same as one not listed. A playlist's
  file in a folder that's off counts as outside (see "Playlist files outside the roots").
- **Covered means a walk gets there, not only that the path is below a root.** No walk enters a
  link (symlink, junction) or a name `skip_dir` leaves out, unless that folder is listed itself.
  `Scope::cuts` holds those places, and `covers` is false from there down. Finding one costs a
  stat per folder on the way, so only the ones that matter are looked for (`Scope::cut_off`): on
  the way to a listed folder when the lists change, and to a playlist's file the index hasn't
  got. They aren't in the cache and don't count in `Scope::same`. A cut may become a plain
  folder: live events go by the lists alone (`Scope::owner`), and the known cuts are checked
  again with every batch in which something was created, renamed or removed. A root that is a link itself is
  followed.
- **[Liam] A drive that is away is not a folder that was deleted** (2026-12-27, his backup drive).
  A listed folder whose drive isn't there (`drive_away`: no letter in Windows' list, or its top
  folder can't be read; a share likewise) keeps its files in the index, in memory and in the
  cache: at the start, at a rescan, when the drive drops out in the middle of a walk, and when
  events arrive as it goes (`apply_changes_in`). Before, one start without it emptied the list. A
  folder that is gone from a drive that is there still goes. **A drive that comes back is not
  read again**: `Missing::away` folders are watched again and nothing more; only what never got
  into the index is walked (`unread`, or a folder with no files in it). A start or a rescan with
  the drive there walks it, as it does every folder.
- **A change on one drive doesn't look at the others.** Which folders are gone is asked only of the
  ones an event names, or whose letter is missing from `GetLogicalDrives`, which touches no drive
  (`may_be_gone`). It was asked of every folder at every change, which kept a backup drive awake.
  Not noticed until the next change elsewhere: a drive that goes and comes back in between has no
  live updates until the next start. And the watch holds its folders open while Totems runs, so
  Windows may refuse to switch that drive off.
- **[Liam] A folder's path in the search box has that folder looked at again, and nothing else**
  (2027-01-02). At a start the saved list is on show until the scan has been through every drive
  (45 s on his PC): files that had gone while Totems was closed stayed listed until then, and
  live changes wait for the end of a scan too. `query::named_paths` says which paths a query names (a pasted path, a
  bookmark, several quoted paths); once they have stood there for 150 ms (`LOOK_QUIET`) the `look`
  thread walks them and hands the files that differ to the indexer (`differences`), which applies
  them like live changes, but at once: **in the middle of a scan too** (`look_meanwhile`), and
  again after it, since the scan may have read the folder before. Nothing different: no new index.
  A look ends when the search box names something else, and gives up past 50,000 folders
  (`LOOK_MAX`), so `F:\` alone doesn't read the whole drive. It is also the way to a change the
  watcher lost: `notify` 8.2.2 has a 16 KB buffer on Windows and says nothing when it overflows.
- **A folder change is not a rescan.** The indexer keeps the scope its index is complete for
  (`have`). On `set_roots` it works out the step (`Scope::toward`): what is no longer in scope
  leaves the index at once (`with_extras`, one merge: 30–42 ms for 1M files), and only what
  is newly in scope is walked (each walk stops at the listed folders inside it) and merged in
  when done. Until then the index is complete for "the new scope with those folders off",
  which is what `have` says, so a second change in the middle starts from there. The watches
  that stay are kept (`rewatch`): no full scan follows to pick up what a new watcher misses.
  The cache is written about 2 s after the last folder change. With no complete index yet
  (first run), a folder change restarts the scan, as before.
- **Roots:** `normalize_roots` (indexer) is the one place roots are cleaned: no trailing
  separator, `D:` means `D:\`, each folder once whatever its spelling. A root inside another
  is kept (the outer walk may never reach it: a junction, or under a skipped name); the outer
  walk skips it instead (`nested_in`), so every folder is listed once.
  Totems' own folders (index cache, region exports; `indexer::is_own`) are never indexed, by
  scans or live updates. Commands queued during a scan are drained before the next one starts,
  so a superseded root list is never scanned. Cache saves use a unique temp name, removed if
  the save fails; temp files older than 10 minutes are swept.
- **When the cache is written (`SaveClock`):** after a full scan, about 2 s after a folder
  change, and for live changes after 60 s without another one, or 5 minutes after the first
  unsaved one (it is the whole index: 193 MB for 2.3M files, and every change used to rewrite
  it within 10 s). Nothing is lost by waiting: every start rescans. A save that fails is
  retried after 30 s, doubling up to 10 minutes, and reported once per run of failures
  (`Indexer::take_save_error` → a status bar notice). The indexer thread sleeps until its next
  deadline; it doesn't poll.
- **Scan progress:** `ScanSink::scan` calls `progress` every 2048 files and at least every
  250 ms, and counts every folder listed (`ScanSink::folders` → `Indexer::scanned_dirs`). On a
  first run (no cache) the indexer publishes a partial index after 1.5 s, empty or not, then
  whenever it has grown. Counting files alone left a PC with little audio on a frozen
  "Indexing… 0 files" with nothing searchable until every drive was done.
- Tests use a per-process cache file in the temp folder (`cache_path` under `cfg(test)` or the `test-support` feature), never
  the user's.
- **Playlist files outside the roots** are in the index too: the UI sends every playlist path
  (`Indexer::set_extras`); after a full scan, a cache load or a playlist change the indexer adds
  the ones outside every root, or inside one where no walk gets (`keep_extras`; stat'ed once, never watched; a file that isn't there is left
  out and counts as missing) and drops outside entries no playlist names (`with_extras`). Live
  updates keep them: a batch that rescans a folder adds back the ones its walk doesn't find
  (`restore_extras`). It looks on disk for those only, never for the rest: on a drive that can't
  be reached each look waits for a time-out, and every live update with it. Every publish marks their folders in `Index::outside` (per folder,
  not cached, ≈ 0.5 ms for 20k folders). Searches without a `pl:` term filter them out, so
  they never show in an ordinary search.
- **`pl:` search:** each `pl:` term resolves its playlists' paths to ids (`Index::find`, in
  parallel) as an ordered list plus a bit set. When it is the root or ANDed at the top, only
  its files are evaluated, already in playlist order (`SortKey::Playlist`); elsewhere (`!pl:x`,
  inside `|`) it is one more term, a bit test.
- **Several quoted paths** (`"F:\a.wav" "F:\b.wav"` and nothing else, what Ctrl+C copies from
  several rows): `quoted_paths` → `find_paths` looks each one up (`Index::find`; a folder through
  `sorted_dirs`) instead of matching every file. In regex mode too: no name can hold a `"`.
  `MAX_QUERY` applies; a single pasted path is exempt.

## Selection

- One row is *current* (`sel_row`, `sel_path`): it plays, the waveform shows it, and every key
  that acts on "the selected file" means it. `App::multi` is empty while that is all that's
  selected; otherwise it holds at least two rows, the current one always among them.
- `Multi` is sorted, disjoint ranges: Ctrl+A over 1M rows is one range, and each painted row
  asks with a binary search. Never store something per selected row in the UI.
- Row numbers mean nothing in new results. `pump_search` remaps them (`Multi::remap`) before
  the old results go: through entry ids when the index is the same, through file names when it
  isn't. Files not in the new results drop out; if the current one did, the nearest selected
  row becomes current without playing. The Shift anchor is carried along the same way.
- Ctrl+C copies at most `MAX_COPY` (100,000) paths; above that it copies nothing and says so.

## Keyboard

- The keyboard belongs to the search box, an open menu or a dialog, never to a widget of the main
  window: while the volume fader or the waveform had it, the list's keys did nothing.
  `free_keyboard` takes it back every frame. egui acts on Tab before the app sees it, so a Tab the
  app uses goes through `cancel_tab`; `consume_key` alone isn't enough.
- An open menu closes itself on Esc, so `handle_keys` must leave the key to it.

## Playlist files

- **A file that was never read is never written over.** The `playlists` thread knows the files it
  has read or written (`Files::known`); a save to any other file that exists is refused
  (`Done::Exists`), and that file is read and shown instead.
  Each is known with the print of what it said (`fnv64` of its bytes): one that says something
  else by the time it is saved was changed by another program or by a sync, and is refused the
  same way. The print is of the bytes, not the date, so a sync client that writes the same file
  again refuses nothing. A phone's sync writes playlists too: both hold `playlist::writing`
  from the look to the end of the write. (Another program's change between those two can still
  be lost.)
  What a share that drops out calls a failed save can have been done: if our own text is there, the
  file is still ours.
  A read counts only once the UI has taken it in (`Io::accept`): a reload the UI dropped as stale
  (`pl_edits`) grants nothing and is asked for again. Two reads can be under way at once, and a
  save go through between them: each read has its number (`Files::loads`), and says nothing of a
  file written after it.
  A file that couldn't be read and has no copy in memory is not known either (`Seen::forget`), and
  one that couldn't be made out stays so through a read that failed. If the folder goes while
  playlists are in memory, all of them are saved again, so one edit can't leave a folder of one.
- **A name is one playlist** (`name_key`: case and the ending don't count). Of `Kicks.m3u8`,
  `kicks.m3u8` (two files on an iPhone's disk) and `Kicks.m3u` the app shows one, the first by
  file name (`Playlists::tidy`), so none is made beside another: a save to a file that isn't there is
  refused if one of its name is (`spelled_otherwise`: a sync has just brought it), and a sync
  leaves one file (`phone::found`, "Phone Sync").
- **Nothing is edited until the folder has been read** (`App::pl_read`, `playlists_ready`), at
  start-up and after the folder is changed.
- **What can't be read stays as it is in memory:** one file (`Playlists::keep`) or the whole folder
  (`Done::NotLoaded`). A folder that isn't there counts as empty only if there is nothing in memory
  and its parent exists (an unplugged drive is a failed read, not an empty folder).
- **A failed save is kept by the thread** and tried again every 2 s, before a reload and at exit;
  until it succeeds a reload returns the unsaved text, not the file, unless another program has
  changed the file meanwhile: then the edit goes, with a notice, and the file is shown. At exit `on_exit` waits for
  the queue, 3 s at most.
- **The desktop writes full paths** (`Io::save`). `Io::save_relative` writes a file in the
  playlists' folder, or in the folder that one is in, from there (`../Kicks/a.wav`), which
  `parse_m3u` has always read: for a phone, where the app's folder is another one after an
  install. Only `ios/ffi` uses it.
- Files are UTF-8. UTF-16 with its mark is read too, and saved as UTF-8 with a mark. Anything else is
  read in the Windows ANSI code page, and written back in it if every character survives, else in
  UTF-8. A file that couldn't be read in full is shown but never saved (`Loaded::unclear`).

## Saved settings

- eframe keeps `Config` in `%APPDATA%\Totems\data\app.ron` and writes that file in place, so a
  power cut during a save can leave it unreadable. `config-backup.ron` beside it is our own copy,
  written by the `config-backup` thread (temp file, flushed to the disk, renamed) and only when the
  text has changed.
- **Settings that can be read always win over the copy.** It is used only when eframe has none, or
  they're cut short or have no readable folder list (`readable_config`). One bad field is not
  damage: `load_config` replaces that field alone.
- A test never touches the real folder: `config_backup::default_path` is None under `cfg(test)`.
- **The preview driver's copy has settings of its own.** `TOTEMS_PREVIEW=<folder>` (set by
  `.claude/tools/drive-preview.ps1`, read by `totems_core::preview_dir`) puts `app.ron` and
  the safety copy in that folder, so nothing done in a preview reaches the real settings. The
  driver fills it with a copy of the real `app.ron` less its `window` entry: eframe 0.37 loads
  a saved window place whatever `persist_window` says and shows every window after its first
  frame, so a preview with Liam's saved place appeared maximised on his main screen for a
  second (found 2026-12-26). `TOTEMS_PREVIEW_AT=x,y` (points) is where that copy is born.
- **[Liam] No preview reads his drives** (2026-12-27: every start walked them all, his backup drive
  too, about 150 times in five days). In a preview the only folder indexed is `library` in the
  preview's folder, whatever the settings list (`indexer::caged`), and its index, playlists and
  exports are there too. A program under `target/preview` is a preview however it is started.
  `.claude/tools/preview-library.ps1` makes the library; the driver calls it.

## Seeking (`decode::Seeking`)

Whatever the format, `Source::seek(t)` then `next` gives the same samples as decoding from the
start does (`bench_seek` checks a list of files). symphonia alone doesn't see to that:

- **MP3 / MP2:** starts 14 packets early. The decoder needs the bit reservoir and the overlap
  of the frames before; with fewer than 10 some files began with up to 272 ms of wrong audio.
- **AAC:** starts 2048 frames early. (Its noise bands are random by design, so two decodes of
  a noisy file never match to the sample.)
- **ADPCM in WAV:** symphonia's seek lands in the wrong place, so the file is read (not
  decoded) from the start: 38 ms to the end of an hour.
- **Matroska / WebM:** its seek can land seconds late: it is checked, and made again from
  further back on a freshly opened reader. Time stamps there are whole milliseconds, so Vorbis
  can start 1 ms out.
- **Chained Ogg:** later links are reached by reading through from the start.
- **MP3 with no Xing or VBRI header:** its length is a guess from the first frames. The audio
  is not cut off there.
- **Ogg:** a target in the first 0.2 s is reached from the start: the first packet decoded only
  primes the next.
- `next` can return a packet of no frames while it skips towards the target, or over damaged
  packets (however many: they are left out), in slices, so that a newer command is never held up:
  treat an empty buffer as "go on", None as the end.

## One length for a file

A header can claim more audio than there is (a file cut short) or less (chained Ogg, a guessed
MP3 length). A WAV claiming more than the file holds is put right when it's opened
(`wav_repair`). Until the overview is done the header's length is all there is. From then on the
frames counted while reading (`Wave::read_frames`) are the length for the wave, the playhead,
clicks, selections and close-ups, and `Player::correct_length` passes it to the status text
and `time_left`. The Length column shows what the header says (for a WAV, no more than the file
holds). A Load past the stated length
plays what is there; it is past the end only when the seek fails.

## Playback engine invariants

- **Generations:** every Load, Seek and Stop gets a new, strictly increasing generation number.
  The UI and the callback compare generations; they never compare paths.
- **Shown as playing only once audio has started:** `Player::state()` says Playing from the
  moment `play()` is called, which drives logic and repaints. Displays (list ▶, playhead,
  status text) also wait for `Player::loading()` to clear: the callback has reached the Load's
  `Start` (`cur_gen`) *and* the decoder has queued at least 0.1 s of audio for it (`fed_gen`,
  set by the decoder thread only, `SHOWN_AFTER`). An empty, unreadable or very short file
  therefore never flashes ▶ (`instant_end_never_shows_playing`). Seeks keep the Load's generation, so they never blank
  the display.
- **Markers:** `Start { at }` / `End { at }` are posted in-band after the samples they refer
  to. A switch never waits on a handshake. An `End` is taken off the queue as soon as it is
  seen and held by the renderer until playback reaches it, so a `Start` queued behind it (a
  switch away from a short or fully queued sound) is never held up. The decoder posts a sound's
  `Start` at once (the old sound fades straight away, however slow the open), but holds the
  new sound's audio until ~50 ms of it is decoded (or all of it, if shorter), then queues it in
  one go: queued packet by packet, a callback landing between the first packet and the next
  cut the new sound to silence. The callback fades the old sound out over 5 ms,
  skips to `at`, and starts the new sound on the next sample.
- **No fade on a sound's own start:** a Load at 0 starts at full gain, preserving the attack.
  Seeks fade in over 5 ms, ramping only over real audio (never over silence while the audio is
  still being read). If the ring runs dry mid-sound (a slow disk), the sound fades back
  in when audio returns, instead of restarting at full level.
- `End` is posted only after every sample of the sound has been queued.
- **Looping:** at the end of a pass the decoder seeks back to the loop start (0, or the range
  start) and keeps going: no End, no fade, no gap (the next pass is decoded ~0.25 s ahead like
  any audio; the resampler is not flushed). It posts a `Wrap { at, base, period }` marker; the
  callback holds one (like `end_at`, so a `Start` behind it is never held up), and when playback
  reaches it resets the position display to `base`; from then on `Player::position` wraps every
  `period` seconds (`Shared::period_bits`, cleared by every `Start`). Plain loops are bit-exact
  across the join (`plain_loop_is_sample_exact_across_the_join`). With crossfade on, the decoder
  holds back the newest `LOOP_XFADE` (10 ms) of each pass in the source domain; at the end that
  tail fades out (cos) under the next pass's first 10 ms (sin), at most half a pass. A loop
  under 1 ms is not repeated (it would seek thousands of times a second); a pass begun by a seek to
  its very end is, at once. The period is what there was to play, less than the range asked for if
  the file ends inside it. Loop and crossfade are
  atomics read at the end of each pass, so switching takes effect ~0.25 s ahead of what's heard.
  The fast block copy still runs while a join is held: it stops at the join.
- **Bit-exact:** when the source rate equals the device rate and the volume is exactly 0 dB,
  output samples equal the decoded samples (`bit_exact_playback_and_end` test). Steady playback
  at full gain with no marker queued is a block copy out of the ring; anything else (markers,
  fades, pause, underrun) goes frame by frame. The ring's fill level is read *before* the
  markers are peeked, so a marker pushed meanwhile can never fall inside a copied block.
- **Volume:** −∞ to +24 dB, 30 ms one-pole glide toward the target (`VOL_GLIDE`: a fader
  dragged one value per frame flows instead of stepping). Soft clip (knee at −1 dBFS, never
  above 1.0) or hard clip, applied only when gain > 1.0.
- **Range playback:** stops sample-accurately at the end with a 5 ms fade-out. A seek with
  `keep_range` (a click inside the waveform selection, `Player::play_range_from`) keeps the
  range's end and loop start; any other seek leaves range playback.
- **Device loss:** the cpal error callback only sets `dead`. `Player::poll` (in `App::logic`)
  opens the output again (`Player::reopen`) and replays the current sound from where it was,
  at most once a second. A selection being auditioned is loaded as that selection and then
  moved to where it was (`Player::resume`), so its loop still goes back to its start.
  Which errors count is `player::fatal`: all but a late buffer and a refused real-time
  priority, and on an iPhone all but those and a change of route. cpal 0.18.2 reports a route
  change there as `StreamInvalidated` "Audio route changed" although the audio unit plays on
  (another app took the microphone, as a dictation keyboard does while it turns our sound
  down). Opening the output again for it cut the sound, loaded it again and asked the session
  for its buffer size once more under that app. A reset of the media services has the same
  kind and other words, so the rule reads cpal's words; a test fails when cpal's version
  changes, to have them read again. Seen on a phone on 2026-12-26 (under "iPhone proof",
  "Another app takes the audio").
- **An output the system stopped:** when another app takes an iPhone's audio session whole
  (an interruption, not a turning down), cpal stops the audio unit and reports nothing, and
  starts it again only on the system's word that playback may resume. Without that word (an
  interruption that is not given back) the stream is alive and silent, and the player can't
  tell: a sound asked for says Playing with a still playhead. `Player::wake_output` starts the stream we hold (cpal's `Stream::play`; a
  running one is left alone, a missing one is the next play's to open). The phone app calls
  it after an interruption, before a play, a resume or a seek, once its session is active
  again. It is not part of `play`: only the app knows the session's state, and the desktop's
  play path stays as it was. If the stream won't start the error is returned and nothing is
  opened again, since an open would take the session back from the app that has it. Seen on
  a phone on 2026-12-26 after interruptions that ended with the word to resume (same place);
  one that is not given back has not been seen.
- **An output at rest:** [Liam, 2026-12-26, to the Mac session: "It should let go of audio
  when it isn't playing anything."] On an iPhone a running audio unit holds the app's audio
  session, playing or silent, and another app that wants the microphone waits for it: a
  dictation keyboard listened 1.03 to 1.30 s after it was asked with Totems' session active,
  0.20 to 0.23 s without (the phone app's log against his recordings). `Player::rest_output`
  stops the stream we hold (cpal's `Stream::pause`) and keeps it; `wake_output` starts it
  again. It refuses while a sound plays or is about to. **At rest nothing is opened or
  started but by the wake**: not by `poll` (headphones that drop out reach a paused stream as
  an error too), not by a play or a seek (`set_device` does open; the phone never calls it).
  An open starts a unit, and at rest the session is
  another app's: iOS may refuse the start, or the unit takes the session back. A sound asked
  for meanwhile says Playing with a still playhead, also with a dead output or none
  (`Player::has_output`), and the decoder is told nothing while there is none
  (`Player::tell`). The phone app rests when nothing has played for a few seconds and wakes
  before anything it starts. The desktop never rests: its stream runs from start to exit and
  plays silence, so that a sound starts with no wait (the no-handshake switch above is
  untouched). **At rest from the start** (`Player::start_resting`, for the phone app;
  `Player::start` and the desktop are as they were): no output is opened at launch, where a
  started unit stopped another app's music. **What the wake opens** (`Player::stale`): an
  output if there is none, a new one if the held one died, or if one opened now would have
  another rate or channel count. On iOS a change of route is no dead stream
  (`player::fatal`), so an output opened in the shape another app had the route in (a
  headset in a call is mono at a low rate) would otherwise be kept until a restart. The sound
  asked for, or paused, goes on from its spot. The open blocks the wake (20 to 50 ms on
  Windows). A wake that finds no device fails, says why in `Player::device_error`, and leaves
  the player at rest for the next one. Tested on a real output on Windows; on a phone it is
  the Mac session's to see.
- **At start-up** the output opens on a thread of its own (`Player::start`), so the first frame
  doesn't wait for it. `Player::poll` takes it in; a sound asked for sooner waits for it
  (`ensure_output`), and no second open starts meanwhile (`finish_opening`).
- **Output device:** Playback › Output. `Config::output_device` is None (the system default)
  or an `OutDevice` (cpal's `DeviceId` as a string, which is the same from run to run, plus
  the name to show when it's unplugged). `build_output` opens the chosen device, or the
  default when none is chosen or the chosen one is missing or won't open
  (`Player::on_fallback`; the choice is kept). **Following the default:** cpal reports
  `StreamInvalidated` on a default-device stream when the Windows default changes, which sets
  `dead`, so `poll` reopens on the new default. A stream on a chosen device gets no such
  report and stays put. `Player::set_device` reopens and resumes like `poll`. The device list
  (`player::output_devices`) is read on the UI thread once each time the submenu opens, never
  per frame: 9 ms for 12 devices; opening a device takes 23–52 ms, once per change. Nothing
  here runs in the audio callback. A chosen device that was missing is returned to when the
  submenu opens and lists it again, at the next start, or when the stream next reopens.
- **Output format and channels:** the device opens (WASAPI shared mode on Windows) in its
  default config: the device's own sample rate, sample format and channel count, with a
  ~10 ms fixed buffer where allowed.
  `dsp::map_channels`: equal channel counts pass through untouched; anything else becomes a
  left/right pair on channels 0 and 1 (mono copied to both at full level, 5.1 and other
  layouts folded down) with every other device channel silent. Mono used to be copied to
  every channel, so a 7.1 device played it from all eight speakers.
- **Resampler:** Kaiser β = 9, 24 zero crossings, cutoff 0.94 × the lower Nyquist. Rate pairs
  whose exact polyphase table needs ≤ 1024 phases (every common pair: 44.1→48 kHz has 160) use
  it directly; others interpolate linearly between 512 phases. Kernels are built once per rate
  pair and cached; the decoder prebuilds 44.1/48/88.2/96 kHz → device rate when the output
  opens, so no Load pays for a table. History is kept per channel and the dot product is
  vectorised (AVX2 when the CPU has it).

- **What plays next** is decided in `App::logic`, not in `App::ui`: eframe calls `logic` before
  every frame, and alone while the window is minimised (no frame is drawn then), but only if a
  repaint was asked for. So `logic` asks for the next one itself while a sound plays.
  `Player::played_nothing` tells a file with no audio in it from one that played: twenty in a
  row that fail or play nothing stop Autoplay Next, also with Loop Playlist on. Nothing moves on
  while the waveform is being dragged. After the playing file is taken out of its playlist, the
  files that followed it are remembered by path (`FOLLOWERS`): rows move. The pick itself is in
  the core (`playlist::next_row`, `shuffled_row`), where the phone (`ios/ffi`) takes it from too. Delete with several
  rows selected takes them all out in one pass per playlist (`Playlist::remove_all`, undone by
  `put_back`: one save, one undo step); a drag from a selected row carries them all (`MAX_DRAG`).
- **A drag in a playlist's own order moves the rows** (`src/app/reorder.rs`; [Liam 2026-12-27],
  from the phone). The list is drawn as it would be if they were let go now (`Lift::row_at`), and
  the rows between slide there in 0.1 s, under the lifted ones (`Lift::slide`). Nothing is
  edited before the drop (`Playlist::move_beside`; `move_back` for Ctrl+Z). Over another
  program's window (`WindowFromPoint`) the drag becomes the drag-out of the files that a drag in
  any other list is at once. What is lifted is the selection, so new results under the pointer
  carry it along (`Multi::remap`); another selection, Esc or a lost focus ends the drag. It begins
  6 points from the press (`Slip`): egui starts one as soon as the pointer is off its row, and
  clicks near an edge swapped two rows. Alt or the Windows key hands the files over at once: only
  the window in front can start a drag that goes on through Alt+Tab. After a
  drop the rows stand in the new order in the same frame, and answers to searches from before it
  are ignored (`got_gen = sent_gen`), or the old order would flash by. Autoplay Next waits for
  the drop. Each row's place comes with the results (`Found::places`).

## Phone Sync

The same tree as an export, over the home network: Totems on the PC answers paired phones, and a
phone makes itself match. **[Liam 2026-12-26] "The PC should be the master hub. Everything should
be directed from there so that it's easy to maintain sync."** What goes to a phone (the ticked
playlists, shared with Export for Phone) and which phones are paired is chosen on the PC; the
phone has no choices of its own. The code is in `core/src/sync/`; the phone's screens and its
transport (URLSession) are in `ios/`.

His three decisions (2026-12-26), each a test in `sync/phone.rs`:

- **Only what sync itself wrote is ever removed from a phone.** `phone::Kept` is that list: a
  text file of the app's own, a line added as each file is placed (before the rename, so a crash
  can't leave a file no sync ever removes). A file that was on the phone already (cable, the
  Files app) is never put in it, even when the PC offers the same file. One exception: a
  playlist by the name of one of the PC's is that playlist, whoever made it, and is left as one
  file (`found`, below). The sounds it named stay.
- **The PC's playlists win**, and the phone says so before it runs (`Todo::replaced`,
  `dropped_changed`). A playlist made on the phone is never touched, unless the PC has one of
  its name: then the PC's wins, as above. Nothing goes from the phone to the PC. `Todo::nothing` is true only when a sync would change no file, no playlist and
  nothing in `Kept` (the phone's Sync button goes by it): a playlist whose order alone changed
  on the PC is in `Todo::written`.
- **But a playlist's order is the phone's to change** (`phone::fate`).
  **[Liam 2026-12-26]** "This is the only thing the phone can change about the sync between the
  devices." He asked for a drag on the phone that puts a playlist in his own order; before this
  rule the next sync put the PC's order back, whatever the PC had done.
  - A playlist that is as sync left it follows the PC, order and all, as before.
  - One the phone has put in another order keeps it. The files the PC took out go; the ones it
    added come at the end, in the PC's order. The PC putting its own list in another order
    changes nothing on the phone, and nothing is written (`Todo::nothing` stays true).
  - Which files are in it stays the PC's to say: a file put in on the phone comes out, one
    taken out comes back, at the end, and so does a playlist deleted there (with the Files app).
    Those are what `Todo::replaced` names, with a playlist that is several files (below); a
    change of order alone never is.
  - Put back in the PC's order by hand, it follows the PC again (`Todo::adopted`, if the PC's
    order had changed meanwhile).
  - The PC taking its tick away takes the playlist off the phone, in whatever order it was
    (`dropped_changed` names it first).
  - Nothing goes to the PC for this: its window can't show the phone's order, and the two can
    differ for good. That is the price of "nothing goes from the phone to the PC".
  - How it is told: `Kept` holds, for each of the PC's playlists, the PC's list at the last
    sync (lines `b <count>` and `m <place>` after the playlist's `p` line). A playlist's file
    naming those files in that order is "as sync left it". A file that comes or goes is the
    PC's change if that list says so, else the phone's. A `Kept` written before 2026-12-26 has
    fingerprints alone: the order is kept all the same, and until the first sync writes the
    lists down, any file that comes or goes is named as replaced.
  - Limits: a file named twice keeps both lines only while the PC names it twice. Where a sync is
    killed as `finish` writes the playlists (milliseconds) and the PC then changes one of them,
    what the first sync wrote in it is taken for a change made on the phone, and named.
- Synced sounds are left out of the phone's iCloud backup, playlists stay in it (`ios/`).

The protocol, version 1 (**change neither side alone**; `sync/round_trip_tests.rs` runs both
over a socket):

- HTTP/1.1 on IPv4, port 47816 (`sync::PORT`; a free one if that is taken), connections kept
  open. Every request but the first two (`hello`, `pair`) is sealed.
- **Sealed** (`sync/key.rs`): the phone sends `X-Totems-Auth: <nonce> <mac>`. The nonce is 32
  characters 0-9a-f, new for every request; a mac is HMAC-SHA256 as 64 characters 0-9a-f, and
  its key is the token's 64 characters as they are. Its text is five lines, each ended by a
  line feed, and then the body as sent:

  ```
  totems request 1
  <METHOD>
  <ADDRESS>
  <PATH>
  <nonce>
  ```

  ADDRESS is the PC's IPv4 address as the phone dialled it: no port, never a name. PATH is
  without the query. The PC takes the address its end of the connection has, so a request made
  for another machine is no use at the PC.
- Every answer to a sealed request carries `X-Totems-Proof: <mac>` over `totems answer 1`, the
  request's nonce and the status, as lines again, and then the body (nothing for 204 and 304; for
  a HEAD, the body a GET would bring). Three carry none: a file's bytes (200 and 206 of
  `/v1/file`), the 403 below, and the answer to a request the PC can't read at all (400, 411,
  413, 431). **A phone uses nothing that isn't proven, and no answer makes it forget its PC.**
- 403 without a proof: the seal is no paired phone's. 401 **without** `WWW-Authenticate` (which
  would start iOS's own sign-in): no seal. A 401 to a seal is a Totems from before there were
  any.
- For example, with the token `000102…1e1f` (32 bytes), the nonce `0123456789abcdef` twice and
  the PC at 192.168.1.20: `GET /v1/manifest` has the mac `c0239935…13cb02`, and an empty 503 the
  proof `a8c6b9d7…7b102c2a`. All seven, whole: `key::tests::the_worked_example`.
- The phone app of before 2026-12-27 sends the token itself (`Authorization: Bearer <token>`)
  and is still served, without a proof. To be deleted (`Shared::auth`) once Liam's phone has the
  new app and has synced; what isn't sealed then gets 403, since the old app forgets its PC on a
  401.
- `GET /v1/hello` → `{"v":1,"name":"<PC>","id":"<this copy of Totems>"}`.
- `POST /v1/pair` `{"code":"418207","name":"iPhone","device":"<the phone's id for its app>"}` →
  `{"token":…,"name":…,"id":…}`, or 403. Pairing the same `device` again replaces its line.
- `GET /v1/manifest` → every file of the ticked playlists once (`id`, `rel`, `size`, `mtime` in
  whole seconds UTC) and the playlists as lists of ids. An `ETag`; `If-None-Match` → 304, so a
  phone that asks often costs nothing. `id` is FNV-1a 64 of `rel`: the same in every manifest.
  503 with `Retry-After: 2` while the PC does not know its playlists (below); `/v1/file` says
  the same then. A phone plans nothing from a 503: it asks again, or says the PC isn't ready.
- `GET /v1/file/<id>` → the bytes: `Content-Length` always, `Accept-Ranges`, an `ETag`
  (`"<size>-<mtime>"`, of the file as it is now), `Range` and `If-Range` (a download that broke
  off carries on, or starts over if the file changed), 416 past the end.
- `POST /v1/report` `{"state":"start"|"done"|"stopped",…}`: where the phone's sync is, for the
  PC's window. A phone that says nothing for 15 s has stopped (iOS suspends without a word).

What must stay true:

- **Read-only, and only what is on offer.** A request never names a path: a file is looked up
  by id in the manifest's own table (`Built::src`). A playlist un-ticked on the PC is no longer
  sent from that moment (`Server::set_playlists` starts a new manifest).
- **A file the PC can't read now is marked `missing`, not left out** (a drive that is unplugged,
  a NAS that is off): the phone keeps its copy and the playlist line. Left out, an unplugged
  drive would empty the phone at its next sync.
- **No manifest from a PC that doesn't know its playlists** (`Offer::Unknown`, the server's
  state from its start; `Server::set_unknown`). `App::pump_sync` hands the playlists over only
  once they have been read (`PlRead::Done`), and takes them back when the folder is changed.
  Until then, and for as long as the folder can't be read (it is on a drive that is
  unplugged), there are no playlists in memory, and an empty manifest is the PC's word that
  nothing is ticked: the phone would show every synced file as one to remove, and a tap on
  Sync would remove them. Found by reading on 2026-12-26 (the Mac session's sweep); before,
  the server answered with an empty manifest from its first moment. One ticked playlist whose
  file can't be read (`App::pl_lost`: a sync client has it open, or a save to it was refused
  and it isn't read again yet) holds the offer back the same way, since a manifest without it
  says it was un-ticked; the folder is looked in again every second (`LOOK_AGAIN`) until it can be read or its
  tick is cleared, also while the window is minimised (`App::logic`). The window names the file
  where it counts the others, and has a row for it, with no number, to clear the tick by; the app
  itself has no such playlist, and without the row nothing but the file ended it. A folder that is not
  there, on a drive that is, has no playlists and is an empty manifest, as it should be.
- **A place the PC names is a place in the phone's tree, or it is refused** (`phone::parts`,
  `name_ok`): no `..`, nothing in `Playlists`, and no control character. A line end in a name
  wrote a second line into the list of what sync wrote (`Kept`), and the next sync removes what
  that list names: a PC that meant harm could have named any file in the app's folders. The
  list is also read with the same rule, so a damaged or forged one removes nothing outside the
  tree, and a playlist's list with such a line is no list. The sizes in a manifest are added
  up without wrapping.
- **Pairing can't be guessed.** Six digits, shown only while the PC's window asks for them, good
  once; five wrong ones close pairing until Pair… is pressed again (not a new code each time:
  every guess at a fresh code is as good as the last). The token is 32 random bytes from the
  system.
- **Home networks only:** a peer whose address is not private, link-local or loopback is not
  answered. The token is kept as it is in the settings: whoever can read those can read the
  sounds.
- **Both sides prove that they hold the token, and neither sends it** (2026-12-27, the PC's half
  and the phone's). Any machine on the network can answer in the PC's place: at its last
  address while the PC is off, or under its id, which is announced. It was sent the token by
  every phone that asked it, and a tap on Sync then did to the phone's synced files whatever
  that machine said. Now it can prove nothing, so the phone takes nothing from it, and what it
  is sent is good for that one request at that one address. The seal alone decides: one that
  doesn't fit is refused also beside a good Bearer token. A phone in the settings whose token
  is gone or cut (under 32 characters) is nobody's, since everybody has the empty key.
- **What that does not cover:**
  - Pairing: the code and the new token cross the network once as they are. Only a
    password-authenticated exchange or TLS would change it.
  - Listening in: names and sounds are sent as they are.
  - A file's bytes: a machine that takes over the traffic to the PC's own address (the router)
    can swap them at the same length, and no later sync notices. A mac after the last byte,
    checked before `place`, would close it.
  - A request sent again to the PC by whoever saw it: no list of nonces is kept. It reads the
    list as it then is, or that file, or makes the window's progress wrong.
  - `Range`, `If-Range`, `If-None-Match`, `ETag` and `Content-Range`: the phone uses none of
    them. Before it does, they go into the answer's text (`totems answer 2`).
  - Being kept from syncing: a machine in the way can drop answers or say 403 or 401. The
    phone then offers to pair, but forgets nothing, and is back when the PC proves itself.
  - A token overheard before the seals: good until that phone is paired afresh.
  - A network that changes the PC's address on the way (port forwarding, a virtual machine
    behind NAT): every request gets 403 there.
- **The phone's order is remove, fetch, playlists** (`phone::Sync`: `plan`, `clear`, `place`,
  `finish`). Removing first frees the space, and on a disk that ignores case a folder the PC now
  spells another way can't take its new file with it; a file whose place changed by case alone
  is moved, not fetched again. Playlists come last and name only files that are there, also
  after a sync that was stopped.
- **A sync undoes nothing on the phone that the plan didn't name.** The phone stays in use while
  one runs, so `finish` reads each playlist again: one changed since the plan, in a way this sync
  would undo, stays as it is (`Sync::leave`), and the next plan names it (`replaced`,
  `dropped_changed`). A file whose folder the PC respelled is the same file in a playlist,
  however its line spells it (`phone::Places`; an Undo on the phone puts an old line back). Taken
  for two, one taken out on the phone came back unsaid.
  `phone_model_tests.rs` holds this against random histories of a PC and a phone, the phone
  edited at any moment of a sync; `SYNC_MODEL_SEEDS=1500` tries 3,000 of them (2.5 minutes in a
  debug build).
- **The phone's files of one name are one playlist, the PC's if it has one of that name**
  (`phone::found`, by `playlist::name_key`: `Kicks.m3u8` or `Kicks.m3u` for the PC's `kicks`). The
  plan reads the one the app shows. `finish` gives it the PC's spelling and removes the others,
  which the plan has named (`replaced`); one that has come since stays till the next. So a
  playlist the PC renames from `kicks` to `Kicks` keeps the order it was given on the phone: it
  was taken for a new one.
- **A moved file is listed before it is moved** (`Sync::clear`), like a fetched one before it is
  there (`place`): a sync killed in between leaves no file that no later sync removes.
- Limit: accents. A folder whose name the PC has in the other Unicode form by now (composed or
  decomposed: `é` as one character or two) is another folder here and the same one to an
  iPhone's disk. The sync that sees it first removes its files, and the next one fetches them.
  Read in the code by the Mac session (2026-12-27), not seen.
- **`place` refuses a file that isn't the size the manifest says** (changed on the PC meanwhile,
  or cut short): it is fetched again next time.
- **Nothing on the UI thread.** `App::pump_sync` looks at one setting a frame while Phone Sync
  is off; on, it compares three values and hands the playlists over as the `Arc` they are in.
  Placing the files (`manifest::serve`) and the stat of each (`manifest::build`) happen on the
  connection's thread, at most every 10 s for a phone that keeps asking.
- **Stopping never hangs:** `Server::stop` wakes the listener with a connection of its own, shuts
  every open connection, and joins only a thread it woke.

The window (File › Phone Sync…, `src/app/sync_ui.rs`): the playlists' ticks are Export for
Phone's (`Config::export_off`); the Phone Sync tick is `Config::sync_on`, and `pump_sync` starts
and stops the server by it (`0.0.0.0:47816`; Windows asks about the firewall the first time).

- **A code is good only while the window shows it.** With nobody paired the window asks for one
  by itself; otherwise Pair… does. Closing the window takes it back (`pump_sync`), and so does
  a phone that pairs.
- × beside a phone unpairs it: its next request gets 403 (the app of before the seals: 401,
  and forgets the PC). The settings follow the server
  (`Server::changed`), never the other way round while it runs.
- What the ticks come to ("15 files  ·  518 MB") is counted by an `export` thread
  (`export::spawn_plan`), as in the export window; nothing is counted while Phone Sync is off.
- A copy started by the preview driver (`TOTEMS_PREVIEW`, see "Saved settings") listens on
  `127.0.0.1` only and is not announced: Windows asks about each program that listens to the
  network, and a test must not put that in front of Liam.

Finding the PC: `src/advert.rs` announces `_totems._tcp` through Windows' own DNS-SD
(`DnsServiceRegister`: asked in 85 µs, done by Windows about 0.8 s later, taken back by Windows
when Totems ends), with `v`, `name` and `id` as its text. Seen from another machine on
2026-12-26: a Mac's `dns-sd -B` and `-L` showed the instance, its port and text, and the phone
app's own browser (in the simulator) found it. The server works without it: the window shows
the address for a phone to be given by hand.

To try a phone's side without the desktop app:
`cargo run --release -p totems-core --example sync_serve -- <an exported folder>`.

Checked on 2026-12-26: every state of the window in the preview copy, with a pretend phone on
the same PC (paired with the code read off the window, 219 MB fetched, a report of the end,
five wrong codes, ×); the phone app in the simulator, and then on a real iPhone over Wi-Fi by
Liam's hand, against `sync_serve` on a Mac (the Mac session's report: found by Bonjour, paired
by code, `Authorization: Bearer` through URLSession, 5 files of 81,655,718 bytes within 6 s of
pairing; see "iPhone proof").

The first sync of a real iPhone with the desktop app, 2026-12-26 12:29–12:35, on Liam's PC
(the build of `79c0af9`) over Wi-Fi, as seen from the PC: he ticked Phone Sync and allowed it
in the Windows Firewall for private and public networks (the rule: inbound, allow, both); the
app listened on 0.0.0.0:47816 and answered `/v1/hello`; the Mac saw the announcement; the
phone's first connection came in 4 minutes later, it paired with the code off the window at
the first try (the settings held "iPhone" 38 s after), and on Sync it opened five connections
for about 8 s and reported 15 files of 542,366,313 bytes. Liam played one of them on the
phone. The desktop app writes no log: single
requests weren't seen, only connections and what the phone reported. His PC's network is set
to Public: an answer to the firewall's question that covers private networks alone leaves the
port shut to the phone. Not checked yet: a later sync that has something to move, remove or
write again; × against a real phone; a transfer that breaks half-way.

## Export for Phone

File › Export for Phone… copies the ticked playlists' files into one folder `X`, which becomes
the contents of the phone app's Documents folder, by cable. Phone Sync (above) writes the same
tree over the network.
**[Liam 2026-12-25]** The PC does the path mapping; the phone reads the tree as it is.

- **The format:** `X\Playlists\Mix.m3u8`, and `X\F\Samples\Kicks\a.wav` for
  `F:\Samples\Kicks\a.wav` (the drive letter, upper case, as a folder). The playlist's line for
  it is `../F/Samples/Kicks/a.wav`: forward slashes, `#EXTM3U` first, CRLF, UTF-8 with no mark
  (`playlist::to_m3u_relative`). The phone's test of this format is in `ios/`: **change neither
  side alone.**
- **Network files** go under `X\UNC\server\share\…` (Liam raised no objection, 2026-12-25):
  `\\F\share\a.wav` and `F:\share\a.wav` would otherwise land in one place, and the mapping
  could not be turned round. No drive is called UNC.
- **Each file once**, however many playlists name it or in what spelling (`playlist::key`). Each
  folder is made in the spelling it was first seen with: Windows takes `Kicks` and `kicks` for
  one folder, the phone doesn't.
- **A second export is quick:** a file already there with the same size and a date within 2 s
  (what FAT and exFAT keep) is not copied again. Nothing is ever removed from `X`: files and
  playlists of an earlier export stay.
- **A copy is written under another name** (`.totems-part`) and renamed, with the source's date:
  one that was stopped or failed never looks like the file.
- **Missing files** (and paths with no place in the tree) are counted and left out of the
  exported playlist, as a `pl:` search counts them. A file that can't be copied is counted and
  left out too; the rest goes on. Stopped, no playlist is written.
- **Totems' own playlists are never written over:** an export folder whose `Playlists` is the
  folder Totems keeps its playlists in is refused (`export::clashes`). Those keep full paths.
- The size is counted before anything is copied (one stat a file, off the UI thread): `X` is a
  second copy on the PC, and the phone holds a third.
- Checked on a Mac and in the iPhone simulator (2026-12-26): a tree written by `export::run`
  (5 files, 82 MB, a WAV named with a backtick, an MP3, a network path, a file named twice) is
  listed and plays in the phone app, its playlist in order (`testAnExportFromThePC`,
  `the_pcs_export_is_read_as_it_is_written`). `export::plan` only runs on Windows.
- Not checked by anyone: how the tree gets from `X` into the phone app's Documents on Windows
  (Apple Devices or iTunes file sharing), and paths too long for those tools.

## Region export invariants

- The output is sample-exact and keeps the source's rate and channel count.
  16/24-bit sources round-trip bit-exactly; float sources stay float; lossy sources become
  24-bit. `WAVE_FORMAT_EXTENSIBLE` is used for more than 2 channels or more than 16 bits, with the
  source's speakers (`Info::speakers`) if it names any. A failed export leaves no file.
- Files go to `%LOCALAPPDATA%\Totems\Regions\<hash>\`. They're deleted on exit and at the
  next launch, with a 2-minute grace period. Files held open are skipped and retried.

## Spectrum analyser

View › Spectrum. The drawing is `src/spectrum.rs`; what it draws (`Spectrum::step`: the analysis, the motion, when it listens) is `core/src/spectrum.rs`, with no UI in it, so the phone draws from the same numbers; the tap is `core/src/tap.rs`. No thread: the audio callback leaves a copy of its output in
the tap, and the UI thread analyses the newest 170 ms of it while it draws: once a frame, if there
has been new audio since the last one.

- **Off costs nothing**, and off is the default. There is no `Spectrum` object. A callback does
  one relaxed load; a UI frame makes one comparison (`App::ui`), finds twice that there's no
  analyser (`table`, `section_ui`) and looks for one more shortcut. No ring, no repaint, and the
  Japanese font isn't read (`fonts::KANA`). Once it has been on, the ring's 512 KB and the font
  stay until Totems exits.
- **The tap only listens.** `Tap::write` is the last step of `render`: it reads the finished
  buffer, after volume and clip, and changes nothing in it (`the_spectrum_tap_changes_nothing`:
  the same output to the bit). On, it is one relaxed store a frame into a ring of 65,536 frames,
  then one release store of the count. The UI thread allocates and wipes the ring before it sets the
  flag (release; the callback's matching acquire fence is on the "on" path only).
  The callback never allocates, locks, waits for the reader or wakes it.
- **The reader** copies out the newest `fft_len` frames, at most half the ring. To overwrite what
  it's reading, the callback would have to write the other half (0.17 s even at 192 kHz) during a
  copy of some 10 µs; the worst that could come of it is one wrong picture.
- **One tap for good:** it lives in `Shared`, which `Player` makes once. Another output device or a
  reconnect gets a new stream and `Renderer` on the same `Shared`, so the tap stays on.
- **After the end** (`State::Ended`) it listens on until the sound has died away, then not again
  until another sound (`Current::generation`) or state. The callback reports the end before it
  hands over the last block, so silence counts only once the tap has moved on since.
- **Repaints only while something moves:** `Spectrum::show` returns true while a sound plays or
  the curve, the peak line or a trace is still falling (about 2 s at most), and only then is the
  next frame asked for, 12 ms on. Paused or stopped, it comes to rest at zero repaints. Minimised,
  no frame is drawn, so it does no work; only `App::logic` runs, for the player (and for a
  playlist file that Phone Sync waits for).
- **A sample that is no number** (NaN or infinite, from a broken float file) is read as 0 by
  `Tap::latest`, on the UI thread. One in an FFT makes all of it NaN: the curve fell to nothing
  for 170 ms.
- **Rows end where it starts** (`above` in `table`, from `spectrum::rows_above`): the table is
  that much shorter, on a whole row. Nothing is laid out behind the analyser, no click or wheel
  can reach a row there, and every row scrolls into view.

## Covers in files (`core/src/artwork.rs`)

symphonia 0.6.1 reads every picture it meets while it opens a file, and keeps it for as long as
the file is open. `MetadataOptions::limit_visual_bytes` is declared and never looked at (its
readers say "TODO: Apply a limit"), so the 0 that `decode::probe` sets does nothing. A cover of
6.5 MB made an open take 2.4–3.9 ms instead of 0.1–0.25 ms and held 6.6 MB: paid by the player,
by the waveform and by the header probe of every visible row.

- **A cover is not read with the audio.** `Source::open_with` asks `artwork::walk` where the
  pictures are and opens the file through `Window` with them out of sight: from behind the ID3v2
  tags at the start if one of them holds a picture, with a FLAC picture block's type patched to
  padding, and with an MP4's `covr` atom renamed to a name symphonia doesn't know (`xpic`; "free"
  it would read as a tag). symphonia passes over those two with a seek when they are over 128 KB,
  twice its buffer. If the file doesn't open that way, it is opened as it is.
- **Only where a picture can be:** the walk runs for the extensions in `artwork::may_hold` (MP3,
  AAC, FLAC and the MP4 kinds). Any other file is opened exactly as before, without a read more.
  For those extensions it costs one read of 4 KB, and one more past each picture.
- **Nothing else changes.** The same `Info` and the same samples, from the start and after a
  seek, as with the cover read: `a_file_plays_the_same_with_its_cover_out_of_sight` (ffmpeg's
  FLAC, MP3 with ID3v2.3 and with 2.4, M4A). Totems reads no tags, so a tag left out isn't missed.
- **`decode::artwork(path)`** gives the front cover if the file says which picture is one, else
  its first picture, as stored, with its kind told from the bytes (JPEG, PNG, GIF, WebP or BMP;
  anything else is None) and 32 MiB at most. It reads the picture from its place, without
  symphonia. It reads the file, so it isn't for a UI thread.
- **Left to symphonia**, which reads them with the file as before and is asked by `artwork`: a
  picture in Ogg or Opus (it is inside a comment packet), a Matroska attachment, an APE tag, and
  an ID3v2 tag that is unsynchronised as a whole. An APIC frame that is compressed, encrypted or
  unsynchronised is hidden from the open and read by symphonia for `artwork`.
- **A file can lie.** Every size is checked against the file and against what it is in, every
  list ends after 4,096 entries, and nothing is allocated from a claimed size but the picture
  itself, under its cap. `a_broken_file_does_no_harm` cuts five files at every length and sets
  each of their bytes to five values.
- Not checked: a network drive; an MP3 with a cover and no Xing header (symphonia guesses its
  length from the bytes it is given, which now leave the tag out).
- **On the desktop** (View › Album Artwork, `src/app/art_ui.rs`) [Liam 2026-12-27: "I want all
  those features from the iOS version"] the picture stands where the analyser would, one or the
  other, whole and in its own proportions. The `artwork` thread reads, decodes and shrinks it
  (Lanczos) to exactly the pixels it is drawn on; the UI thread only draws the texture. It is
  asked for once the sound has loaded, so it never delays a keypress; the last file's picture
  stays up to 0.25 s while the next is read; a cover that is the last one again (by its bytes) is
  not decoded twice. A picture that would take more than 256 MB, or is damaged, is none; a file
  that could not be read is tried again after 1, 2, 4 … 32 s.

## Performance budgets (measured; don't regress without a reason)

Measured on 4 cores in Linux CI; Windows desktops are typically faster. Rows marked
"(was …)" were re-measured on 2026-11-21 on a 32-core Windows desktop, before and after.

| Operation | Budget | How to measure |
|---|---|---|
| Search, 1M files, typical query | ≤ 5 ms | `cargo test --release bench_1m -- --ignored --nocapture` |
| Search, 1M files, regex worst case | ≤ 40 ms | same |
| Re-sort 1M results by size | ≤ 25 ms | same |
| Search for a path or folder, 1M files in 20k folders | ≈ 1.1–1.4 ms (`\Libraries\Vendor7\`; was 2.6 ms: every file's path built and searched) | same |
| Most of 1M files, by Date (`size:>1mb`, 979k found) | ≈ 6–9 ms (was 12–14 ms: a sort) | same; where placing by rank beats sorting (60 % of the index up, break-even from 50 %): `bench_scatter` |
| Every file by Size or Path | ≈ 1.5 ms for 1M, 3.7 ms for 2.3M (was 28 ms: a sort) | same (`"" Size`); 2.3M: `bench_search_during_scan` |
| Wildcard search (`*_123.wav`) | ≈ 0.2 ms for 1M, 0.9 ms for 2.3M (was 7.1 ms: every name matched) | same |
| Folder switched off, 1M files | ≈ 42 ms (one folder) · ≈ 30 ms (the whole root); no scan | `cargo test --release bench_folder_off -- --ignored --nocapture` |
| `pl:` search, 10k-file playlist over 1M files | ≈ 0.7 ms (6.9 ms before the lookups ran in parallel) | same |
| 80 quoted paths over 1M files | ≈ 0.1 ms; ≈ 1.4 ms when one is a folder of 20k files | same |
| Keeping a selection across new results, 1M rows | ≈ 0.8 ms (21 selected), ≈ 2 ms (all selected, re-sort), ≈ 14 ms (all selected, rescan) | `cargo test --release bench_selection -- --ignored --nocapture` |
| Cache load, 1M files | ≈ 30 ms (streamed column by column; peak memory ≈ the index, not file + index) | same |
| Index build, 1M files (background) | ≈ 0.53 s (one lower-case buffer, exact-size columns; inputs freed before ranking) | same |
| Live update, 1M files, one file deleted | ≈ 40 ms (was 300 ms) | `cargo test --release bench_apply_changes -- --ignored --nocapture` |
| Live update, 1M files, folder with 20k subfolders deleted / case-renamed | ≈ 5 ms (one event) · ≈ 0.4 s (20k events, was 1.7 s) · ≈ 23 ms (case-only rename) | `cargo test --release bench_live_delete_20k_subfolders -- --ignored --nocapture` |
| Look at a folder of 2,000 files, 1M index | ≈ 3 ms (nothing changed) · ≈ 64 ms (one file gone, new index included), after the 150 ms wait | `cargo test --release bench_look -- --ignored --nocapture` |
| Live update, 5k files copied in, 250k index | ≈ 30 ms (was 200 ms: a stat per file; metadata now comes from one listing per folder) | `cargo test --release bench_apply_copy -- --ignored --nocapture` |
| Scan 200k files / 32k dirs (warm) | ≈ 100 ms | `TOTEMS_SCAN=/ cargo test --release scan_root -- --ignored --nocapture` |
| Scan 79k audio files / 3.3k dirs (warm, Windows, SATA SSD) | ≈ 17 ms (was 45 ms with jwalk + re-list) | `TOTEMS_SCAN='F:\Samples' cargo test --release scan_root -- --ignored --nocapture` |
| Open to first decoded audio | ≤ 3 ms (real files, warm: WAV 0.07 ms, FLAC 0.2 ms, MP3 0.09 ms median) | `TOTEMS_AUDIO_LIST=files.txt cargo test --release bench_open_first -- --ignored --nocapture` |
| Open of a file with a cover inside (a 6.5 MB JPEG) | as without one: FLAC 0.14–0.20 ms, MP3 0.08–0.12, M4A 0.32 (with the cover read, as before 2026-12-26: 3.6–4.3, 4.6–6.1 and 3.0–4.2 ms, and 6.6 MB held while the file is open). `decode::artwork` gives that cover in 1.7–3.1 ms, and says there is none in 0.12–0.19 ms. Ryzen 9 5950X, files in the temp folder, 2026-12-26 | `cargo test --release bench_cover -- --ignored --nocapture` (needs ffmpeg) |
| Keypress to sound | 1 device buffer (~10 ms); never a gap after a switch, rendered in real time | `switching_is_click_free_and_immediate`, `a_switch_never_starves_the_new_sound`, `rapid_switching_never_clicks` |
| Seek to first audio, warm | WAV 0.01 ms, FLAC 0.07–0.12 ms, MP3 median 0.34 ms (0.05 with symphonia's own lead-in, too short to be right), 95 % below 0.9 ms; WebM / MKA 0.3–5 ms; one-hour files: MP3 0.3–4.5 ms, with no Xing header up to 7.6 ms, ADPCM up to 38 ms | `TOTEMS_AUDIO_LIST=files.txt cargo test --release bench_seek -- --ignored --nocapture` (also checks the samples) |
| Zoomed waveform, long files, up to ≈ 35 times | no close-up needed (was 28–326 ms of decoding for each new view); the UI's share of a frame is the same at 2.5 times and up to 20 µs more at 5. With the loudness drawn too (2026-12-27): a whole frame of a one-row list 75–87 µs before, 90–122 after. The new look (same day; 24 px more waveform, and the heading): 3–6 µs more, 90–125 | `cargo test --release bench_zoomed_frame -- --ignored --nocapture` |
| Waveform close-up, 1,900 columns | background; 25 s WAV 0.1–2.5 ms; 13 min 24-bit FLAC 28–31 ms at 20 times and 0.9–1.0 ms at 1,000; one-hour MP3 37–39 and 3.2–3.3 ms (both: only from ≈ 35 times on, or before the overview is read) | `TOTEMS_WAVE=file cargo test --release bench_wave_close_up -- --ignored --nocapture` |
| Waveform, 10 min 48 kHz stereo | ≈ decode time (WAV 120 ms, FLAC 250 ms; was 235 / 361 ms); 13 min 24-bit FLAC 559–564 ms with the finer peaks, 566–570 without; one-hour MP3 688–697 and 685–731. With the loudness of each block (`Want::power`, both apps): one more pass over each packet, 7–11 ms for these 57.6 million samples (0.12–0.19 ns a sample, the same as the min/max pass: 7.5–12 ms), measured alone on 2026-12-26. Whole file that night on a quiet machine, least of five: WAV 101.8 ms, 110.1 with the loudness, 105.1 with the loudness and without the finer peaks (512 KB less for this file); FLAC 240.3, 251.5 and 245.6 | `TOTEMS_WAVE=file cargo test --release bench_waveform -- --ignored --nocapture` |
| Album artwork, one cover, off the UI thread | 600 px 4.4 ms, 1,400 px 18–19, 3,000 px 79–82 (JPEG and PNG alike); the same cover in the next file 0.1–1.3 ms, 6 for a 16 MB PNG. 2026-12-27 | `cargo test --release bench_artwork -- --ignored --nocapture` |
| Resampler, 44.1→48 kHz stereo | ≤ 1 ms per second of audio (was 10 ms) | `cargo test --release bench_resampler -- --ignored --nocapture` |
| Resampler setup per Load | ≤ 1 µs (cached kernel; cold 44.1→48 kHz build 0.36 ms, was 1.1 ms on every Load) | `cargo test --release bench_resampler_new -- --ignored --nocapture` |
| Audio callback, 480-frame stereo buffer | ≈ 0.06 µs at 0 dB, ≈ 1 µs with volume or soft clip (was 4.8–6.4 µs); the spectrum analyser's tap adds ≈ 0.2 µs in stereo and up to 1.4 µs with 8 channels while it's on, nothing measurable off | `cargo test --release bench_render -- --ignored --nocapture` |
| Spectrum analyser, while it's on | analysis ≈ 19 µs a frame at 48 kHz, 35 at 96, 66 at 192; with the drawing ≈ 48 µs a frame with 150 points on the curve (43 with 120, before 2026-12-24; 17 without new audio), on the UI thread. The analysis and the motion moved to the core on 2026-12-26 with these numbers unchanged (19, 35 and 67 µs; 47 with the drawing) and every shape of 2,700 frames the same; one `Spectrum::step` without any drawing, which is what a phone pays, ≈ 21 µs. Switching it on ≈ 3 ms, once (mostly reading the Japanese font). The app then draws 75–80 frames a second while playing: ≈ 5–7 % of a core for a long file, against ≈ 1 % with it off. ≈ 15 MB (font and ring) stays held after it is switched off. Ryzen 9 5950X, Windows, 2026-12-23 | `cargo test --release bench_spectrum -- --ignored --nocapture` |
| A whole UI frame, 79k results | 48 rows (1920×1080): ≈ 0.35 ms of UI (was 0.51), 0.5 ms while scrolling (was 0.68), plus 0.12 ms of tessellation; 91 rows (2160×1900): ≈ 0.6 ms (was 0.89). 32-core Windows desktop, 2026-12-24; a busy PC takes up to twice as long. With the loudness drawn, names that fade and places in the gutter (2026-12-27, same PC, before / after): 48 rows 0.35 / 0.38 ms, scrolling 0.52 / 0.56; 91 rows 0.61 / 0.61 and 0.76 / 0.78; with every path cut short (`TOTEMS_CUT=1`) 0.37 / 0.40 and 0.61 / 0.66. The new look (same day, same windows, so 46 and 89 rows): 0.37 / 0.37 ms, scrolling 0.53 / 0.54; 0.60 / 0.61 and 0.78 / 0.77; cut short 0.40 / 0.41 and 0.65 / 0.67; tessellation 0.12 / 0.12 and 0.21 / 0.20 | `cargo test --release bench_frame -- --ignored --nocapture` |
| Start-up on the UI thread, before the first frame | `App::new` ≈ 2–3 ms (was 24–33 ms: it waited for the output device to open), then ≈ 1–2 ms for each of the first two frames (since the new look's two faces, 2026-12-27: 1.7 and 1.2 ms, were 1.1 and 0.7); the window itself isn't in it | `cargo test --release bench_startup -- --ignored --nocapture` |
| Region export (warm) | ≤ 3 ms for SFX-length ranges | `TOTEMS_AUDIO_DIR=… TOTEMS_OUT=… cargo test --release export_dir -- --ignored --nocapture` |
| Search while a scan runs, 2.3M files | median 1.5–9 ms, worst 15 ms (was 4.3–6.7 s on the shared pool) | `TOTEMS_SCAN='C:\;F:\' cargo test --release bench_search_during_scan -- --ignored --nocapture` |
| Idle CPU | ~0 (UI is reactive), also with the spectrum analyser on | |
| Decoder thread while playing | ≈ 0.1–0.2 % of a core (44.1→48 kHz stereo), ≈ 10 wake-ups/s | `cargo test --release bench_decoder_wakeups -- --ignored --nocapture` |

## Verify every change

```sh
cargo test --release      # unit + engine tests
cargo clippy --release    # lints
cargo build --release     # on Windows: the shipping build itself
# on Linux, also check that the shipping target compiles:
cargo build --release --target x86_64-pc-windows-gnu
```

The engine tests drive the decoder thread and the `Renderer` directly, with no sound card.
GUI checks: on Windows, build the preview and drive it (`CLAUDE.md`, "Environment notes"), never a
copy on the user's own folders. On Linux, run under Xvfb with a window manager (openbox) and a
PulseAudio null sink.

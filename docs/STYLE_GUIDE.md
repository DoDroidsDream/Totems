# Totems style guide

How Totems looks and behaves, written so another agent can give a different desktop tool (a
file browser, a sample manager, a log viewer, any list-heavy utility) the same feel. Every value
here comes from the running code in `src/app.rs`, `src/app/` and `src/fonts.rs` as of 2026-12-27
(the new look: file names in Grenze Gotisch, a purple waveform from edge to edge). If this file
and the code disagree, the code wins. Then fix this file.

Liam approved every rule marked **[Liam]** in so many words. Don't change those without asking him.

**Start with §2: the screenshot checklist.** It lists the mistakes Liam had to correct again and
again in the 2026-11-20/21 sessions. Run through it before you show him anything.

## 1. The idea in one paragraph

A Windows utility in the spirit of *Everything* (voidtools): one search box, one dense list, a
waveform, a thin status bar. **[Liam 2026-12-27]** Quiet, with a look of its own: Windows' own
font, greys and thin lines, and two typefaces that belong to Totems, one for its name and one for
the file names. Nothing else is decorative. The look comes from type, alignment and a few
exact colours, not from cards, shadows, icons or rounded corners. Speed is part of the style:
results on every keystroke, sound on every keypress, no spinners, no flicker, and nothing moves
but what you drag or play. **[Liam]** "I like Everything's uncluttered look": that is the reference.

## 2. Screenshot checklist: Liam's repeated corrections

Agents keep making these mistakes, and Liam corrected every one of them at least once in the
2026-11-20/21 sessions. Check every screenshot against this list before you show it to him. Each item gives
the wrong version first, then the right one.

1. **Text entry boxes: the border must hug the text.** Wrong: egui's default frame, with roomy
   padding, big text and a box that stretches to fill the row. Right: 1 px outline,
   **4×1 px** inner margin, **12 px** text, a fixed width just big
   enough for the job, and a caret that fits inside the box with room above and below. See §7
   *Text entry boxes*. Liam's words: "the cursor here is to big, should fit neatly into the
   box", "should also have a small amount of padding on the left of the text".
2. **Buttons: padding hugs the text, and the text is small and light.** Wrong: egui's 8×2
   padding, 13–14 px Regular or Bold. Right: **4×1 px** padding, **Segoe UI Semilight 12 px**.
   Liam: "reduce horizontal borders on buttons, note this as a consistent thing claude does
   wrong", "make the size of text smaller in all buttons, make it thinner it looks too bold".
3. **Menus and pop-outs sit snug.** Wrong: egui's 6 px menu margin, and its text. Right:
   **3×2 px**, and **11 px Semilight** in every menu. Liam:
   "the border needs to sit nice and snug up against the text with a little bit of padding but
   much less than whats there right now."
4. **Symbols, not words.** Wrong: a "Remove" or "Add" text button, long hints, a sentence where
   a word will do. Right: a 13 px **×** or **+** square, the hint "…", a header that just says
   "Indexed", and Help descriptions of 2 to 4 words. Liam: "tighten up all the wording so its a
   much smaller box."
5. **Nothing too bold, too bright or too big.** This applies to emphasis (search matches are a
   heavier weight of the names' own face, not bold and not another colour), titles (Semilight 13)
   and fonts (Segoe UI, never Tahoma).
   Liam: "too bold and thick. Too bright", "too blobby and thick".

6. **Lines: pencil thin, black, in straight columns, never lit.** Wrong: egui's soft 1 pt
   lines, grey dividers, a hover highlight, a border one pixel off the line above it, a gap
   between a scroll bar and its border. Right: one *physical* pixel of `header_border`, snapped,
   and every line that continues another sits in **the same pixel column**. Measure it in the
   screenshot, don't eyeball it. Liam: "should line up perfectly", "the highlighted line should
   be no thicker than the column heading divider line", "the mouse icon change when hovering
   over the dividers is enough". See §7 *Lines and borders*.
7. **No text that describes. [Liam 2026-12-26, a standing rule]** Wrong: a line that says what
   a window or its controls do ("Ticked playlists go to the phone"), and a control named by a
   sentence about what it does ("Phones can sync"). Right: nothing in the line's place, and the
   thing's name beside its control (a tick square, then "Phone Sync"). The test for every
   line of text in a window: is it a name, a value or a state? If it is none of those, it goes.
   A control that can't be understood without a sentence gets another name or another design,
   not the sentence. Liam: "I hate text like that where it's just overly descriptive", "I hate
   the wordy descriptive text for functions. Find a different way to represent it simply, just
   incredibly simply", "Just have it as phone sync and then a checkbox next to it." And the
   square goes on the left, in one column with the window's other ticks: "The checkbox for
   phone sync should be on the left, like all the other checkboxes in that menu."
   Applied the same day by Claude's reading of it (he saw the result in the mock-up): "Type it
   on the phone" gone, "This PC is 192.168.1.20:47816" cut to the value, "Phones" and "None
   yet" dropped where the rows name themselves, "Ticked playlists are copied" gone from Export
   for Phone. One-word dim headings over a list ("Indexed", item 4) stay.
8. **One line of text across a row** (2026-12-27). The names are bigger than the other columns and
   in another face. Wrong: a row whose name stands a pixel above its path, a Cyrillic or Japanese
   part of a name that hangs lower than the rest, an accent cut off at the top of its row. Right:
   all of a row on one baseline, at 100, 125 and 150 %. The bottom line and the headings (with
   the `#`) likewise. `src/app/look_tests.rs` measures it.

Two more checks that follow from these:

- **Windows end exactly where Liam marks them.** He gives edges in pixels ("9 pixels to the
  right of the '+' buttons right border"). Size the window to its content and set the margin
  so the edge lands there. Never leave egui's default 320 px width.
- **Centre titles over the whole window**, not between the left edge and the × button (§9 trap 9).

## 3. Rules that define the feel

1. **Dense and quiet.** 19 px rows, 15 px names, 11 px for the rest, no row stripes, no gridlines
   in the body.
2. **[Liam 2026-12-27] Quiet, with a look of its own.** Segoe UI, Windows selection blues, a
   1-pixel caret, square-ish corners (radius 1 to 2). Two faces are Totems' alone: Jacquard 12 for
   the word "Totems" over the search box, Grenze Gotisch for the file names. Neither is used for
   anything else, but for the two headings of the phone's sync panel (§7). (Until then it was to
   look "like it shipped with Windows".)
3. **[Liam 2026-12-27] Blue is what can be pressed or is on. Purple is sound.** Blue: the heading
   the list is sorted by (the other headings are grey), the `>` prompt, the ▶ of the file that
   plays, a selected row, the ground of a waveform selection, the scroll handle's outline. Purple:
   the waveform, and the spectrum analyser's peak line and note boxes. Orange: the volume label while it boosts above 0 dB. Red:
   errors, and the scroll handle at either end. Nothing else is coloured.
4. **Whole rows only.** The list always scrolls by whole rows, and the top row always sits fully
   under the headings. No half rows, no smooth-scroll drift.
5. **Every row looks the same.** No dimmed first or last row, no alternating stripes. Only the
   selection and the playing marker set a row apart. (A name too long for its column fades out at
   the column's end, in every row alike: §7 *List*.)
6. **Keyboard first, mouse complete.** Everything works from the keyboard. The mouse gets direct
   actions (click to seek, drag out, Ctrl+click to open). A right-click action must be named
   somewhere you can see: Help lists "Right-click name" and "Right-click path", and the volume slider's tooltip names
   its right-click menu.
7. **Never flash a state that isn't true.** Don't show ▶ until audio is really playing. Don't
   show it at all for sounds shorter than 0.1 s (`SHOWN_AFTER`). Don't show a playhead after the
   sound has ended.
8. **Idle means idle.** No repaint loop while nothing changes. The only timers are the caret
   blink, playback, the spectrum analyser coming to rest, and the two answers to your hand below.
   - Rows make room for a dragged one in 0.1 s.
   - **[Liam 2026-12-27] A flash is a faint blue** (`accent` at 16 %, "very, very, very
     subtly"), there at once and gone in a straight line: **0.8 s** on a row that was dropped,
     **0.2 s** on a key that is pressed. The same on the phone. (The key flash is for the
     playback keys: §7 *Status bar*.)
9. **[Liam] Grey frame, dark content.** Everything that holds content is its own fill (search box
   `search_bg`, list `list_bg`, waveform `bg`). Everything round the list is `frame_bg` grey: the
   search panel, the gutter left of the names, the scroll column, the status bar. A one-pixel
   black line goes round the search box, above and below the headings, and above and below the
   waveform. **[Liam 2026-12-27]** None stands at the list's sides, where its grey meets the
   frame's in one pixel column. The waveform has no frame beside it: it runs from edge to edge.
10. **Small chrome, full-size content.** Names are 15 px. All that is read less is 11 px (the status bar 10): the other
   columns, the headings, the menus, the status bar. The search box is 12 px, and so is the text in
   windows. Controls are lighter as well. The chrome should never compete with the list.

## 4. Colour tokens

Two themes with the same token names. Dark is the default look Liam reviews in.

| Token | Dark | Light | Used for |
|---|---|---|---|
| `bg` | `#1F1F1F` | `#FFFFFF` | Waveform, spectrum analyser; menu bar; dialogs |
| `search_bg` | `#2B2B2B` | `#FFFFFF` | [Liam] The search box's fill, like the list |
| `list_bg` | `#2B2B2B` | `#FFFFFF` | [Liam] The result list, and round the album artwork. Dark: lighter than the waveform |
| `frame_bg`, `scroll_track` | `#1B1B1B` | `#F0F0F0` | [Liam] **The frame:** search panel (behind "Totems" and the box, and the strip between the box and the headings), the gutter left of the names, scroll column, status bar. Dark: darker than everything it frames |
| `text` | `#E6E6E6` | `#1E1E1E` | "Totems", what is typed in the search box, file names, menus, dialogs |
| `dim` | `#9A9A9A` | `#6D6D6D` | [Liam 2026-12-27] All that is read less: Path, Length, Size, Date, the headings, the places in the gutter, the whole status bar. Also notes, "Indexing…", sort chevron, hover line; at 60 % it outlines entry boxes and icon squares |
| `sel_dim` | `#BEBEBE` | `#5F5F5F` | `dim` on a selected row. On the dark theme's blue `dim` was 3.1:1, this is 4.7:1. Light: `dim` was 4.1:1 (3.7:1 without focus), this is 5.0:1 (4.5:1) [Liam 2026-12-27] |
| `header_text` | `#4CA6F2` | `#005FB8` | The blue of small text and thin lines: the heading the list is sorted by, the `#` while that is the playlist's own order, `>` prompt, scroll handle outline (on the list 5.4:1 in the dark, 6.3:1 in the light theme) |
| `grid` | `#333333` | `#E5E5E5` | egui widget strokes (none of our own lines) |
| `hover` | `#2A333D` | `#E5F3FF` | Hovered menu items, buttons and icon squares |
| `sel` | `#1F4E79` | `#CCE8FF` | Selected row while the list has focus |
| `sel_inactive` | `#3A3A3A` | `#D9D9D9` | Selected row while focus is elsewhere. [Liam 2026-12-24] It then has a `sel` blue tab on each column divider, 3 physical px either side of the line, to mark the row |
| `sel_border` | `#2F6EA8` | `#99D1FF` | Border of a secondary entry box while it has focus (not the search box) |
| `status_bg` | `#2B2B2B` | `#F0F0F0` | The fill of secondary entry boxes in dialogs. Not the frame: that is `frame_bg` |
| `header_border` | `#000000` | `#A0A0A0` | **Every line:** above and below the headings, between the columns, the search box outline, above and below the waveform, over the analyser or artwork, the play mark's outline. One physical pixel |
| `groove` | egui's | `#C2C2C2` | **[Liam]** Volume slider groove, light theme only, with a one-physical-pixel outline in the handle's colour (`#3C3C3C`) |
| `scroll_handle` / hover | `#9E9E9E` / `#BEBEBE` | `#C2C2C2` / `#A8A8A8` | Scroll bar handle |
| `scroll_end` | `#C24A3E` | `#C42B1C` | **[Liam]** Scroll handle outline while it rests at the top or bottom |
| `accent` | `#3A9BEF` | `#0078D7` | The blue of marks and grounds (§3.3): the ▶ in the gutter, the ground (16 %) and edges (70 %) of a waveform selection, the bar between pasted paths, the flash of a dropped row |
| `wave_next` | `#5A3FB0`, `#B497FF` | `#C3B3F2`, `#6A45D0` | **[Liam 2026-12-26]** Waveform not yet played (all of it when stopped): purple. The first colour is its peaks, the second the loudness inside them, here and in the next three |
| `wave_played` | `#3F4750`, `#7A8795` | `#CFD6DE`, `#93A0AF` | **[Liam]** Already played: grey |
| `wave_sel` | `#7D63D6`, `#D3C4FF` | `#A992EA`, `#9374E6` | **[Liam]** Inside a selection: a lighter purple, played or not |
| `wave_outside` | `#2D3034`, `#464B51` | `#E4E7EA`, `#CBD0D6` | Outside a selection (greyed) |
| `wave_out` | `#3A3E43` | `#D6DADF` | Under the spectrum analyser's curve |
| `playhead` | `#FFFFFF` | `#1E1E1E` | Playhead line (white would vanish on the light strip); the spectrum analyser's curve and note names |
| `playhead_mark` | `#E0483C` | `#C42B1C` | [Liam 2026-12-27] The play mark on top of the playhead: red (white at first, "need a different colour") |
| `crown` / `crown_edge` | white / none | white / `#6D6D6D` | Selection edge triangles |
| `BOOST` | `#D87A00` | `#D87A00` | Volume label while above 0 dB, in a pencil-thin `header_border` box (2.7:1 on the light status bar; the box is what makes it read) |
| error (literal) | `#C42B1C` | `#C42B1C` | Error notices (Windows' own error red) |

**Rule:** a new colour needs a job no existing token does. Check contrast (≥ 4.5:1 for text)
in both themes.

## 5. Type

- **[Liam 2026-12-27] Three faces, each with one job.**
  - **Grenze Gotisch** for file names: weight 200, and 500 for what the search found in them. On
    the phone also the sync panel's two headings (§7 *The phone's sync panel*).
  - **Jacquard 12** for the word "Totems" over the search box.
  - **Segoe UI**, Windows' own, for all the rest: Regular (`segoeui.ttf`), and Semilight
    (`segoeuisl.ttf`) for menus, the status bar, buttons and window titles. Both are loaded from
    `C:\Windows\Fonts`.

  The first two are built into the program (`src/faces.rs`). There is one copy of each for the PC
  and the phone, in `ios/TotemsProof/Fonts`. Their licence (OFL) asks that its text goes with the
  program: it is in `licenses/`, and whoever packs a zip puts that folder in.
- **[Liam]** MS Shell Dlg (Tahoma/Microsoft Sans Serif) was tried and rejected: "too blobby and
  thick". Keep egui's bundled font *after* Segoe UI, only for symbols (the list's ▶, chevrons). The playback keys' ▶ ‖ ■ ⏮ ⏭ are drawn as shapes, not glyphs (see *Status bar*).
- **Fallbacks for any script in file names.** Grenze Gotisch is a Latin face. What it lacks comes
  from Segoe UI (Cyrillic, Greek, ♯), Segoe UI Symbol, then Microsoft YaHei, Yu Gothic, Malgun
  Gothic. The three CJK fonts (47 MB) load **lazily** as font providers, each the first time a
  character no loaded font has is drawn. A name must never show as boxes, and a user without CJK
  names must never pay for those fonts.
- **A fallback in a name is fitted to it** (`fonts::Face`): 0.86 to 0.95 of the name's size, so
  its letters are as high as Grenze Gotisch's, and moved onto its baseline. Its weight follows
  too: Semilight in a name, Regular in a match. Greek is all Segoe UI (`NameFonts`): Grenze
  Gotisch has only Δ, Ω, μ and π, and one of those among Segoe UI's letters stood out.
- **[Liam 2026-12-27] One size table for both apps.** Use only these sizes. PC in points at
  100 % (the names are in `src/app.rs`), phone in points (`ios/TotemsProof`):

  | PC | Phone | Face | Used for |
  |---|---|---|---|
  | 27 (`HEADING_FONT`) | 36 | Jacquard 12 | "Totems" |
  | 15 (`NAME_FONT`) | 18 | Grenze Gotisch | File names; the phone: the sync panel's headings |
  | 12 (`SEARCH_FONT`) | 17 | Regular | The search box |
  | 11 (`SUB_FONT`) | 12 | Regular | Path, Length, Size, Date and all headings; the phone: a file's folder, under its name |
  | 11 (`MENU_FONT`) | 15 | Semilight | Menus, Search Syntax |
  | 10 | 13 | Semilight; the phone: Regular | The times of what plays |
  | 10 (`STATUS_FONT`) | 12 | Semilight; the phone: Regular | All else in the status bar; the phone: notices, beside "Totems" |
  | 7 (`NUMBER_FONT`) | 9 | Regular | A row's place in its playlist |
  | 13 | – | Semilight | Window titles, centred |
  | 12 | 15 | Semilight | Buttons in windows |
  | 12 | 15 | Regular; the phone: Light | Text in windows, **their entry boxes** |
  | 11 | 12 | Regular | Grey subtext in windows (`export_ui::subtext`); the waveform selection's label; the phone: names and counts in the sync panel |
  | 12 | – | Monospace | Anything monospace |

  The `>` prompt is 13.5 beside the box's 12. The spectrum analyser has sizes of its own, from the
  reference (§7).

- **[Liam 2026-12-27] The names are the one big thing in the list.** They are 15 px [Liam 2026-12-27, up from 14], everything
  beside them is 11 px [up from 10] and grey, and all of a row stands on one baseline: 13.5 px below its top
  (`BASELINE`), on a whole pixel. (Before, the other columns were one size smaller, 12 to 13.)
- **A row is 19 px, less than the face's own line** (22.2 px). So the text is placed by its
  baseline, never centred by its line, and a cell may paint 1 px over its row (`OVER_ROW`): the
  tallest letters, Ǻ or Ế, reach that far.
- **[Liam 2026-12-26] Grey subtext is one size smaller than the white text it goes with**: 11 px
  beside or under 12 px ("Music 9", "iPhone synced 23:41", "15 files · 518 MB", an address, "5
  wrong codes"). "Make the grey subtext (for example, 5 wrong codes, synced 23:41, 9 files, 212
  MB, the IP address) slightly smaller than the main text, which is in white." Beside a name it
  is one label (`export_ui::with_subtext`), so both sit on one baseline. Done in the Phone Sync
  and Export for Phone windows; the older dialogs' `dim` lines ("Indexed", "Folder" in
  Playlists) are still 12 px and he has not been asked about them.
- **[Liam] Buttons, menus, window titles and the status bar use Segoe UI Semilight**
  (`fonts::LIGHT`). Regular Segoe UI read "too thick" and "too big" there.
- **Title Case for names, sentence case for sentences** (the Windows convention). Menus, menu
  items, column headings and window titles are names: "Autoplay on Select", "Crossfade Loop",
  "Date Modified", "Search Syntax". Notices, tooltips, Help descriptions and dialog lines are
  sentences: "Path copied", "Repeat the file, or the waveform selection." No all-caps.
- **[Liam 2026-12-27] Search matches are Grenze Gotisch 500**, in the name's own colour. (Bold
  read "too bold and thick, too bright"; until the names had a face of their own they were in
  Segoe UI Semibold.)
- Leading spaces in names are not drawn (they'd indent the row); search still sees them.

## 6. Layout

Top to bottom. `░` is the `frame_bg` frame; every line drawn inside the window is a
one-pixel black line:

```
┌ File  Search  Playback  View  Help ────────────────────────────┐  bg, margin 2×1
│░ Totems ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░│  search panel ░, margin L12 R12 T3 B4
│░┌────────────────────────────────────────────────────────────┐░│
│░│ >  query_                                                  │░│  box search_bg, black outline
│░└────────────────────────────────────────────────────────────┘░│
│░──────────────────┬───────────┬────────┬──────┬───────────────░│
│# Name ^           │ Path      │ Length │ Size │ Date          ░│  headings 22 px, grey; the sorted one blue
│░──────────────────┼───────────┼────────┼──────┼───────────────░│
│▶ row (19 px)      │           │        │      │               ▐│  dividers; scroll bar 12 px, flush
│2 row              │           │        │      │               ▐│
├────────────────────────────────────────────────────────────────┤  waveform top line (resize handle)
│ waveform, 72 px (drag top edge 32–400)                         │  from edge to edge
├────────────────────────────────────────────────────────────────┤  waveform bottom line
└░ 12,345 objects ░░░░░░░░ 0:12 / 0:30   ⏮ ▶ ■ ⏭   vol ░░░░░░░░░░┘
```

**[Liam 2026-12-27] The list is as wide as the search box, the waveform as wide as the window.**

- **The list** and the two lines of its headings begin in the pixel column of the search box's
  left outline and end in that of its right one (`list_left` and `bar_left` in `fn table`).
  Beside them are 12 px of the frame's grey: on the left the gutter (`GUTTER`), on the right the
  scroll bar (`LIST_BAR_WIDTH`, the same 12). No line crosses that grey, and none stands at the
  list's sides. "Totems" and the status bar's text start 12 px in as well.
- **The waveform** and its two lines run from edge to edge of the window, with nothing beside
  them. (Before, one black line ran down each side of list and waveform, and the waveform had
  12 px of grey beside it. Both are gone.)
- **The spectrum analyser or the album artwork** (View menu, both off by default, never both):
  over the bottom of the list, from the end of a row down to the waveform's top line, and like the
  waveform from edge to edge. The gutter and the scroll bar end where it starts. See §7.
- **Window:** opens 1100×680, minimum 420×240. Title is `query - Totems`, or `Totems` when
  the query is empty.
- **Columns:** Name 320 (left), Path 420 (left), Length 84 (right), Size 90 (right),
  Date Modified (rest, left). All resizable and clipped, never wrapped. Numbers are right-aligned.
- **Padding:** Name text starts 16 px in (`NAME_PAD`). The first 12 px are the grey gutter, which
  holds a playlist's row numbers and the ▶ marker, so neither ever moves a name. Other cells have 6 px (`CELL_PAD`). Headings use the same padding as their
  column, so heading and cell text line up exactly.
- **Spacing:** item spacing 6×0, interact height 18. Tight on purpose.
- **Margins, all in px.** Menu bar 2×1. Menus and pop-outs 3×2. Buttons 4×1. Secondary entry
  boxes 4×1. Search panel L12 (= gutter) R12 (= scroll bar width) T3 B4; search box R6 T3 B3, its left set by the `>` (§6). "Totems":
  6 px from its ink to the menu bar, 6 to the search box [Liam 2026-12-27, after 5]. Dialog windows L6 R8 T6 B6. Status bar 0×3. If you need a
  number that isn't here, start from the smallest one that still keeps text off the border.
- **Sort chevron:** a 1 px `dim` line chevron (8×3 px) centred on the top edge of the active
  heading, like Explorer. Clicking a heading sorts by it; clicking again reverses. Name and Path
  start ascending; Size and Date start descending.

## 7. Components

### Text entry boxes

**[Liam]** This is the component agents get wrong most often. A text entry box must look like a
box, and the box must sit tight round its text.

There are two kinds. Both follow the same rules. Only the size and fill differ.

| | Main search box | Secondary entry (Folders "…" box, any dialog field) |
|---|---|---|
| Text | 12 px Regular | **12 px Regular** |
| Inner margin | left by the `>` (about 14), R6, T3, B3 | **4×1** |
| Fill | `search_bg`, on the grey (`frame_bg`) search panel | `status_bg`, so it reads as a box against the dialog |
| Outline, idle | **[Liam]** 1 physical px `header_border` (black), drawn by us, snapped | 1 px `dim` at 60 % |
| Outline, focused | the same black (the search box holds the caret almost always) | 1 px `sel_border` |
| Sides | the pixel columns in which the list begins and ends | wherever the dialog needs them |
| Corner radius | 0 | 1 |
| Width | Fills the panel | Fixed (74 px in Folders), sized so the window ends where Liam wants it |
| Hint | none (the `>` says "type here") | "…" only, never a sentence |

Rules for both:

1. **Text smaller than the content it filters or names.** 12 px in every entry box of a window,
   11 px Semilight in a menu (Ctrl+P's name box). If you're unsure, go smaller.
2. **The border hugs the text.** Box height = text row + 2 px margin + 2 px outline, about the
   height of a list row (19 px). If there's visible empty space above or below the text, the
   margin is too big.
3. **A little room on the left.** Text never touches the left border: 4 px minimum (20 px in
   the search box, for the prompt).
4. **The caret fits inside.** 1 *physical* pixel wide, as tall as the text's letters (13 px in the
   search box, `CARET_H`), never full line height. It must clear the top and bottom border.
5. **Focus shows on the border only** (secondary boxes): `sel_border` while typing. No glow, no
   thicker stroke, no fill change. The main search box stays black: it holds the caret nearly
   all the time, and the caret shows where typing goes.
6. **Fixed width for secondary boxes.** Don't let them stretch to fill the row. They set the
   window's width, so size them last, to the edge Liam marks.
7. **Put the padding on the `Frame`**, not on `TextEdit::margin()`: egui ignores the margin when
   you give it a custom frame (§9 trap 5), and the text ends up touching the border.

Code for a secondary entry box:

```rust
let focused = ui.memory(|m| m.focused()) == Some(id);
ui.add(
    egui::TextEdit::singleline(&mut text)
        .id(id)
        .hint_text("…")
        .font(FontId::proportional(12.0))
        .frame(
            egui::Frame::new()
                .fill(p.status_bg)
                .stroke(Stroke::new(1.0, if focused { p.sel_border } else { p.dim.gamma_multiply(0.6) }))
                .corner_radius(1)
                .inner_margin(egui::Margin::symmetric(4, 1)),
        )
        .desired_width(74.0),
);
```

### Buttons and icon squares

- **[Liam]** Text buttons: Semilight 12 px, padding **4×1** (`spacing.button_padding`). Use a
  text button only when no symbol says it (e.g. "Browse…").
- **[Liam]** Add and remove are **13 px squares** with a drawn **+** or **×** (`icon_square`):
  thin outline (`dim` at 60 %), no fill; on hover a `hover` fill, `dim` outline and `text`-coloured
  mark; pointing-hand cursor; a tooltip names the action ("Remove", "Add this folder"). Snap the
  square and the + bars to physical pixels so every line is one crisp pixel.
- Enter in an entry box does the same as its + square.

### "Totems"

**[Liam 2026-12-27]** The app's name over the search box, 27 px in Jacquard 12, `text` colour, its
left edge where the list begins. It is placed by its ink on whole pixels (`fn heading`), as far
under the menu bar as over the box: the font's own line is far higher. 24 px was tried and is no
sharper. It does nothing when clicked.

### Search box

Has the caret whenever nothing else needs the keyboard, like a launcher. Blue `>` prompt painted
13.5 px. **[Liam 2026-12-27]** Its left side stands over the left side of the N of "Name" below it (ink over ink), and the text starts as far right of it as the box's left line is left of it (about 4 px each). Text 12 px. **[Liam]** Caret: 1 *physical* pixel wide, 13 px tall,
blinks 0.5 s on / 0.5 s off, solid right after any move. egui's own caret is hidden and not
blinking (§9 trap 2). A pasted full path finds that file. **[Liam]** Several pasted paths get
a blue bar between them (2026-12-23): `accent`, one physical pixel, as tall as the caret, in a
gap widened by 8 px (`PATH_GAP`, extra letter spacing on the space, `search_job`). It is paint,
never text: copying from the box gives the paths alone. The box sits on the grey search panel.
We paint its outline after the `TextEdit` (the frame keeps a transparent 1 pt stroke so the box
keeps its size), so the outline is one physical pixel, and its sides are the two pixel columns in
which the list begins and ends.

### List

Whole-row scrolling (§3.4). Names in `text`, everything else in `dim`. Selected rows (one or
several, all alike): `sel` fill across every cell, or `sel_inactive` when the list doesn't have
focus; their grey text is `sel_dim`. The playing file shows a 9 px ▶ in `accent`, 2 px in, on the
gutter. Mouse wheel moves 3 rows per notch. One blank spacer row after the last result lets the
last real row sit fully in view.

- **[Liam 2026-12-26] Text too long for its column fades out** over the last 24 px (`FADE`) into
  whatever its row is drawn on, in place of "…". In a column that ends on the right it is cut at
  its end too: the last digits of a number would read as another number. Hovering shows all of it.
- **[Liam 2026-12-27] In a playlist** (a `pl:` search) each row's place stands in the gutter in hexadecimal, in both apps ("I want hexadecimal": 1 to 9, A to F, 10; file counts stay decimal), 7 px
  `dim`, smaller at three digits, none at four. The playing row has the ▶ instead. Both are in the
  middle of the row, and as many pixels off its baseline in every row (§9 trap 19). Above them, on
  the headings' line, a `#`: blue while the list is in the playlist's own order, else grey, and a
  click goes back to that order.
- **[Liam 2026-12-27] In that order a row is dragged to another place** (`src/app/reorder.rs`), with
  every other selected one. The list is drawn as it would be if they were let go now, and the rows
  between slide aside in 0.1 s, under the dragged ones. Held above or below the list, it scrolls a
  row every 0.12 s. Where they land the rows flash (§3.8). Ctrl+Z puts them back, Esc ends the
  drag. Over another program's window the same drag hands the files over. It begins 6 px from the
  press, so a click that slips moves nothing.

### Scroll bar

**[Liam]** Custom and always visible. **12 px** (`LIST_BAR_WIDTH` = `GUTTER`), as wide as the
gutter on the other side (Liam widened it from 8 on 2026-11-21). Still slim,
never a hover-only bar. It fills the window's last 12 px: flush against the list on
its left and the window edge on its right, no gaps. It ends where the analyser or the artwork
starts. Other egui scroll areas (Folders) stay 8 px.
Track
`scroll_track` (= `frame_bg`), and **[Liam]** the scroll column beside the headings is the same grey, with no
line under it (2026-11-25). Handle `scroll_handle` with a pencil-thin `header_text` outline,
radius 1. **[Liam]** While the handle rests against either end (top or bottom of the list) its
outline turns a subtle red (`scroll_end`: `#C24A3E` dark, `#C42B1C` light) instead of blue:
that, not a line, shows where it stops. Handle at least 1.3× egui's minimum length so it stays
grabbable over a million rows. Pressing the track jumps the handle's centre to the pointer. It
moves by whole rows.

### Headings

11 px, `dim` grey, 22 px tall. **[Liam 2026-12-27]** Only the one the list is sorted by is
`header_text` blue. One black line above them and one below, as wide as the list, and the
dividers between them. The lines are drawn after the table (cells clip their own rect).

### Lines and borders

**[Liam]** One kind of line: **pencil thin (one physical pixel) and black** (`header_border`),
snapped to the pixel grid. If a line separates two parts of the window, it's this line.

- **Column dividers** run from the headings' top line straight down to the end of the list, in
  **one pixel column**. A divider that's off by one pixel next to its heading is a bug.
- **[Liam] Lines never light up.** Hovering or dragging a column divider or the waveform's top
  edge only changes the cursor (resize arrows); the line stays black. "The mouse icon change
  when hovering over the dividers is enough." egui's own resize lines highlight and are
  unsnapped; switch them off (§9 trap 13) and draw ours.
- **[Liam] Straight columns.** Two pixel columns run through the window: the search box's left
  side and its right side. The list and the lines of its headings begin and end in them, and the
  scroll bar starts right after the second. Anything new that ends near one of these ends *on* it,
  to the pixel; anything that isn't the list's goes from edge to edge of the window.
- **The lines there are:** round the search box; above and below the headings; between the
  columns; above the waveform (`wave_frame`, also its resize handle) and below it; and over the
  analyser or the artwork. **[Liam 2026-12-27]** None at the sides of the list or the waveform.
- **[Liam] One line between the search panel and the headings:** the headings' own top
  line. egui's panel separator under the search panel is off (it doubled that line, and ran
  on over the grey gutter and scroll column, where grey meets grey and no line belongs).
- **[Liam] No line over the grey frame** (2026-11-25). The headings' lines cross neither the
  gutter nor the scroll column. The gutter is one unbroken grey strip from the search panel down
  to the waveform.
- **[Liam] Edges are crisp at every scale** (checked at 100, 125 and 150 %). egui panel and
  frame fills end on fractional pixels, which blends a row (at 100 % the search box's and the
  headings' top lines read as two smudged pixels). So: the search box's fill is painted by us,
  in whole pixels exactly inside its outline (a `Shape::Noop` slot added before the
  `TextEdit`, filled after); the list's ground and the gutter's start on whole pixels; and
  the rows either side of the menu bar / search panel edge are repainted `bg` / `frame_bg`.
  A colour edge with no line must still change in one row. Check by sampling a pixel column of
  a screenshot, at 100 % as well as 150 %.
- **How to draw one:** `painter.vline` or `hline` with `Stroke::new(1.0 / ppp, p.header_border)`
  at a pixel centre: `((v * ppp).round() + 0.5) / ppp` for the pixel starting at `v`, `- 0.5`
  for the pixel ending at it. Draw it after the content it borders, so nothing covers it.
- No gridlines between rows. Vertical dividers only.

### Waveform strip

**[Liam 2026-12-27]** 72 px by default, from edge to edge of the window, nothing beside it. **Drag its
top edge** to make it 32–400 px tall (egui keeps the height between runs). One black line above and
one below.

- **[Liam 2026-12-27] The first 12 px are 0:00 and the last 12 are the end** (`WAVE_ENDS`), for a
  click, a right-click, a Ctrl+press and either end of a selection: at the window's edge you can't
  miss. (Not his word: zoomed in, only where the file itself begins or ends in view, and dragging on
  from a Ctrl+press goes to the very edge.)
- **[Liam 2026-12-26] Purple, with its loudness inside** (`src/app/wave_ui.rs`): one column a
  *physical* pixel, its peaks in the dark tone and how loud it is (RMS) in the light one. The peaks
  alone made a loud file "a block of bright blue". Grey once played.
- **[Liam]** With a selection only that is coloured: inside it `wave_sel`, a lighter purple that
  never greys as it plays; outside `wave_outside`. Its ground is a faint blue (it is on, §3.3), and
  its edges get small white downward triangles ("crowns"). The label
  (`0:01.200 – 0:02.500   (1.300 s)`, 11 px) sits top left, 12 px in, on a translucent `bg` chip.
- **[Liam 2026-12-26] Playhead:** a line one physical pixel wide with a small play mark on it, red (`playhead_mark`, 2026-12-27), the line white
  (dark on the light theme), "a very thin black outline" round the mark and, since 2026-12-27, down both sides of the line. The mark's back is
  the line and its top is flush under the strip's top line. Hidden while loading and once the sound
  has ended.
- Hover shows a faint `dim` line. Cursor: text beam to select, grab inside a selection, resize while
  scrubbing (or Ctrl held).
- **[Liam 2026-12-27] Ctrl+drag scrubs** (`src/app/scrub.rs`), as on the phone. The press plays from
  there at once, at full level. Dragged on, the playhead stays under the pointer, the sound follows
  every 0.12 s and is 12 dB quieter. Let go, the level comes back over 0.25 s. (A seek for every
  point crossed was "a garbled mess".) The selection is kept.

**[Liam]** (2026-12-23) The wheel over the strip zooms it along the time axis, about the
pointer, 1.25 times a notch, from the whole file down to 8 points a sample. Ctrl+wheel zooms
the height (1 to 64 times, clipped at the strip's edges); Shift+wheel, or a sideways wheel,
slides a zoomed view by a tenth. No scroll bar, no zoom buttons and no zoom readout. A zoomed
view turns the page when playback runs off its right edge (not if it was moved elsewhere), and
another file starts unzoomed. Selection edges, crowns and the playhead are simply not drawn
when out of view.

Not his word, added 2026-12-24: the page also turns when playback leaves off the left edge, as a
loop starts again or after a seek back.

### Spectrum analyser

**[Liam]** (2026-12-23) A toggle, off by default. It pops up just above the waveform, designed like
his reference, in Totems' colours. (The reference is a still and a video, in the folder
`spectrum analyser reference` on his desktop.) The rest of this section is not his word: it was
measured from those two, or chosen to come close to them. The drawing's constants are in `src/spectrum.rs`, the timings and the note names in `core/src/spectrum.rs`.

- **Place.** Over the bottom of the list, which doesn't move. From edge to edge of the window, like
  the waveform, black line along the top, 4:1 like the reference, but at most two fifths of the list
  and 356 px high.
  [Liam] Its top edge is a handle: dragged, it keeps that height (`Config.spectrum_h`; 90 px at
  least, three rows of the list left at least), and a double-click gives the 4:1 one back. The
  rows end where it starts, on a whole row. If it had under 90 px it isn't drawn; so low that the
  boxes would hide the curve, it has no boxes. A selected row it would cover is scrolled into view
  when it's switched on.
- **Scale.** Every length is in pixels of the still, times 0.8 to 1.25 by its height, so it's the
  same drawing in a small window and a big one. Below, "px" are the still's.
- **Curve:** `playhead`, 2 px, over a grey fill (`wave_out`). [Liam 2027-01-02] The purple fill of
  2026-12-27 was "too much": back to the grey one from before it, with the line on top "thinner"
  than it was (3.6 px). 150 points evenly
  spaced in pitch, 30 Hz to 16 kHz, straight lines between them. [Liam 2026-12-24] It runs from
  border to border: 30 Hz on the left one, 16 kHz on the right one, no margin at the sides. (150
  points, up from 120, is an experiment of that day; the tag `spectrum-before-experiment-2026-12-24`
  has the analyser as it was.) **Peak line:** the waveform's light purple (`wave_next`), 2.6 px;
  blue until 2026-12-27.
  **Traces:** where the curve was up to 70 and 140 ms ago, `playhead` at 26 % and 15 %, 1.6 px.
- **Motion.** The curve rises at once and falls to a third in 0.16 s. The peak line falls like a
  dropped stone, 2 s from top to bottom. No other easing, but for a box that slides to a peak
  nearby.
- **Boxes:** up to three, on the strongest peaks, picked every 0.4 s. [Liam 2026-12-24] 15 % smaller than the reference's: 89 × 44 px, square corners,
  `bg` with a 2.6 px outline in the waveform's light purple (`wave_next`; [Liam 2026-12-27] "purple as well", blue before), as are the line and the square, each 4 px lower than the one before; a line runs down to a
  square on the peak. The note is bold (`playhead`, 15 to 23 px, Yu Gothic Bold), the frequency
  small under it (`text` at 80 %, 8.5 to 11 px, monospace), with air all round.
- **Notes as in the reference:** ハ ニ ホ ヘ ト イ ロ are C D E F G A B, then `#` or `-` (natural), then
  the octave: A4 (440 Hz) is "イ-4". Western letters if there's no Japanese font.
- **Along the foot:** 50 100 200 500 1.0k 2.0k 5.0k 10k, `dim`, monospace, 12 to 14 px. No dB scale,
  no grid, and [Liam 2026-12-24] no line at 0 dB either (the reference has one; he had it removed).
- **At rest** (nothing playing, the curve down), as in the video's first frame: a grey line along
  the foot and, in the middle, "解析・再生で動きます" ("Analysis: runs during playback"), `dim`.
  Nothing repaints.

### Album artwork

**[Liam 2026-12-27]** The phone's, on the PC: View › Album Artwork, or Ctrl+Shift+E, off by default.
The selected file's cover in the analyser's place, and one or the other: switching one on switches
the other off. Same section, same black line along the top, same handle for its height. The picture
is whole, in its own proportions, in the middle, as big as fits, on `list_bg`. No frame, no
shadow, no text. A file without a cover leaves the section empty. Going down an album nothing
flickers: the last picture stays up to 0.25 s while the next one is read (`src/app/art_ui.rs`).

### Status bar

`frame_bg`, margin 0×3. **[Liam 2026-12-27]** All of it 10 px Semilight in `dim` grey, on one
baseline. **[Liam]** The left text starts 12 px in (`GUTTER`), under the
list's left edge, so the frame's left side stays clear (2026-12-23; it was 6 px).
Left: count ("12,345 objects"), or progress ("Indexing… 1,204 files in
48,210 folders"; after the count while a scan runs: "12,345 objects   ·   Indexing… …"), or a
notice (info 2 s in `dim`, error 5 s in red). The folder count is there so a scan of drives
with no audio never looks stuck. Right: player status (`0:12 / 0:30    48 kHz · 24-bit · Stereo ·
PCM`), the playback keys, then the volume. **[Liam]** When the window is too narrow for all of it, the format
goes first, then the times (the keys stay), and a long notice on the left ends in "…" before it
reaches the volume: status text never overlaps.

**Volume** (`volume_ui`):

- **Label**, in a 60 px slot right of the fader: `-∞ dB`, `0.0 dB`, `+3.5 dB`, 0.1 dB steps.
  **[Liam]** Above 0 dB it turns `BOOST` orange inside a one-physical-pixel `header_border`
  box hugging the text (4 px either side).
- **Fader**, 160 px, −∞ to **+24 dB** ([Liam]: for quiet files). Fader law `FADER`: 0 dB at
  70 % of the travel, finest round 0 dB, the bottom fifth −60 to −30. Audio glides 30 ms
  (`VOL_GLIDE`) so a drag flows.
- **[Liam] Cap:** 11×16 pt, a little bigger than egui's round handle, radius 1, egui's handle
  fill, one-physical-pixel outline in egui's handle stroke colour, and three pencil-thin vertical
  gripper lines 2 pt apart, like a fader cap. Laid out in physical pixels with an odd width
  so the middle gripper is centred. egui's own rail and handle are made transparent; we paint
  the groove (dark: egui's rail colour; light: `groove` with an outline) and the cap.
- Mouse wheel 0.5 dB a notch, double-click 0 dB, right-click a snug menu: a `dim` line "When
  boosting above 0 dB", then Soft Clip / Hard Clip.

**Playback keys** (`src/app/keys_ui.rs`). **[Liam 2027-01-02]** "Just like how we have it on the
iPhone": previous, play / pause, stop, next, in the phone's order and shapes. Decided by Claude:

- They stand between the format and the volume, 22 px each, and never move: Next can be clicked
  again and again while the times and the format beside it change. (The phone has them left of the
  time.) They are always there, also with nothing playing.
- The play key shows what a click does, as on the phone: ‖ while a sound plays, else ▶. (Until
  then a ▶ ‖ ■ before the time showed the state.) While a file loads it stays as it was, so
  nothing flashes.
- `dim`, like the rest of the bar; `text` under the pointer, which is a pointing hand. Pressed, the
  key flashes (§3 rule 8).
- A click takes the keyboard from the search box, like a click on a row.

**[Liam]** The icons are painted (`paint_transport`), not font glyphs, so they
match: all `TRANSPORT_H` (9 pt) tall, about the digits' height, the square a little smaller;
bars and square on whole pixels. The glyph ‖ was thin and short next to ▶. Clicking the
times jumps the list to the playing file. While a new file loads, the old status stays up, so
nothing flashes.
**[Liam 2027-01-02]** The ▶ and the time stand still while it counts: each digit of the times has
a cell as wide as the widest digit, in whole pixels (`struct Times`). Laid out as one
right-aligned text, Segoe UI's kerning changed its width with the digits, and all of it, the ▶
too, flickered sideways. Any text that counts beside something else needs the same.

### Menus and pop-outs

**[Liam]** The border sits snug round the text: `menu_margin` 3×2 px (egui's default 6 was too
roomy). Radius 2, widgets radius 1, `hover` fill. **[Liam 2026-12-27]** Menu text is 11 px (10 was "slightly too small"), tick boxes and radio buttons in menus 12 px (egui's 14 was "slightly too big")
Semilight: the bar, and (Claude's reading of that) every menu, also the volume's right-click menu and
Ctrl+P's (`fn menu_style`). **[Liam]** Help > Search Syntax is a thin
pop-out, not a window: an `Area` hung under the Help menu in the menu frame, no title bar, two
side-by-side columns (Search | Keys and mouse) of rows in the menus' 11 px Semilight [Liam 2026-12-27]: `dim` section label, key in `text`,
a 2–4 word description in `dim`. Esc or any click outside closes it. Keep its wording terse; it
must stay a small box. **[Liam]** "Reset Folders to Defaults" lives in the Help menu.

The menus, in order:

| Menu | Items |
|---|---|
| File | Folders…, Bookmarks…, Playlists…, Export for Phone…, Phone Sync…, Rebuild Index, Exit |
| Search | Match Case, Match Path, Enable Regex (checkboxes) |
| Playback | Autoplay on Select, Autoplay Next, **[Liam]** Shuffle Playlist, Loop Playlist (2026-12-23: playlist views only; shuffle changes the order played, never the order shown), a line, Loop, Crossfade Loop (checkboxes); Output ▸ (radio buttons: Windows Default, a line, then each device by name, numbers in order: "Analog (3+4)" before "Analog (11+12)"; a chosen device that's unplugged is listed last as "Name (not connected)"). Picking one closes the menu and the status bar says "Output: Name" |
| View | Dark; Classic Dark (greyed out unless Dark is on): the dark colours from before 2026-11-26, `DARK_CLASSIC`: `list_bg` and `search_bg` `#1F1F1F`, `frame_bg` and `scroll_track` `#2B2B2B`, the rest as Dark. Colour changes to Dark don't touch it. Then Spectrum (also Ctrl+E) and Album Artwork (also Ctrl+Shift+E), both off by default: what stands above the waveform, one or the other (see *Spectrum analyser*, *Album artwork*) |
| Help | Search Syntax, Reset Folders to Defaults |

An item ending in "…" opens a window. A checkbox whose effect isn't obvious carries hover text
that says what it does and what "off" means ("Off: the loop repeats sample-exact"). When two
options can conflict, the hover text says which wins ("Loop wins").

### Dialogs (Folders, Bookmarks)

Plain egui window, not collapsible, not resizable, sized to its content (`auto_sized()`).
**[Liam]** Semilight 13 px title, centred over the whole window. One short `dim` 12 px line under
it ("Indexed"), then 4 px space. List entries in 12 px with a × square in front of each, rows
2 px apart, scrolling after 220 px. **[Liam]** Folders has a second 13 px square after each
folder, a tick (`tick_square`, 2026-12-23): ticked, the folder is indexed; cleared, it stays
listed in `dim` and is not indexed or searched, also when it lies inside a folder that is
ticked (2026-12-23, Liam unsure how it feels in practice). Adding a folder that is listed
but unticked ticks it. The ticks stand in one column, its right side
on the + square's. 6 px space, then one row: "Browse…" button, the "…" entry box
(74 px), the + square. **[Liam]** The window ends 9 px past the + square: a right inner margin
of 8 plus the 1 px border. No action buttons at the bottom; changes apply at once.

**[Liam]** Bookmarks is the Folders window's twin (same frame, header line "Ctrl + key", same
last row, `folder_entry_row`). Each row has a second 13 px square after the ×: the bookmark's
key digit (1–9, 0 for Ctrl+0; "·" in `dim` for none). Clicking it opens a snug menu of
Ctrl+1 … Ctrl+0 and None.

**[Liam 2026-12-25, from a mock-up]** Export for Phone is the Playlists window's twin: no header
line (it had "Ticked playlists are copied" until 2026-12-26, §2 item 7), a tick square in front
of each playlist (its name `dim` when unticked, its count in 11 px grey), "Folder" and the same
last row, then 6 px, one grey 11 px line ("15 files · 518 MB · 1 missing"; "Copying 4 of 9 · 96
of 212 MB" while it copies; how it went afterwards) and one
text button, "Export", which reads "Stop" while it copies. It is the one dialog with an action
button: a copy of that size needs a start. The status bar says "Exported 9 files, 212 MB" when
it is done.

**[Liam 2026-12-26, from a mock-up he corrected four times]** Phone Sync has the same playlist
rows (the ticks are shared with Export for Phone), 6 px, then a tick square and "Phone Sync" in
white, **the square on the left in one column with the playlists' ticks** ("The checkbox for
phone sync should be on the left, like all the other checkboxes in that menu"). Ticked, below
it in grey 11 px: what the ticks come to ("15 files · 518 MB"), 4 px, then one row a phone:
its name in white, its state in grey ("8 of 15 · 208 of 518 MB" while it syncs, "synced 07:46"
after, the date on another day) and a × square that unpairs it. While a phone can pair: "Code
445 431" in white and the PC's address in grey ("192.168.0.80:47816"), nothing else; otherwise a
"Pair…" button, with "5 wrong codes" in grey above it when pairing closed itself. No headings,
no instructions (§2 item 7). The body is never narrower than the title bar (§9 trap 14).

Playlists is their twin too: header line "Click to search · Ctrl+P adds", then one 12 px row
per playlist (its name, clickable, then its file count in `dim`), then a `dim` "Folder" line,
the folder, and the same last row (`folder_entry_row`) to move it.

**[Liam 2026-12-27] The phone's sync panel** (`ios/TotemsProof/SyncPanel.swift`) has two headings,
"Pc id" over the PC's name and "Pc Playlists" over the ticked playlists, written just so. They are
Grenze Gotisch 200 at 18, the file names' face and size, in `dim` grey. The names under them are
Regular 12 in `text` white, with each playlist's file count at the right, 12 in `dim`. "Heading
should be grey, and playlist name should be white." This is the phone only: he has not asked for
it in the PC's Phone Sync window, which has no headings.

**Ctrl+P's menu** is a pop-out (`Area` in the menu frame) hung under the selected row's name:
a `dim` line "Add to" (Ctrl+Shift+P: "Add 1,234 to"), then the playlists and "New…" as
menu items (11 px Semilight like every menu, 4 px inset, 18 px high, `hover` fill on the
highlighted one, as wide as the longest name). ↑ ↓ and Enter work without the pointer; "New…"
turns into a 140 px entry box ("Name, then Enter"), in the menu's own font. Esc or a click outside
closes it.

## 8. Interaction conventions

| Input | Behaviour |
|---|---|
| Type | Search updates on every keystroke; latest query wins. Typing (or paste, Backspace, Delete) while the list has focus goes back to the search box |
| ↑ ↓ PgUp PgDn, Ctrl+Home/End | Move selection; plays it if Autoplay is on. Home/End without Ctrl too, while the list has focus |
| Ctrl+↑ / Ctrl+↓ | Top of list / next file with a different name |
| Enter, double-click | Play from start (or the selection) |
| Space | Play / pause. **[Liam]** A click on the waveform takes the keyboard from the search box like a click on a row does (`list_focus`), so Space never types a space after it |
| ← → (Shift) | Seek 1 s (5 s) |
| Ctrl+← | Back to the start of the selected file (stays paused if paused), from the list or the search box |
| Esc | Closes Help, else stops, else clears the waveform selection, else back to search |
| Ctrl+1 … Ctrl+0 | Bookmarked folder into the search box, caret at the end |
| Ctrl+P / Ctrl+Shift+P | Add the selected files (every selected row, in list order) / every result to a playlist (menu) |
| Tab after `pl:` | Fill in playlist names (instead of switching to the list) |
| Delete, Ctrl+Z, Alt+↑ ↓ | In a `pl:` search: out of the playlist, put back, move. **[Liam]** Delete takes every selected row, and one Ctrl+Z puts them all back. Delete and Ctrl+Z only while the list has focus (in the search box they edit text) |
| Tab | Toggle search ↔ list |
| Ctrl+E, Ctrl+Shift+E | Spectrum analyser, album artwork on / off |
| Ctrl+F, Ctrl+L, F3 | Back to search, query selected |
| Ctrl+click a row (not its Path cell) | In or out of the selection. In: it becomes the current row and plays. The last selected row stays |
| Shift+click, Shift+↑ ↓ | Select from the anchor row to this one, which becomes current and plays |
| Ctrl+A, list focused | Select every result (in the search box: the text) |
| Ctrl+C | Copy full path; several rows: every path, quoted, a space between, in list order (status bar confirms) |
| Ctrl+click Path cell | Open Explorer with the file selected and bring it to the front (pointing-hand cursor while Ctrl is held over it) |
| Right-click Name cell | Copy the file's path; all selected paths if it's one of several selected rows (status bar confirms) |
| Right-click Path cell | Copy the folder path (status bar confirms) |
| Playback keys in the status bar | Previous / next: plays the row above / below the file that plays (at rest: the selected one), Autoplay on or not; in a playlist view round the ends with Loop Playlist, and by Shuffle Playlist (Previous goes back the way it came). Play / pause: what plays, else the selected file. Stop: as Esc |
| Click the times in the status bar | Select and scroll to the playing file |
| Drag a row in a playlist's own order | **[Liam]** Move it, or every selected row, in the playlist. Ctrl+Z puts it back |
| Click `#` over the gutter | Back to the playlist's own order |
| Drag a row out | Copy the file to the drop target. **[Liam]** From one of several selected rows: all of them (most 1,000), and they stay selected |
| Click waveform / its first or last 12 px | Seek there / to 0:00 or the end. **[Liam]** Inside the selection it plays from there and keeps the selection (still stops or loops at its end); outside, it clears it |
| Drag on waveform | Select; plays the selection on release (under 3 px counts as a click) |
| Drag from inside a selection | Drag it out as a WAV, named `Name [0.5-1.7].wav` (one decimal, **[Liam]**) |
| Right-drag waveform | **[Liam]** A new selection, from anywhere (inside the old one too) |
| Ctrl+drag waveform | **[Liam]** Scrub: plays from the press, 12 dB quieter while dragged (the selection is kept) |
| Right-click waveform | Seek, keeping the selection |
| Drag waveform's top edge | Resize the strip, 32–400 px |

Conventions behind the table:
- Confirm silent actions in the status bar (copied path, export errors). Never use a modal for
  information.
- Cursors tell you what a click will do (pointing hand, text beam, grab, resize).
- A toggle that changes how clicks behave (Autoplay) has hover text that names both modes.
- An action that opens another app (Explorer) must bring that app's window to the front. Liam
  flagged one that opened behind Totems.

## 9. Building it in egui 0.37 (traps we hit)

```rust
ctx.all_styles_mut(|s| {
    s.spacing.item_spacing = Vec2::new(6.0, 0.0);
    s.spacing.interact_size.y = 18.0;
    s.spacing.menu_margin = egui::Margin::symmetric(3, 2);   // egui: 6
    s.spacing.button_padding = Vec2::new(4.0, 1.0);          // egui: 8×2
    let light = FontFamily::Name("light".into());             // Segoe UI Semilight
    s.text_styles.insert(TextStyle::Button, FontId::new(12.0, light.clone())); // buttons in windows
    s.text_styles.insert(TextStyle::Heading, FontId::new(13.0, light));        // window titles
    s.interaction.selectable_labels = false;          // list text must not be selectable
    s.text_styles.insert(TextStyle::Body, FontId::proportional(13.0));
    let mut scroll = egui::style::ScrollStyle::solid(); // always-visible, not floating
    scroll.bar_width = 8.0;
    scroll.handle_min_length = (scroll.handle_min_length * 1.3).round();
    scroll.fade.strength = 0.0;                        // see trap 1
    s.spacing.scroll = scroll;
});

// Menus are smaller: 11 px Semilight. `style` is the bar's, `config` what drops down from it.
egui::MenuBar::new().style(menu_style).config(MenuConfig::new().style(menu_style)).ui(ui, |ui| ...);
egui::Popup::context_menu(&resp).style(menu_style).show(|ui| ...);
```

1. **Scroll areas fade their edges.** egui 0.37 dims the first and last visible rows of any
   scrolled area (`ScrollFadeStyle`, strength 0.5). That made the top row look dimmer.
   Set `scroll.fade.strength = 0.0`.
2. **The hidden caret still blinks.** Hiding egui's caret with `text_cursor.stroke =
   Stroke::NONE` leaves its blink timer running, so the app wakes up to 4 times a second out of
   phase with your own caret. Also set `text_cursor.blink = false`.
3. **Snap hairlines to physical pixels.** `x = ((x * ppp).round() + 0.5) / ppp` and a stroke of
   `1.0 / ppp`. Otherwise "1 px" lines blur to 2 soft pixels at 125–150 % scaling.
4. **egui's table scrolls smoothly; we don't.** Hide egui's bar
   (`ScrollBarVisibility::AlwaysHidden`), take wheel events in `raw_input_hook` and turn them
   into row steps, then set `vertical_scroll_offset(top_row * ROW_H)` each frame. If the offset
   ever lands off the row grid (window resize), floor it and repaint once.
5. **Custom frames ignore `.margin()`** on `TextEdit`: put the padding on the `Frame`. **And a hint
   ignores `.font()`**: it is drawn in the body's 13 px. Give it its own (`RichText::font`).
6. **Cells clip to their own rect**, so outlines that span cells (heading borders) must be
   painted after the table, from rects you saved during layout.
7. **Repaint on purpose.** Workers call `request_repaint` when results arrive. While playing,
   use `request_repaint_after` sized so the playhead moves one pixel per frame (16–100 ms),
   capped at the time left in the sound. Never repaint from a real-time audio thread.
8. **Paint markers into padding** (▶ in `NAME_PAD`) so state changes never shift text sideways.
9. **egui centres a window title between the left edge and the × button**, so it sits left of
   centre. Put an invisible square spacer atom (as wide as the ×, one heading row high) before
   the title to balance it.
10. **Never touch the style inside `ctx.fonts_mut`.** Calling `ctx.global_style()` (or anything
    else that locks the context) inside the closure deadlocks the UI thread. Opening Folders
    froze the app this way. Resolve the `FontId` first, then call `fonts_mut`.
11. **`resizable(false)` doesn't size a window to its content.** It keeps egui's 320 px
    default width. Use `auto_sized()`.
12. **egui remembers window and panel sizes by id.** After you change a window's layout, give it a
    new id (`"folders-v2"`), or the size saved from the old version comes back. The waveform's
    panel went from `"wave"` to `"waveform"` on 2026-12-27 for that: 72 px for everyone, once.
13. **egui_extras column resize lines and egui panel resize edges** use
    `widgets.{noninteractive,hovered,active}.bg_stroke` (table) and
    `noninteractive.bg_stroke` / `hovered.fg_stroke` / `active.fg_stroke` (panel), unsnapped,
    at 1 pt (a 2 px blur at 150 %), and the table's sit a pixel off the heading outlines. Set
    them to `Stroke::NONE` on the table's child `Ui` (or around the panel's `show`, then restore
    the style), and paint snapped lines yourself. (If a line ever needs hover/drag state, read it with
    `ctx.read_response(id)`: table `scope_id().with(IdSalt::new(salt)).with("resize_column").with(i)`,
    panel `scope_id().with_salt(IdSalt::new(salt)).with("__resize")`.)

14. **A title bar is as wide as its title needs, even over a narrower body**: a window with
    little in it gets a title bar that sticks out past its frame. Give the body that width
    (`ui.set_min_width`; Phone Sync: the title's width + two title squares + 24).
15. **eframe 0.37 shows every window after its first frame** (`with_visible(false)` only lasts
    until then) **and restores the saved window place even with `persist_window: false`.** A
    copy that must not appear where the real one was needs settings with no `window` entry and
    a position of its own (`TOTEMS_PREVIEW`, `TOTEMS_PREVIEW_AT`; `docs/ARCHITECTURE.md`,
    "Saved settings").
16. **Two faces side by side don't share a baseline.** egui centres each one's line, and the lines
    differ in height. In one text (a name with a Japanese word) give the fallback a `FontTweak`:
    `scale` until its letters are as high, then `y_offset` until its feet are on the line, found by
    measuring (`fonts::Face`). Between texts (a name and its path) place both by their baseline
    yourself (`fn on_line`), on a whole pixel.
17. **egui caches a font by its name.** The same file with another tweak needs another name
    (`"msyh in names"`), or the first tweak is used for both.
18. **A tweak moves the ink, not the glyph's `pos`.** To find the baseline of a text ask a letter of
    the font's own face, not one from a fallback.
19. **Half a pixel is a coin toss.** Two texts centred in the same row, one by egui and one by hand,
    stood a pixel apart at 100 and 175 %. Let egui place both, or snap both. And at 150 % rows of
    19 px are 28 and 29 pixels high in turn: a mark centred in each jumps a pixel from row to row.
    Place it from the row's baseline (`fn beside_line`).

## 10. Things Liam rejected (don't bring back)

- MS Shell Dlg / Tahoma / Microsoft Sans Serif: "too blobby and thick".
- A scroll bar that only appears on hover, or one wider than it needs to be to line up. (It
  was 8 px; Liam asked for 12 on 2026-11-21, as wide as the gutter.)
- egui's default 2 px, full-line-height caret, and any caret that touches the box border.
- Text entry boxes with egui's default frame: roomy padding, body-size text, or no visible box.
- Prose in an entry box hint (use "…").
- A line that describes what a window or a control does, and a control named by a sentence
  ("Ticked playlists go to the phone", "Phones can sync"; 2026-12-26, §2 item 7).
- On the phone's sync panel (2026-12-27): headings in Jacquard 12 ("It doesn't quite look right"),
  white headings over grey names, and "Sync with PC" and "Ticked on the PC" as the headings.
- A big titled Help window with long descriptions (2026-11-20: "not working for me visually").
- "Remove" and "Add" text buttons, wide button padding, and bold or oversized button and title
  text (2026-11-21).
- Bold search matches ("too bold and thick, too bright").
- Dialogs wider than their content, or with a "Reset to Defaults" button inside them.
- Rows that look different from each other (the fade, stripes).
- Divider and edge lines that light up on hover or drag (2026-11-21): the cursor is enough.
- Grey or soft column dividers, and hover lines that are thicker than, or off by a pixel from,
  the heading dividers (2026-11-21).
- Grey beside the waveform, and black lines at the sides of the waveform and the list
  (2026-12-27; since 2026-11 they had been there at his word, which this replaces).
- A blue waveform ("a block of bright blue", 2026-12-26), and blue headings (2026-12-27).
- File names in Segoe UI with matches in its Semibold (2026-12-27).
- A blue or grey search box outline (2026-11-21: "make the border around the search bar pencil
  thin black").
- Lines that nearly line up: a search box one pixel short of the list's edge, a scroll bar with a
  gap beside it.
- A square, orange crown on the playhead (2026-12-26: a white play mark), and one that floats below
  the waveform's top line.
- "…" at the end of a name that is cut short (2026-12-26: it fades out).
- ▶ flashing for a file that ends or fails at once.

## 11. How to work with Liam on UI

1. Change one visible thing at a time and show it in the running app. On Windows, build the
   preview and drive it (`CLAUDE.md`, "Environment notes"): never start a copy of Totems on his own
   folders. Screenshots beat descriptions.
2. Check the screenshot against §2 before sending it. If any item fails, fix it first.
3. When he marks a screenshot (red arrows, a red line, a green box for "I like this"), match the
   mark to the pixel. A red line is an edge to hit; green means don't change it.
4. Before changing anything marked **[Liam]**, ask. Those are his decisions, not defaults.
5. When he reports a visual glitch, find the cause in the framework source before working
   around it. The dim top row was egui's fade, not our colours.
6. Keep the reply short: what changed, how to see it, one next step. He reads in ADHD mode.
   Give full absolute paths for any file he should open.
7. Record new decisions here, marked **[Liam]**, in the same commit as the code.

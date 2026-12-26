// C interface to totems-core (ios/ffi/src/lib.rs). Strings are UTF-8; text
// that is returned is freed with totems_string_free.
#ifndef TOTEMS_H
#define TOTEMS_H
#include <stddef.h>
#include <stdint.h>

typedef struct Totems Totems;

typedef struct {
    uint64_t index_version; // goes up with every new index: search again
    uint32_t files;         // files in the index
    uint8_t scanning;       // 1 while a scan runs
    uint8_t state;          // 0 idle, 1 playing, 2 paused, 3 ended
    uint8_t loading;        // 1 until the audio asked for has started
    uint8_t undo;           // 1: a removal from a playlist can be undone
    double position;        // seconds
    double duration;        // seconds; 0 if not known
    uint32_t seq;           // the number of the search that `row` is a row of
    int32_t row;            // the selected file's row; -1 if it isn't in those results
    uint32_t shown;         // goes up when another file is selected: totems_shown
    uint32_t playlists;     // goes up when the playlists change: search again
    uint8_t playlists_ready; // 1 once the playlist folder has been read
    uint32_t selected;      // how many files are ticked
    uint32_t selection;     // goes up when the ticks change: totems_selected
} TotemsStatus;

// Index `root`, keep playlists in its "Playlists" folder, and open the audio
// output. On iOS, set the AVAudioSession category and make it active first.
// NULL if `root` isn't UTF-8.
// Files, folders and playlists copied into `root` later are found by
// themselves, within about a second of the copying pausing (10 s if it
// never does): nothing watches the files, the folders' dates are looked at
// twice a second.
Totems *totems_start(const char *root);
// As totems_start, with the output at rest from the start, as after
// totems_output_rest: on an iPhone the app that opens takes the audio from
// no other until it plays. totems_output_wake before the first sound, with
// the session active; a file played without it says it plays and stands still.
Totems *totems_start_resting(const char *root);
// 0: the app is no longer in front, and nothing is looked at; 1: it is
// again, and the folders are looked at at once. In front at the start.
void totems_front(Totems *t, int32_t on);
void totems_free(Totems *t);

// Call from the main thread, 10 times a second or more: reopens the output
// after a route change, plays the next file when one ends (Autoplay Next,
// Shuffle Playlist, Loop Playlist), takes in playlists read in the
// background, and fills `out`.
void totems_poll(Totems *t, TotemsStatus *out);

// Totems' query language. "error\t<why>", or
// "ok\t<found>\t<microseconds>\t<seq>\t<missing>" followed by a field for each
// playlist all the results come from (a pl: search; they are in playlist
// order then), and one line a file for the first `limit`: "<name>\t<folder>",
// and in a pl: search "\t<place>" after it: the file's place in its playlist,
// from 1 (empty if none of the playlists shown holds it).
// `missing`: files of those playlists that aren't there. May be called off
// the main thread.
char *totems_search(Totems *t, const char *query, uint32_t limit);
// More rows of search `seq`, the same lines; NULL after another search.
char *totems_rows(Totems *t, uint32_t seq, uint32_t from, uint32_t count);

// Play row `row` of search `seq` and select it. 0 if there is no such row,
// or there has been another search since.
int32_t totems_play(Totems *t, uint32_t seq, uint32_t row);
// Several files at once, for the playlist commands. Tick row `row` of search
// `seq` and play it (the desktop's Ctrl+click), or untick it if it is
// ticked. 1: ticked now, 0: not, -1: no such row, or another search since.
// Files stay ticked through other searches, in the order they were ticked.
// While any is ticked, a file that ends is not followed by the next.
int32_t totems_select(Totems *t, uint32_t seq, uint32_t row);
void totems_select_clear(Totems *t);
// The ticked rows of search `seq`, a line each; NULL after another search.
char *totems_selected(Totems *t, uint32_t seq);

// The row below (`forward` 0: above) the selected file; with none in the
// list, the first. In a playlist view it follows Loop Playlist round the
// ends and Shuffle Playlist's order.
void totems_step(Totems *t, int32_t forward);
void totems_stop(Totems *t);
// On an iPhone, after another app took the audio (an interruption) and the
// session is active again: start the output, which the system stopped.
// Nothing happens if it runs. 0 if it would not start.
int32_t totems_output_wake(Totems *t);
// On an iPhone, when nothing plays: stop the output, so that the session can
// be made inactive and the audio is another app's to take without a wait.
// totems_output_wake starts it again. 0 if it would not stop.
int32_t totems_output_rest(Totems *t);
// Pause, or go on. At the end, or stopped: play the selected file from its start.
void totems_toggle_pause(Totems *t);
// Go to `secs` in the selected file. Stopped or at its end, it plays from there.
void totems_seek(Totems *t, double secs);
// 1 while a finger is on the waveform: a file that ends then waits for 0
// before the next one plays.
void totems_hold(Totems *t, int32_t on);
// "<name>\t<folder>" of the selected file (the one last played); NULL if none.
char *totems_shown(Totems *t);

// The desktop's Playback menu: 0 Autoplay Next, 1 Shuffle Playlist, 2 Loop
// Playlist (both in playlist views only), 3 Loop, 4 Crossfade Loop. All off
// at the start.
void totems_set_option(Totems *t, uint32_t option, int32_t on);

typedef struct {
    uint32_t filled; // columns filled so far, from the left
    uint8_t done;    // the whole file has been read
    uint8_t failed;  // no preview
    double duration; // seconds, as read (the header's until done); 0 if not known
} TotemsWave;

// The waveform of the selected file, the whole file across `columns`:
// `minmax` takes a (min, max) pair of -1..1 for each, and `loud` how loud each
// is (its RMS, 0..1; a full-level sine reads 0.71). Ask again until `done`.
void totems_wave(Totems *t, float *minmax, float *loud, uint32_t columns, TotemsWave *out);

// 0 is full level, as the file is (the start-up level).
void totems_set_volume_db(Totems *t, float db);

// Playlists: .m3u8 files in <root>/Playlists, as the desktop's, but with the
// files written from that folder ("../Kicks/a.wav"), since an app's folder
// moves. "ok\t<folder>" ("waiting", "failed": not read yet, nothing can be
// edited), then a line a playlist: "<name>\t<files>\t<its search>".
char *totems_playlists(Totems *t);
// Read the folder again. Not needed after files in it changed: that is seen.
void totems_playlists_reload(Totems *t);
// Add the ticked files, in the order ticked, and untick them (none ticked:
// the selected file; `all` 1: every result of the latest search) to the
// playlist called `name`, made if there is none. 0: nothing was done.
int32_t totems_playlist_add(Totems *t, const char *name, int32_t all);
// In a playlist view: take the ticked files (none ticked: the selected
// file, if it is in the list) out of the playlists shown; one undo puts
// them all back. Move swaps the selected file with the row above (`up` 1)
// or below.
void totems_playlist_remove(Totems *t);
void totems_playlist_undo(Totems *t);
void totems_playlist_move(Totems *t, int32_t up);
// In a playlist view in the playlist's own order: take row `from` of search
// `seq` out and put it where row `to` is (both of one playlist). 1 if it
// was done: the rows between have moved by one, and each place in the
// playlist has the row that now stands there. 0 after another search, while
// the view is by name, or for rows of two playlists (a notice says so).
int32_t totems_playlist_move_to(Totems *t, uint32_t seq, uint32_t from, uint32_t to);
// A playlist view by name (1) or in the playlist's own order (0, as at the
// start). Search again after it.
void totems_playlist_order(Totems *t, int32_t by_name);

// What the last command has to say, once: "info\t<words>" or
// "error\t<words>"; NULL if nothing.
char *totems_notice(Totems *t);
// Why the current file or the output failed; NULL if nothing did.
char *totems_error(Totems *t);
void totems_string_free(char *s);

// Phone Sync: one sync with the PC, as the core's sync::phone does it. The
// app moves the bytes and nothing else. In this order: plan (changes
// nothing), clear, place once per fetched file, finish (also after a stop).
typedef struct TotemsSync TotemsSync;

typedef struct {
    uint64_t fetch_bytes;
    uint64_t remove_bytes;
    uint32_t fetch;           // files to fetch
    uint32_t remove;          // files sync wrote that the PC no longer lists
    uint32_t remove_named;    // of those, named by a playlist made on the phone
    uint32_t replaced;        // playlists whose files were changed on the phone: the PC's files come back (an order given on the phone stays)
    uint32_t dropped;         // sync's playlists the PC no longer offers: they go
    uint32_t dropped_changed; // of those, changed on the phone since
    uint32_t missing;         // files the PC can't read now: the phone's stay
    uint32_t there;           // files here already, as the PC has them
    uint32_t unplaceable;     // names this phone can't take
    uint32_t nothing;         // 1: a sync would change no file and no playlist
} TotemsSyncTodo;

typedef struct {
    uint32_t placed;    // files fetched and in the tree
    uint32_t removed;
    uint32_t left;      // to fetch and not placed: failed, or not reached
    uint32_t playlists; // the PC's playlists now on the phone
} TotemsSyncDone;

// `manifest`: what GET /v1/manifest gave. `root`: the indexed folder.
// `kept`: the file of what sync itself wrote, outside `root`. NULL, and
// why in `*error` (free it), if the manifest can't be read.
TotemsSync *totems_sync_plan(const uint8_t *manifest, size_t len, const char *root, const char *kept, char **error);
void totems_sync_todo(const TotemsSync *s, TotemsSyncTodo *out);
// A line each. 0: the PC's playlists, "<name>\t<lines>". 1: the replaced
// playlists. 2: the dropped ones changed here. 3: the unplaceable names.
// 4: the PC's name.
char *totems_sync_names(const TotemsSync *s, uint32_t which);
// The files to fetch from `from` on, `max` at most: "<id>\t<bytes>" each,
// for GET /v1/file/<id>.
char *totems_sync_fetch(const TotemsSync *s, uint32_t from, uint32_t max);
// Before the first place: removes what the PC no longer lists. How many.
uint32_t totems_sync_clear(TotemsSync *s);
// A fetched file, in a temp file on the same disk: checked, dated and moved
// into the tree. NULL if it was; else why not (free it), `tmp` left alone.
// From any thread.
char *totems_sync_place(TotemsSync *s, const char *id, const char *tmp);
// Writes the playlists, naming what is there. The first thing that went
// wrong (free it), or NULL.
char *totems_sync_finish(TotemsSync *s, TotemsSyncDone *out);
void totems_sync_free(TotemsSync *s);

// Watch for a stall from now on, for an app that polls 30 times a second:
// when totems_poll has not returned, or has not been called, for 2 s, a line
// in the file `report` (and on stderr) says which, where poll was and which
// call took the engine's lock last; another line when it goes on.
void totems_watch(Totems *t, const char *report);

// The spectrum analyser (the desktop's View > Spectrum), worked out by
// totems-core: the app only draws it.
typedef struct {
    uint32_t band;  // of 150, evenly spaced in pitch from 30 Hz to 16 kHz
    float x;        // how far across the plot its box is, 0 to 1
    float row;      // how many steps lower than the first box it hangs, 0 to 2
    float hz;
    char note[8];   // "A-4", "C#5"
} TotemsCallout;

// The tick. Off costs the audio callback nothing.
void totems_spectrum_on(Totems *t, int32_t on);
// One frame at `now` (seconds on a clock that only goes forward). `apart`:
// the least bands between two callouts that the boxes need (0: the least
// there is). `curves`: room for 4 * 150 heights, 0 to 1 of the plot: the
// curve, the peak line, where the curve was a moment ago and a moment before
// that. `callouts`: room for 3; `*count` how many there are. Returns 1 while
// the next frame will look different, 0 when it won't (stop asking until
// the state or the file changes), -1 while the tick is off.
int32_t totems_spectrum(Totems *t, double now, uint32_t apart, float *curves, TotemsCallout *callouts, uint32_t *count);

// The selected file's picture as it is stored in the file (a JPEG, a
// PNG...), `*len` bytes, or NULL if it has none: the front cover if the file
// names one, else its first picture. `*shown`: the selection it was read
// for (TotemsStatus.shown), to drop an answer that comes after the selection
// has moved on. It reads the file: not for the main thread. Free it with
// totems_bytes_free.
void *totems_artwork(Totems *t, size_t *len, uint32_t *shown);
void totems_bytes_free(void *bytes, size_t len);

// Write four short test sounds into `dir`. Returns how many were written.
int32_t totems_seed_demo(const char *dir);

#endif

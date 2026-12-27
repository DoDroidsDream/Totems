//! The results on show, the ticks, and what plays next: the desktop's rules
//! (src/app.rs `autoplay_next`), with the choosing itself in the core.

use super::*;

impl Inner {
    pub(super) fn say(&mut self, text: impl Into<String>) {
        self.notice = Some((false, text.into()));
    }

    pub(super) fn fail(&mut self, text: impl Into<String>) {
        self.notice = Some((true, text.into()));
    }

    pub(super) fn entry_path(&self, row: usize) -> Option<PathBuf> {
        let ix = self.index.as_ref()?;
        Some(ix.full_path(*self.rows.get(row)? as usize))
    }

    pub(super) fn row_of(&self, path: &Path) -> Option<usize> {
        let id = self.index.as_ref()?.find(path)?;
        self.rows.iter().position(|&x| x as usize == id)
    }

    /// In a playlist view: the place of each of rows `from..to` in its
    /// playlist, from 1 (the first of the playlists shown that holds it; 0
    /// if none does). Elsewhere nothing.
    pub(super) fn places(&self, from: usize, to: usize) -> Vec<usize> {
        let Some(ix) = self.index.as_ref().filter(|_| !self.lists.is_empty()) else { return Vec::new() };
        // The first of a file named twice counts, as `Playlist::index_of` has it.
        let maps: Vec<std::collections::HashMap<String, usize>> = (self.lists.iter().filter_map(|n| self.pls.get(n)))
            .map(|l| l.paths.iter().enumerate().rev().map(|(i, p)| (playlist::key(p), i + 1)).collect())
            .collect();
        let to = to.min(self.rows.len());
        let rows = self.rows[from.min(to)..to].iter();
        rows.map(|&id| maps.iter().find_map(|m| m.get(&playlist::key(&ix.full_path(id as usize))).copied()).unwrap_or(0)).collect()
    }

    /// A playlist view by name (`on`), or in the playlist's own order.
    pub(super) fn order_by_name(&mut self, indexer: &Indexer, on: bool) {
        if self.by_name != on {
            self.by_name = on;
            self.search_again(indexer);
        }
    }

    /// Select `path`. If its waveform is kept, it is on its way from here on.
    pub(super) fn show(&mut self, path: PathBuf) {
        if self.shown.as_ref() != Some(&path) {
            if let Some((ix, i)) = self.index.as_ref().and_then(|ix| Some((ix, ix.find(&path)?))) {
                self.fetch.ask(&path, (ix.size[i], ix.mtime[i]));
            }
            self.shown_gen += 1;
            self.shown = Some(path);
        }
    }

    /// What the player says of its file, once it has opened it; with the
    /// length the file turned out to have, if that is known. The player goes
    /// by that too from its first word on, not by the header's until the
    /// waveform is asked for again. (Played again, a file starts from its
    /// header anew.)
    pub(super) fn info(&self) -> Option<Info> {
        self.player.info()?;
        if let (Some((of, frames)), Some(now)) = (&self.length, &self.player.current)
            && now.path == *of
        {
            self.player.correct_length(*frames);
        }
        self.player.info()
    }

    pub(super) fn play_row(&mut self, row: usize) -> bool {
        let Some(path) = self.entry_path(row) else { return false };
        self.show(path.clone());
        self.row = Some(row);
        self.player.play(path, 0.0);
        true
    }

    /// Tick row `row` and play it (the desktop's Ctrl+click), or untick it.
    /// Whether it is ticked now.
    pub(super) fn toggle_tick(&mut self, row: usize) -> Option<bool> {
        let path = self.entry_path(row)?;
        self.multi_gen += 1;
        if let Some(i) = self.multi.iter().position(|p| *p == path) {
            self.multi.remove(i);
            return Some(false);
        }
        if self.multi.len() >= MAX_PLAYLIST_ADD {
            self.fail(format!("Too many files selected (most is {})", fmt_int(MAX_PLAYLIST_ADD)));
            return Some(false);
        }
        self.multi.push(path);
        self.play_row(row);
        Some(true)
    }

    pub(super) fn clear_ticks(&mut self) {
        if !self.multi.is_empty() {
            self.multi.clear();
            self.multi_gen += 1;
        }
    }

    /// The rows of the latest search that are ticked.
    pub(super) fn ticked_rows(&self) -> Vec<usize> {
        let Some(ix) = self.index.as_ref().filter(|_| !self.multi.is_empty()) else { return Vec::new() };
        let ids: HashSet<usize> = self.multi.iter().filter_map(|p| ix.find(p)).collect();
        self.rows.iter().enumerate().filter(|(_, id)| ids.contains(&(**id as usize))).map(|(row, _)| row).collect()
    }

    /// Take in what a search found.
    pub(super) fn found(&mut self, text: &str, index: Arc<Index>, found: query::Found) {
        // The same rows again (the playlists changed, this search's didn't)
        // keep their number: a tap on one of them still counts.
        let same = self.index.as_ref().is_some_and(|old| Arc::ptr_eq(old, &index)) && self.rows == found.ids && self.lists == found.lists;
        self.query = text.to_owned();
        self.index = Some(index);
        (self.rows, self.lists, self.missing) = (found.ids, found.lists, found.missing);
        if !same {
            self.seq += 1;
        }
        self.row = self.shown.clone().and_then(|p| self.row_of(&p));
    }

    /// The latest search again, at once: the playlists have changed, and the
    /// next command goes by the rows as they are now.
    pub(super) fn search_again(&mut self, indexer: &Indexer) {
        let text = self.query.clone();
        if let (Some(ix), Ok(q)) = (indexer.index(), Query::parse(&text, &Options::default())) {
            let found = query::search_in(&ix, &q, sort_for(&text, self.by_name), true, &self.pls);
            self.found(&text, ix, found);
        }
    }

    /// Shuffle Playlist: the row to play after `row` (the file `cur`), which
    /// has had its turn.
    pub(super) fn shuffled(&mut self, row: Option<usize>, cur: Option<&Path>, loop_pl: bool) -> Option<usize> {
        if self.shuffle_for != self.lists {
            self.shuffle_for = self.lists.clone();
            self.shuffle_played.clear();
            self.shuffle_before.clear();
        }
        if let Some(cur) = cur {
            self.shuffle_played.insert(cur.to_path_buf());
        }
        // xorshift: no need for more.
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        let (next, again) =
            shuffled_row(row, self.rows.len(), loop_pl, |i| self.entry_path(i).is_some_and(|p| self.shuffle_played.contains(&p)), x);
        // The round is over, whether another follows by itself or the next
        // file to be started begins one.
        if again || next.is_none() {
            self.shuffle_played.clear();
        }
        if let (Some(_), Some(cur)) = (next, cur) {
            self.shuffle_before.push(cur.to_path_buf());
            if self.shuffle_before.len() > MAX_BEFORE {
                self.shuffle_before.remove(0);
            }
        }
        next
    }

    /// The row after the selected file once it has been taken out of the
    /// playlists shown: the one it would have in this search if it were put
    /// back. (Worked out when it is asked for: the search may be another by
    /// then, or its order, or the playlist longer.)
    pub(super) fn after_removed(&self) -> Option<usize> {
        let (_, places) = self.removed_shown.as_ref().filter(|(shown, _)| *shown == self.shown_gen)?;
        let (ix, q) = (self.index.as_ref()?, Query::parse(&self.query, &Options::default()).ok()?);
        let file = ix.find(self.shown.as_ref()?)?;
        let mut pls = Playlists::clone(&self.pls);
        for r in places.iter().filter(|r| self.pls.get(&r.list).is_some()) {
            pls.get_or_create(&r.list).put_back(vec![(r.at, r.path.clone())]);
        }
        let found = query::search_in(ix, &q, sort_for(&self.query, self.by_name), true, &pls);
        found.ids.iter().position(|id| *id as usize == file)
    }

    /// Autoplay Next: a file that played to its end (not one that was
    /// stopped) moves on one row and plays it. Files that won't play are
    /// skipped, up to `MAX_NEXT_FAILS` in a row. In a playlist view, Shuffle
    /// Playlist and Loop Playlist carry on too, Autoplay Next on or not. Loop
    /// wins over all three.
    pub(super) fn autoplay_next(&mut self) {
        if self.player.state() != State::Ended || self.hold {
            return;
        }
        let Some(cur) = self.player.current.clone() else { return };
        if cur.load_gen == self.advanced_gen {
            return;
        }
        // Each ending is seen once, setting on or off: switching it on later
        // doesn't jump on from a file that ended long ago.
        self.advanced_gen = cur.load_gen;
        let in_pl = !self.lists.is_empty();
        let (shuffle, loop_pl) = (in_pl && self.opts.shuffle_playlist, in_pl && self.opts.loop_playlist);
        // Nor while files are ticked, as on the desktop with several rows
        // selected: a tap there ticks, and the list is being picked from.
        if !(self.opts.autoplay_next || shuffle || loop_pl) || self.opts.looping || !self.multi.is_empty() {
            return;
        }
        // A file with no audio in it ends without an error.
        let failed = self.player.error().is_some() || self.player.played_nothing();
        self.next_fails = if failed { self.next_fails + 1 } else { 0 };
        if self.next_fails >= MAX_NEXT_FAILS {
            self.next_fails = 0;
            self.fail(format!("Autoplay Next stopped: {MAX_NEXT_FAILS} files in a row wouldn't play"));
            return;
        }
        let row = self.row_of(&cur.path);
        let after = row.map(|r| r + 1).or_else(|| self.after_removed());
        let next = match after.filter(|_| cur.end.is_none()) {
            Some(_) if shuffle => self.shuffled(row, Some(&cur.path), loop_pl),
            Some(after) => next_row(after, loop_pl, self.rows.len()),
            None => None, // the file is not in these results
        };
        if let Some(next) = next {
            self.play_row(next);
        }
    }

    /// The Next and Previous buttons: the row below or above the selected
    /// file (with none in the list: the first; one that was taken out of the
    /// playlist: beside where it was). In a playlist view they
    /// follow Loop Playlist round the ends, and Shuffle Playlist: Next is
    /// the file that would follow if this one ended, Previous the one before.
    pub(super) fn step(&mut self, forward: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let in_pl = !self.lists.is_empty();
        let (shuffle, loop_pl) = (in_pl && self.opts.shuffle_playlist, in_pl && self.opts.loop_playlist);
        let next = match (self.row, forward) {
            (row, true) if shuffle => {
                let cur = self.shown.clone();
                self.shuffled(row, cur.as_deref(), loop_pl)
            }
            (_, false) if shuffle => {
                let mut back = None;
                while back.is_none() {
                    let Some(p) = self.shuffle_before.pop() else { break };
                    back = self.row_of(&p);
                }
                back
            }
            (Some(r), true) => next_row(r + 1, loop_pl, n),
            (Some(r), false) => r.checked_sub(1).or_else(|| loop_pl.then(|| n - 1)),
            (None, _) => {
                match self.after_removed() {
                    Some(after) if forward => next_row(after, loop_pl, n),
                    Some(after) => after.checked_sub(1).or_else(|| loop_pl.then(|| n - 1)),
                    None => Some(0),
                }
            }
        };
        if let Some(next) = next {
            self.play_row(next);
        }
    }
}

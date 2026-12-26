//! The playlist commands, as the desktop's (src/app.rs `pump_playlists`,
//! `add_to_playlist`, `remove_from_playlist`, `move_in_playlist`).

use super::*;

impl Inner {
    pub(super) fn reload_playlists(&mut self) {
        self.pl_asked = self.pl_edits;
        self.io.load(self.pls.dir.clone(), self.pl_edits);
    }

    /// The playlists are other ones now.
    pub(super) fn playlists_changed(&mut self, indexer: &Indexer) {
        self.pl_gen += 1;
        indexer.set_extras(self.pls.all_paths());
        self.search_again(indexer);
    }

    /// Take in playlists read in the background (at the start, and when the
    /// app comes back to the front), unless edited since they were asked for.
    pub(super) fn pump_playlists(&mut self, indexer: &Indexer) {
        while let Ok(done) = self.io.rx.try_recv() {
            match done {
                Done::Loaded(tag, Loaded { mut pls, unread, mut seen }) if tag == self.pl_edits => {
                    let lost = pls.keep(&self.pls, unread);
                    seen.forget(&lost);
                    self.io.accept(seen);
                    if let Some(f) = lost.first() {
                        self.fail(format!("Couldn't read {}", f.display()));
                    }
                    self.pl_read = PlRead::Done;
                    if pls != *self.pls {
                        self.pls = Arc::new(pls);
                        self.playlists_changed(indexer);
                    } else {
                        // Always: the indexer drops outside files no
                        // playlist names any more.
                        indexer.set_extras(self.pls.all_paths());
                    }
                }
                // No folder and nothing in memory: no playlists yet.
                Done::NoFolder(tag) if tag == self.pl_edits && self.pls.lists.is_empty() => {
                    self.pl_read = PlRead::Done;
                    self.io.accept(Seen::nothing(self.pls.dir.clone()));
                    indexer.set_extras(Vec::new());
                }
                // Otherwise what's in memory stays, and goes back on the disk.
                Done::NoFolder(tag) if tag == self.pl_edits => {
                    self.fail("The playlist folder is gone");
                    self.pls.lists.iter().for_each(|l| self.io.save_relative(l));
                }
                Done::NotLoaded(tag, e) if tag == self.pl_edits => {
                    if self.pl_read != PlRead::Done {
                        self.pl_read = PlRead::Failed;
                    }
                    self.fail(format!("Couldn't read the playlist folder: {e}"));
                }
                // Edited since: look again.
                Done::Loaded(..) | Done::NotLoaded(..) | Done::NoFolder(_) => {
                    if self.pl_asked != self.pl_edits {
                        self.reload_playlists();
                    }
                }
                Done::Failed(e) => self.fail(e),
                Done::Exists(file, why) => {
                    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.fail(format!("Not saved: {name} {why}"));
                    // Show that one instead of ours.
                    Arc::make_mut(&mut self.pls).lists.retain(|l| l.file != file);
                    self.pl_edits += 1;
                    self.reload_playlists();
                    self.playlists_changed(indexer);
                }
            }
        }
    }

    /// Whether the playlists can be edited; says so if not.
    pub(super) fn playlists_ready(&mut self) -> bool {
        let why = match self.pl_read {
            PlRead::Done => return true,
            PlRead::Waiting => "Playlists still loading",
            PlRead::Failed => "Couldn't read the playlist folder",
        };
        self.fail(why);
        false
    }

    /// Change playlist `name` (made if new) and save it in the background,
    /// its files written from the folder (`Io::save_relative`): the app's
    /// own folder is somewhere else after an install. Call
    /// `playlists_changed` after the last edit.
    pub(super) fn edit_playlist<R>(&mut self, name: &str, f: impl FnOnce(&mut Playlist) -> R) -> R {
        let list = Arc::make_mut(&mut self.pls).get_or_create(name);
        let r = f(list);
        self.io.save_relative(list);
        self.pl_edits += 1;
        r
    }

    /// Add the ticked files, in the order they were ticked (with none ticked:
    /// the selected file; `all`: every result) to `name`. The ticks are
    /// cleared: the files are where they were wanted.
    pub(super) fn add_to_playlist(&mut self, indexer: &Indexer, name: &str, all: bool) -> bool {
        if !self.playlists_ready() {
            return false;
        }
        let name = self.pls.get(name).map_or_else(|| playlist::clean_name(name), |l| l.name.clone());
        if name.is_empty() {
            return false;
        }
        let ticked = !all && !self.multi.is_empty();
        let paths: Vec<PathBuf> = if ticked {
            self.multi.clone()
        } else if !all {
            self.shown.iter().cloned().collect()
        } else if self.rows.len() > MAX_PLAYLIST_ADD {
            self.fail(format!("Too many results to add (most is {})", fmt_int(MAX_PLAYLIST_ADD)));
            return false;
        } else {
            (0..self.rows.len()).filter_map(|r| self.entry_path(r)).collect()
        };
        if paths.is_empty() {
            self.say(if all { "No results to add" } else { "Play a file first" });
            return false;
        }
        let tried = paths.len();
        let added = self.edit_playlist(&name, |l| l.add(paths));
        if ticked {
            self.clear_ticks();
        }
        self.playlists_changed(indexer);
        self.say(match (added, tried) {
            (0, 1) => format!("Already in {name}"),
            (0, _) => format!("All already in {name}"),
            (1, _) => format!("Added to {name}"),
            (a, _) => format!("Added {} to {name}", fmt_int(a)),
        });
        true
    }

    /// In a playlist view: take the ticked files (with none ticked: the
    /// selected file) out of the playlists shown, never off the disk. One
    /// `undo_remove` puts them all back.
    pub(super) fn remove_from_playlist(&mut self, indexer: &Indexer) {
        let several = !self.multi.is_empty();
        let paths: Vec<PathBuf> = match (several, self.row, self.shown.clone()) {
            (true, ..) => self.multi.clone(),
            (false, Some(_), Some(path)) => vec![path],
            _ => return,
        };
        if self.lists.is_empty() || !self.playlists_ready() {
            return;
        }
        let mut undo = Vec::new();
        for name in self.lists.clone() {
            if self.pls.get(&name).is_some_and(|l| l.holds_any(&paths)) {
                let gone = self.edit_playlist(&name, |l| l.remove_all(&paths));
                undo.extend(gone.into_iter().map(|(at, path)| Removed { list: name.clone(), at, path }));
            }
        }
        if undo.is_empty() {
            return;
        }
        let mut names: Vec<&str> = undo.iter().map(|u| u.list.as_str()).collect();
        names.dedup();
        let names = names.join(", ");
        let gone: HashSet<&PathBuf> = undo.iter().map(|u| &u.path).collect();
        self.notice = Some((false, match gone.len() {
            1 => format!("Removed from {names}"),
            n => format!("Removed {} from {names}", fmt_int(n)),
        }));
        self.undo.push(undo);
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        // Still playing: when it ends, the file that followed it is next.
        if let Some((load_gen, playing)) = self.player.current.as_ref().map(|c| (c.load_gen, c.path.clone()))
            && paths.contains(&playing)
            && let Some(at) = self.row_of(&playing)
        {
            let after = (at + 1..self.rows.len()).take(FOLLOWERS + paths.len());
            let next = after.filter_map(|r| self.entry_path(r)).filter(|p| !paths.contains(p)).take(FOLLOWERS).collect();
            self.removed_playing = Some((load_gen, self.lists.clone(), next));
        }
        self.clear_ticks();
        self.playlists_changed(indexer);
    }

    /// Put the rows last removed back where they were.
    pub(super) fn undo_remove(&mut self, indexer: &Indexer) {
        if !self.playlists_ready() {
            return;
        }
        let Some(group) = self.undo.pop() else { return };
        // Each playlist's rows are together, in the order they went.
        let mut group = group.into_iter().peekable();
        while let Some(u) = group.next() {
            let mut gone = vec![(u.at, u.path)];
            while let Some(v) = group.next_if(|v| v.list == u.list) {
                gone.push((v.at, v.path));
            }
            self.edit_playlist(&u.list, |l| l.put_back(gone));
        }
        self.playlists_changed(indexer);
        self.say("Put back");
    }

    /// In a playlist view in the playlist's own order: swap the selected
    /// file with the one above or below it in their playlist. Not by name:
    /// the row above is then some other place in the playlist, and the
    /// two would change places there with nothing seen to move.
    pub(super) fn move_in_playlist(&mut self, indexer: &Indexer, up: bool) {
        if self.lists.is_empty() || self.by_name || !self.playlists_ready() {
            return;
        }
        let (Some(row), Some(a)) = (self.row, self.shown.clone()) else { return };
        let other = if up { row.checked_sub(1) } else { Some(row + 1).filter(|&r| r < self.rows.len()) };
        let Some(b) = other.and_then(|o| self.entry_path(o)) else { return };
        let both = |l: &Playlist| l.index_of(&a).is_some() && l.index_of(&b).is_some();
        match self.lists.iter().find(|n| self.pls.get(n).is_some_and(both)).cloned() {
            Some(name) => {
                self.edit_playlist(&name, |l| {
                    if let (Some(i), Some(j)) = (l.index_of(&a), l.index_of(&b)) {
                        l.paths.swap(i, j);
                    }
                });
                self.playlists_changed(indexer);
            }
            None => self.say("Those two are in different playlists"),
        }
    }

    /// In a playlist view in the playlist's own order: take row `from` out
    /// and put it where row `to` is; the rows between move up or down one.
    /// Whether it was done.
    pub(super) fn move_row(&mut self, indexer: &Indexer, from: usize, to: usize) -> bool {
        if self.lists.is_empty() || self.by_name || from == to || !self.playlists_ready() {
            return false;
        }
        let (Some(a), Some(b)) = (self.entry_path(from), self.entry_path(to)) else { return false };
        let both = |l: &Playlist| l.index_of(&a).is_some() && l.index_of(&b).is_some();
        match self.lists.iter().find(|n| self.pls.get(n).is_some_and(both)).cloned() {
            Some(name) => {
                self.edit_playlist(&name, |l| {
                    if let (Some(i), Some(j)) = (l.index_of(&a), l.index_of(&b)) {
                        // Where `b` was: before it from below, after it from above.
                        let moved = l.paths.remove(i);
                        l.paths.insert(j, moved);
                    }
                });
                self.playlists_changed(indexer);
                true
            }
            None => {
                self.say("Those two are in different playlists");
                false
            }
        }
    }
}

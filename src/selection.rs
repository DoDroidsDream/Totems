//! Several rows selected at once (Ctrl+click, Shift+click, Shift+↑ ↓,
//! Ctrl+A), and the text Ctrl+C makes of them.
//!
//! The app always has one *current* row (what plays, what the waveform
//! shows). `Multi` is empty while that is the whole selection, and
//! otherwise holds two rows or more, the current one among them.

use crate::index::Index;
use rayon::prelude::*;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Most files copied to the clipboard at once: 100,000 paths are ~10 MB of
/// text, and a million would stall whatever they're pasted into.
pub const MAX_COPY: usize = 100_000;

/// Selected rows as sorted ranges that neither overlap nor touch, so a
/// Shift+range or Ctrl+A over a million rows is one entry, and asking about
/// a row (every painted row, every frame) is a binary search.
#[derive(Default, Debug)]
pub struct Multi {
    ranges: Vec<Range<usize>>,
    /// Where a Shift+range started; None: at the current row.
    anchor: Option<usize>,
}

impl Multi {
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ranges.iter().map(|r| r.len()).sum()
    }

    pub fn clear(&mut self) {
        self.ranges.clear();
        self.anchor = None;
    }

    pub fn contains(&self, row: usize) -> bool {
        let i = self.ranges.partition_point(|r| r.end <= row);
        self.ranges.get(i).is_some_and(|r| r.start <= row)
    }

    /// The selected rows, top to bottom.
    pub fn rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.ranges.iter().cloned().flatten()
    }

    fn insert(&mut self, row: usize) {
        let i = self.ranges.partition_point(|r| r.end < row);
        match self.ranges.get_mut(i) {
            Some(r) if r.contains(&row) => {}
            Some(r) if r.end == row => {
                r.end += 1;
                if self.ranges.get(i + 1).is_some_and(|n| n.start == row + 1) {
                    self.ranges[i].end = self.ranges.remove(i + 1).end;
                }
            }
            Some(r) if r.start == row + 1 => r.start = row,
            _ => self.ranges.insert(i, row..row + 1),
        }
    }

    fn remove(&mut self, row: usize) {
        let i = self.ranges.partition_point(|r| r.end <= row);
        let Some(r) = self.ranges.get(i).filter(|r| r.start <= row).cloned() else { return };
        let parts = [r.start..row, row + 1..r.end];
        self.ranges.splice(i..=i, parts.into_iter().filter(|r| !r.is_empty()));
    }

    /// The selected row closest to `row`.
    pub fn nearest(&self, row: usize) -> Option<usize> {
        let i = self.ranges.partition_point(|r| r.end <= row);
        let below = self.ranges.get(i).map(|r| r.start.max(row));
        let above = i.checked_sub(1).map(|i| self.ranges[i].end - 1);
        match (above, below) {
            (Some(a), Some(b)) => Some(if row - a < b - row { a } else { b }),
            (a, b) => a.or(b),
        }
    }

    /// Ctrl+click on `row`, `cur` being the current row. Returns the new
    /// current row and whether `row` was added (so it plays). The last
    /// selected row can't be taken out: something is always current.
    pub fn toggle(&mut self, cur: Option<usize>, row: usize) -> (usize, bool) {
        self.anchor = None;
        let Some(cur) = cur else { return (row, true) };
        if self.is_empty() {
            if row == cur {
                return (cur, false);
            }
            self.insert(cur);
        }
        if !self.contains(row) {
            self.insert(row);
            return (row, true);
        }
        self.remove(row);
        let cur = if row == cur { self.nearest(row).unwrap_or(cur) } else { cur };
        self.normalize();
        (cur, false)
    }

    /// Shift+click or Shift+↑ ↓ to `row`: select from the anchor to it.
    pub fn extend(&mut self, cur: Option<usize>, row: usize) {
        let from = self.anchor.or(cur).unwrap_or(row);
        self.ranges.clear();
        self.ranges.push(from.min(row)..from.max(row) + 1);
        self.anchor = Some(from);
        self.normalize();
    }

    /// Ctrl+A over `n` rows.
    pub fn all(&mut self, n: usize) {
        self.clear();
        self.ranges.push(0..n);
        self.normalize();
    }

    /// One row or none left: that's an ordinary single selection.
    pub fn normalize(&mut self) {
        if self.len() < 2 {
            self.clear();
        }
    }

    /// The same files in new results (a new search, a re-sort, a rescan).
    /// Files that aren't in them drop out; the anchor stays on its file. May
    /// leave a single row, for the caller to make current before `normalize`.
    pub fn remap(&self, old_ix: &Index, old: &[u32], new_ix: &Index, new: &[u32]) -> Multi {
        let same = std::ptr::eq(old_ix, new_ix);
        // Entry ids as a bit set: cheap to fill and to test in any order.
        let mut set = vec![0u64; old_ix.len().max(new_ix.len()).div_ceil(64)];
        let put = |set: &mut Vec<u64>, id: usize| set[id / 64] |= 1 << (id % 64);
        self.rows().filter_map(|r| old.get(r)).for_each(|&id| put(&mut set, id as usize));
        if !same {
            let mut ids: Vec<usize> = Vec::new();
            for (w, &bits) in set.iter().enumerate() {
                let mut b = bits;
                while b != 0 {
                    ids.push(w * 64 + b.trailing_zeros() as usize);
                    b &= b - 1;
                }
            }
            set.fill(0);
            let find = |ids: &[usize]| moved_ids(old_ix, new_ix, ids);
            // A handful stays on this thread: the pool may be busy scanning.
            let moved = if ids.len() > 4096 { ids.par_chunks(4096).flat_map_iter(find).collect() } else { find(&ids) };
            moved.into_iter().for_each(|id| put(&mut set, id));
        }
        // Its file, so a Shift+range goes on after a file changed on disk.
        let anchor = self.anchor.and_then(|r| old.get(r)).and_then(|&id| {
            let id = if same { id } else { *moved_ids(old_ix, new_ix, &[id as usize]).first()? as u32 };
            new.iter().position(|&n| n == id)
        });
        let mut m = Multi { ranges: Vec::new(), anchor };
        for (row, &id) in new.iter().enumerate() {
            let id = id as usize;
            if set[id / 64] >> (id % 64) & 1 == 1 {
                match m.ranges.last_mut() {
                    Some(r) if r.end == row => r.end += 1,
                    _ => m.ranges.push(row..row + 1),
                }
            }
        }
        m
    }
}

/// Entries `ids` (ascending) of `old` as ids in `new`, without the ones
/// that are gone. Both are sorted alike, so ids shift by the same amount
/// until the next added or removed file: check there before searching.
fn moved_ids(old: &Index, new: &Index, ids: &[usize]) -> Vec<usize> {
    let mut shift = 0isize;
    let same = |i: usize, j: usize| j < new.len() && new.name(j) == old.name(i) && new.dir_str(j) == old.dir_str(i);
    ids.iter()
        .filter_map(|&i| {
            if let Some(j) = i.checked_add_signed(shift).filter(|&j| same(i, j)) {
                return Some(j);
            }
            let j = new.find(&old.full_path(i))?;
            shift = j as isize - i as isize;
            Some(j)
        })
        .collect()
}

/// Paths as copied: one as it is, several each in double quotes with a
/// space between (`"F:\a b\x.wav" "F:\a b\y.wav"`), which the search box
/// and file dialogs take back.
pub fn clipboard_text(paths: impl ExactSizeIterator<Item = PathBuf>) -> String {
    let quote = paths.len() > 1;
    let mut out = String::new();
    for p in paths {
        push_path(&mut out, &p, quote);
    }
    out
}

fn push_path(out: &mut String, p: &Path, quote: bool) {
    if !quote {
        out.push_str(&p.to_string_lossy());
        return;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push('"');
    out.push_str(&p.to_string_lossy());
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::RawEntry;

    fn rows(m: &Multi) -> Vec<usize> {
        m.rows().collect()
    }

    #[test]
    fn several_paths_are_quoted_one_is_bare() {
        let text = |p: &[&str]| clipboard_text(p.iter().map(PathBuf::from));
        assert_eq!(text(&[r"F:\a b\x.wav"]), r"F:\a b\x.wav");
        assert_eq!(text(&[r"F:\a b\x.wav", r"F:\a b\y.wav"]), r#""F:\a b\x.wav" "F:\a b\y.wav""#);
        assert_eq!(text(&[]), "");
    }

    #[test]
    fn ctrl_click_toggles() {
        let mut m = Multi::default();
        assert_eq!(m.toggle(None, 4), (4, true), "nothing selected: an ordinary click");
        assert!(m.is_empty());
        assert_eq!(m.toggle(Some(4), 4), (4, false), "the only row stays");
        assert!(m.is_empty());
        assert_eq!(m.toggle(Some(4), 9), (9, true));
        assert_eq!(m.toggle(Some(9), 5), (5, true));
        assert_eq!(rows(&m), [4, 5, 9]);
        assert!(m.contains(4) && m.contains(5) && m.contains(9) && !m.contains(6) && !m.contains(3) && !m.contains(10));
        // Out again: the current row stays, or passes to the nearest one.
        assert_eq!(m.toggle(Some(5), 9), (5, false));
        assert_eq!(rows(&m), [4, 5]);
        assert_eq!(m.toggle(Some(5), 5), (4, false));
        assert!(m.is_empty(), "one row left is a single selection");
    }

    #[test]
    fn toggling_matches_a_plain_set() {
        let mut m = Multi::default();
        let mut set = std::collections::BTreeSet::from([0usize]);
        let (mut cur, mut x) = (0, 12345u32);
        for _ in 0..5000 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let row = (x >> 16) as usize % 24;
            if !set.insert(row) && set.len() > 1 {
                set.remove(&row);
            }
            cur = m.toggle(Some(cur), row).0;
            let want: Vec<usize> = set.iter().copied().collect();
            assert_eq!(if m.is_empty() { vec![cur] } else { rows(&m) }, want);
            assert!(set.contains(&cur));
            assert!(m.ranges.windows(2).all(|w| w[0].end < w[1].start), "{:?}", m.ranges);
        }
    }

    #[test]
    fn shift_extends_from_the_anchor() {
        let mut m = Multi::default();
        m.extend(Some(5), 8);
        assert_eq!(rows(&m), [5, 6, 7, 8]);
        m.extend(Some(8), 3); // the other side of the same anchor
        assert_eq!(rows(&m), [3, 4, 5]);
        m.extend(Some(3), 5); // back to where it started
        assert!(m.is_empty());
        m.extend(Some(5), 6);
        assert_eq!(rows(&m), [5, 6]);
        m.toggle(Some(6), 9); // Ctrl+click moves the anchor
        m.extend(Some(9), 10);
        assert_eq!(rows(&m), [9, 10]);
        m.clear(); // a plain click: back to one row, anchor there
        m.extend(Some(1), 2);
        assert_eq!(rows(&m), [1, 2]);
    }

    #[test]
    fn select_all_is_one_range() {
        let mut m = Multi::default();
        m.all(1_000_000);
        assert_eq!((m.len(), m.ranges.len()), (1_000_000, 1));
        m.all(1);
        assert!(m.is_empty());
        m.all(0);
        assert!(m.is_empty());
    }

    fn index(names: &[&str]) -> Index {
        let e = |n: &&str| RawEntry { dir: 0, name: n.to_string(), size: 1, mtime: 1 };
        Index::build(vec!["/s".into()], names.iter().map(e).collect())
    }

    #[test]
    fn new_results_keep_the_same_files() {
        let ix = index(&["a.wav", "b.wav", "c.wav", "d.wav", "e.wav"]);
        let mut m = Multi::default();
        m.extend(Some(1), 3); // b c d
        let names = |m: &Multi, ix: &Index, res: &[u32]| m.rows().map(|r| ix.name(res[r] as usize).to_string()).collect::<Vec<_>>();
        let all = [0, 1, 2, 3, 4];
        // Sorted another way.
        let res = [3, 0, 2, 4, 1];
        let r = m.remap(&ix, &all, &ix, &res);
        assert_eq!(rows(&r), [0, 2, 4]);
        assert_eq!(names(&r, &ix, &res), ["d.wav", "c.wav", "b.wav"]);
        assert_eq!(r.anchor, Some(4), "b.wav");
        // A search that hides some of them.
        assert_eq!(m.remap(&ix, &all, &ix, &[0, 2, 4]).anchor, None, "hidden");
        assert_eq!(rows(&m.remap(&ix, &all, &ix, &[0, 2, 4])), [1]);
        assert!(m.remap(&ix, &all, &ix, &[0, 4]).is_empty());
        // A rescan: files added in front and between, one selected deleted.
        let new = index(&["0.wav", "00.wav", "a.wav", "b.wav", "bb.wav", "d.wav", "e.wav"]);
        let all_new: Vec<u32> = (0..new.len() as u32).collect();
        let r = m.remap(&ix, &all, &new, &all_new);
        assert_eq!(names(&r, &new, &all_new), ["b.wav", "d.wav"]);
        assert_eq!(r.anchor, Some(3));
    }

    #[test]
    fn nearest_row() {
        let mut m = Multi::default();
        assert_eq!(m.nearest(3), None);
        m.extend(Some(4), 6);
        m.toggle(Some(6), 20);
        assert_eq!([0, 5, 8, 18, 30].map(|r| m.nearest(r)), [Some(4), Some(5), Some(6), Some(20), Some(20)]);
    }

    /// cargo test --release bench_selection -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_selection() {
        let n = 1_000_000u32;
        let dirs: Vec<String> = (0..20_000).map(|d| format!("/lib/vendor{}/{d}", d % 50)).collect();
        let entries = |skip: u32| -> Vec<RawEntry> {
            (0..n)
                .filter(|&i| i != skip)
                .map(|i| RawEntry { dir: i.wrapping_mul(7919) % 20_000, name: format!("sound {:07}.wav", i), size: i as u64, mtime: 1 })
                .collect()
        };
        let ix = Index::build(dirs.clone(), entries(n));
        let new = Index::build(dirs, entries(500));
        let old: Vec<u32> = (0..n).collect();
        let shuffled: Vec<u32> = (0..n as u64).map(|i| (i * 611_953 % n as u64) as u32).collect();
        let time = |what: &str, f: &dyn Fn() -> usize| {
            f();
            let t = std::time::Instant::now();
            let got = f();
            println!("{what:<44} {got:>8}  {:>9.2?}", t.elapsed());
        };
        let mut all = Multi::default();
        all.all(n as usize);
        let mut few = Multi::default();
        few.extend(Some(1000), 1020);
        time("Ctrl+A, 1M rows", &|| {
            let mut m = Multi::default();
            m.all(n as usize);
            m.len()
        });
        for (name, m) in [("1M selected", &all), ("21 selected", &few)] {
            time(&format!("{name}: re-sorted"), &|| m.remap(&ix, &old, &ix, &shuffled).len());
            time(&format!("{name}: one file deleted"), &|| m.remap(&ix, &old, &new, &old[..new.len()]).len());
        }
        let half: Vec<u32> = (0..n).collect();
        let ranges = few.remap(&ix, &half, &ix, &shuffled);
        time("1M lookups (one per painted row)", &|| (0..n as usize).filter(|&r| ranges.contains(r)).count());
        time("copy text, 100k paths", &|| clipboard_text((0..MAX_COPY).map(|i| ix.full_path(i))).len());
    }
}

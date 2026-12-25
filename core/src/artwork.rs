//! The picture inside an audio file (its cover): where it is, and the picture
//! itself for whoever shows it.
//!
//! symphonia 0.6.1 reads every picture it meets while it opens a file, and
//! keeps it for as long as the file is open, whatever limit it is given
//! (`MetadataOptions::limit_visual_bytes` is declared and never looked at).
//! A cover of 6.5 MB made an open take 2.4 to 3.9 ms instead of 0.1 to 0.25,
//! and held 6.6 MB. So `decode` first asks `walk` where the pictures are and
//! opens the file with them out of sight (`Walk::skip`, `Walk::patches`), and
//! `artwork` reads one straight from its place.
//!
//! The walk knows ID3v2 tags at the start of a file (MP3, AAC), a FLAC's
//! metadata blocks and an MP4's `covr`. A picture anywhere else (Ogg and Opus
//! carry it inside a comment, Matroska as an attachment, APE tags at the end,
//! an ID3 frame that is compressed or unsynchronised) is read by symphonia
//! with the file, as before, and `artwork` asks symphonia for it.

use crate::decode::{probe, read_at};
use std::fs::File;
use std::path::Path;
use symphonia::core::formats::probe::Hint;
use symphonia::core::meta::StandardVisualKey;

/// A picture as it is stored in a file.
pub struct Picture {
    /// What the bytes say they are: "image/jpeg", "image/png", "image/gif",
    /// "image/webp" or "image/bmp". What the file calls them isn't asked.
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// No picture bigger than this is handed out.
pub const MAX_BYTES: u64 = 32 << 20;

/// The front cover of the file at `path` if it says which picture is one,
/// else its first picture, exactly as stored. None without a picture, with
/// one that is over `MAX_BYTES` or of no kind `Picture::mime` names, and for
/// a file that can't be read. It reads the file: not for a UI thread.
pub fn artwork(path: &Path) -> Option<Picture> {
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let places = walk(&file, len).places;
    if places.is_empty() {
        return by_symphonia(path);
    }
    let fronts = places.iter().filter(|p| p.front);
    fronts.chain(places.iter().filter(|p| !p.front)).find_map(|p| read(&file, p, len))
}

/// Whether `walk` could find a picture in a file with this extension: the
/// others are opened as they are, without a read more.
pub(crate) fn may_hold(ext: &str) -> bool {
    const KINDS: [&str; 15] = ["mp3", "mp2", "mp1", "mpga", "aac", "flac", "fla", "m4a", "m4b", "m4r", "m4p", "mp4", "m4v", "mov", "3gp"];
    KINDS.iter().any(|k| ext.eq_ignore_ascii_case(k))
}

/// Where a file's pictures are.
#[derive(Default)]
pub(crate) struct Walk {
    /// Bytes to leave out at the start: ID3v2 tags, a picture in one of them.
    pub skip: u64,
    /// (offset in the file, bytes) that make symphonia pass over a picture
    /// further in: a FLAC block marked as padding, an MP4 atom renamed.
    pub patches: Vec<(u64, Vec<u8>)>,
    /// The pictures that can be read as they are, in the file's order.
    places: Vec<Place>,
}

impl Walk {
    /// There is something to keep from symphonia.
    pub fn hides(&self) -> bool {
        self.skip > 0 || !self.patches.is_empty()
    }
}

struct Place {
    at: u64,
    len: u64,
    /// The file says it's the front cover.
    front: bool,
}

/// Frames, blocks or atoms looked at in one list before giving up: a file
/// can claim any number of them.
const MOST: usize = 4096;
/// What a `covr` atom is renamed to: a name symphonia doesn't know, so it
/// passes over the atom without reading it ("free" it would read as a tag).
const UNKNOWN_ATOM: &[u8; 4] = b"xpic";

pub(crate) fn walk(file: &File, len: u64) -> Walk {
    walk_in(&mut |buf, at| read_at(file, buf, at), len)
}

/// `walk`, of `len` bytes that `read` fetches (into a buffer, from an offset).
fn walk_in(read: &mut Read, len: u64) -> Walk {
    let mut head = Head { read, len, at: 0, buf: Vec::new() };
    let mut w = Walk::default();
    // ID3v2 tags come before whatever the file is: two in a file tagged twice.
    let (mut start, mut pictured) = (0, false);
    for _ in 0..4 {
        let Some((end, picture)) = id3v2(&mut head, start, &mut w.places) else { break };
        (start, pictured) = (end, pictured | picture);
    }
    if pictured {
        w.skip = start;
    }
    match head.get(start, 12).and_then(|b| <[u8; 12]>::try_from(b).ok()) {
        Some(magic) if &magic[..4] == b"fLaC" => flac(&mut head, start + 4, &mut w),
        Some(magic) if &magic[4..8] == b"ftyp" => mp4(&mut head, start, &mut w),
        _ => {}
    }
    w
}

type Read<'a> = dyn FnMut(&mut [u8], u64) -> std::io::Result<usize> + 'a;

/// Small reads here and there in a file, a block at a time.
struct Head<'a> {
    read: &'a mut Read<'a>,
    len: u64,
    /// The block last read, and where it starts.
    at: u64,
    buf: Vec<u8>,
}

impl Head<'_> {
    const BLOCK: usize = 4096;

    /// `n` bytes at `at`. None past the end of the file, or if it can't be read.
    fn get(&mut self, at: u64, n: usize) -> Option<&[u8]> {
        let end = at.checked_add(n as u64).filter(|end| *end <= self.len)?;
        if at < self.at || end > self.at + self.buf.len() as u64 {
            let want = (n.max(Self::BLOCK) as u64).min(self.len - at) as usize;
            self.buf.resize(want, 0);
            let mut got = 0;
            while got < want {
                match (self.read)(&mut self.buf[got..], at + got as u64) {
                    Ok(0) | Err(_) => break,
                    Ok(more) => got += more,
                }
            }
            self.buf.truncate(got);
            self.at = at;
        }
        let from = (at - self.at) as usize;
        self.buf.get(from..from + n)
    }
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |n, b| n << 8 | *b as u64)
}

/// Seven bits a byte, as ID3v2 writes its sizes.
fn syncsafe(b: &[u8]) -> u64 {
    b.iter().fold(0, |n, b| n << 7 | (*b & 0x7F) as u64)
}

/// The ID3v2 tag at `at`: where it ends, and whether a picture is in it.
/// One stored as it is goes to `places`.
fn id3v2(head: &mut Head, at: u64, places: &mut Vec<Place>) -> Option<(u64, bool)> {
    let h = <[u8; 10]>::try_from(head.get(at, 10)?).ok()?;
    if &h[..3] != b"ID3" || h[3] == 0xFF || h[4] == 0xFF || h[6..].iter().any(|b| b & 0x80 != 0) {
        return None;
    }
    let (version, flags) = (h[3], h[5]);
    let body = at + 10;
    let frames_end = body + syncsafe(&h[6..]);
    let end = frames_end + if version == 4 && flags & 0x10 != 0 { 10 } else { 0 };
    if end > head.len {
        return None; // it claims more than there is: symphonia's to make sense of
    }
    // Unsynchronised as a whole (before 2.4), the sizes inside aren't those
    // in the file; 2.2's compression was never defined.
    if !(2..=4).contains(&version) || (version < 4 && flags & 0x80 != 0) || (version == 2 && flags & 0x40 != 0) {
        return Some((end, false));
    }
    let mut p = body;
    if version > 2 && flags & 0x40 != 0 {
        // An extended header: 2.3 counts what follows its size, 2.4 all of it.
        let Some(x) = head.get(p, 4) else { return Some((end, false)) };
        p += if version == 3 { 4 + be(x) } else { syncsafe(x) };
    }
    let header = if version == 2 { 6 } else { 10 };
    let mut picture = false;
    for _ in 0..MOST {
        if p + header > frames_end {
            break;
        }
        let mut f = [0u8; 10];
        let Some(b) = head.get(p, header as usize) else { break };
        f[..header as usize].copy_from_slice(b);
        if f[0] == 0 {
            break; // padding from here on
        }
        let data = p + header;
        let size = match version {
            2 => be(&f[3..6]),
            3 => be(&f[4..8]),
            _ => size_v4(head, data, [f[4], f[5], f[6], f[7]], frames_end),
        };
        let next = data + size;
        if next > frames_end {
            break;
        }
        let pictures = if version == 2 { &f[..3] == b"PIC" } else { &f[..4] == b"APIC" };
        if size > 0 && pictures {
            picture = true;
            places.extend(apic(head, version, f[9], data, next));
        }
        p = next;
    }
    Some((end, picture))
}

/// The size of a 2.4 frame whose content starts at `data`. It is written
/// seven bits a byte, but some taggers wrote it plain: then the next frame
/// isn't where seven bits a byte would put it.
fn size_v4(head: &mut Head, data: u64, raw: [u8; 4], frames_end: u64) -> u64 {
    let (safe, plain) = (syncsafe(&raw), be(&raw));
    if raw.iter().any(|b| b & 0x80 != 0) {
        return plain;
    }
    let mut fits = |size: u64| {
        let next = data + size;
        let id = |b: &[u8]| b[0] == 0 || b.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        next == frames_end || (next + 4 <= frames_end && head.get(next, 4).is_some_and(id))
    };
    if safe == plain || fits(safe) || !fits(plain) { safe } else { plain }
}

/// The picture in an APIC frame (PIC in 2.2) whose content is from `data` to
/// `end`, if it is stored as it is and isn't a link to one.
fn apic(head: &mut Head, version: u8, flags: u8, mut data: u64, end: u64) -> Option<Place> {
    match version {
        // Compressed or encrypted. Grouped: a byte in front.
        3 if flags & 0xC0 != 0 => return None,
        3 if flags & 0x20 != 0 => data += 1,
        // Compressed, encrypted or unsynchronised. Grouped: a byte in front;
        // with its length stated: four more.
        4 if flags & 0x0E != 0 => return None,
        4 => data += (flags & 0x40 != 0) as u64 + if flags & 0x01 != 0 { 4 } else { 0 },
        _ => {}
    }
    let b = head.get(data, end.checked_sub(data)?.min(1024) as usize)?;
    let encoding = *b.first()?;
    // The picture's kind: three letters in 2.2, a MIME type that ends with a
    // zero from 2.3 on. "-->" for a link.
    let (link, mut i) = if version == 2 {
        (b.get(1..4)? == b"-->", 4)
    } else {
        let z = b[1..].iter().position(|c| *c == 0)?;
        (&b[1..1 + z] == b"-->", z + 2)
    };
    let front = *b.get(i)? == 3;
    i += 1;
    // The description ends with a zero: two of them, on an even byte, in UTF-16.
    let rest = b.get(i..)?;
    i += match encoding {
        1 | 2 => rest.as_chunks::<2>().0.iter().position(|c| *c == [0, 0])? * 2 + 2,
        _ => rest.iter().position(|c| *c == 0)? + 1,
    };
    let at = data + i as u64;
    (!link && at < end).then(|| Place { at, len: end - at, front })
}

/// A FLAC's metadata blocks from `at` on: each picture block is noted, and
/// marked as padding for symphonia, which passes over padding with a seek.
fn flac(head: &mut Head, mut at: u64, w: &mut Walk) {
    for _ in 0..MOST {
        let Some(h) = head.get(at, 4).and_then(|b| <[u8; 4]>::try_from(b).ok()) else { return };
        let (body, size) = (at + 4, be(&h[1..]));
        if body + size > head.len {
            return;
        }
        if h[0] & 0x7F == 6 {
            w.patches.push((at, vec![h[0] & 0x80 | 1]));
            w.places.extend(flac_picture(head, body, body + size));
        }
        if h[0] & 0x80 != 0 {
            return; // the last block
        }
        at = body + size;
    }
}

/// The picture in a FLAC picture block whose content is from `at` to `end`.
fn flac_picture(head: &mut Head, mut at: u64, end: u64) -> Option<Place> {
    // Its type and the length of its MIME type; the length of its
    // description; its size, depth and colours, and the picture's length.
    let b = head.get(at, 8)?;
    let (front, mime) = (be(&b[..4]) == 3, be(&b[4..]));
    let link = mime == 3 && head.get(at + 8, 3)? == b"-->";
    at = at.checked_add(8 + mime)?;
    at = at.checked_add(4 + be(head.get(at, 4)?))?;
    let len = be(&head.get(at, 20)?[16..]);
    at = at.checked_add(20)?;
    (!link && len > 0 && at.checked_add(len)? <= end).then_some(Place { at, len, front })
}

struct Atom {
    kind: [u8; 4],
    at: u64,
    body: u64,
    end: u64,
}

/// The MP4 atom at `at`, which has to end by `end`.
fn atom(head: &mut Head, at: u64, end: u64) -> Option<Atom> {
    let h = head.get(at, 8).filter(|_| at + 8 <= end)?;
    let (size, kind) = (be(&h[..4]), [h[4], h[5], h[6], h[7]]);
    let (body, size) = match size {
        0 => (at + 8, end - at), // to the end of what it's in
        1 => (at + 16, be(head.get(at + 8, 8)?)),
        n => (at + 8, n),
    };
    let stop = at.checked_add(size).filter(|stop| *stop >= body && *stop <= end)?;
    Some(Atom { kind, at, body, end: stop })
}

/// The first atom of this kind from `at` to `end`.
fn child(head: &mut Head, mut at: u64, end: u64, kind: &[u8; 4]) -> Option<Atom> {
    for _ in 0..MOST {
        let a = atom(head, at, end)?;
        if &a.kind == kind {
            return Some(a);
        }
        at = a.end;
    }
    None
}

/// An MP4 from `start` on: each `covr` in its tag list is renamed to a name
/// symphonia doesn't know, and the pictures in it are noted.
fn mp4(head: &mut Head, start: u64, w: &mut Walk) {
    let len = head.len;
    let Some(moov) = child(head, start, len, b"moov") else { return };
    // The tags are in moov/udta/meta/ilst; some writers leave udta out.
    let udta = child(head, moov.body, moov.end, b"udta");
    for parent in [udta, Some(moov)].into_iter().flatten() {
        let Some(meta) = child(head, parent.body, parent.end, b"meta") else { continue };
        // By the standard four bytes of version and flags come first.
        // QuickTime wrote it without them.
        let list = child(head, meta.body + 4, meta.end, b"ilst").or_else(|| child(head, meta.body, meta.end, b"ilst"));
        let Some(list) = list else { continue };
        let mut at = list.body;
        for _ in 0..MOST {
            let Some(tag) = atom(head, at, list.end) else { return };
            if &tag.kind == b"covr" {
                w.patches.push((tag.at + 4, UNKNOWN_ATOM.to_vec()));
                // Each `data` atom in it is a picture, after eight bytes
                // that say its kind and language.
                let mut at = tag.body;
                for _ in 0..MOST {
                    let Some(data) = atom(head, at, tag.end) else { break };
                    if &data.kind == b"data" && data.end > data.body + 8 {
                        w.places.push(Place { at: data.body + 8, len: data.end - data.body - 8, front: false });
                    }
                    at = data.end;
                }
            }
            at = tag.end;
        }
        return;
    }
}

/// What kind of picture the bytes start as.
fn sniff(b: &[u8]) -> Option<&'static str> {
    match b {
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("image/png"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        // Two letters only: so the four bytes it keeps free are asked too.
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, ..] if b.len() >= 26 => Some("image/bmp"),
        _ => None,
    }
}

fn read(file: &File, place: &Place, file_len: u64) -> Option<Picture> {
    if place.len == 0 || place.len > MAX_BYTES || place.at.checked_add(place.len)? > file_len {
        return None;
    }
    let mut bytes = vec![0; place.len as usize];
    let mut got = 0;
    while got < bytes.len() {
        match read_at(file, &mut bytes[got..], place.at + got as u64) {
            Ok(0) | Err(_) => return None,
            Ok(more) => got += more,
        }
    }
    Some(Picture { mime: sniff(&bytes)?, bytes })
}

/// The picture symphonia finds when it opens the file as it is, for the
/// files `walk` can't look into.
fn by_symphonia(path: &Path) -> Option<Picture> {
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = probe(Box::new(File::open(path).ok()?), &hint).ok()?;
    let mut meta = format.metadata();
    let mut best: Option<(bool, Vec<u8>)> = None;
    loop {
        if let Some(rev) = meta.current() {
            for v in rev.media.visuals.iter().chain(rev.per_track.iter().flat_map(|t| &t.metadata.visuals)) {
                let front = v.usage == Some(StandardVisualKey::FrontCover);
                let better = best.as_ref().is_none_or(|(had_front, _)| front && !had_front);
                if better && v.data.len() as u64 <= MAX_BYTES && sniff(&v.data).is_some() {
                    best = Some((front, v.data.to_vec()));
                }
            }
        }
        if meta.pop().is_none() {
            break;
        }
    }
    let bytes = best?.1;
    Some(Picture { mime: sniff(&bytes)?, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::Source;
    use std::path::PathBuf;

    /// A folder for a test's files, gone with it.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("totems-artwork-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn walk_of(path: &Path) -> Walk {
        let file = File::open(path).unwrap();
        walk(&file, file.metadata().unwrap().len())
    }

    /// The walk of a file holding just these bytes.
    fn walk_bytes(bytes: &[u8]) -> Walk {
        let mut read = |buf: &mut [u8], at: u64| {
            let from = &bytes[(at as usize).min(bytes.len())..];
            let n = buf.len().min(from.len());
            buf[..n].copy_from_slice(&from[..n]);
            Ok(n)
        };
        walk_in(&mut read, bytes.len() as u64)
    }

    /// `n` bytes that start as a JPEG (or a PNG) and are lower-case letters
    /// after that: nothing in them looks like a frame or an atom.
    fn jpeg(n: usize) -> Vec<u8> {
        [0xFF, 0xD8, 0xFF, 0xE0].into_iter().chain((4..n).map(|i| b'a' + (i % 23) as u8)).collect()
    }

    fn png(n: usize) -> Vec<u8> {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A].into_iter().chain((8..n).map(|i| b'a' + (i % 19) as u8)).collect()
    }

    fn safe(n: usize) -> [u8; 4] {
        [21, 14, 7, 0].map(|shift| (n >> shift) as u8 & 0x7F)
    }

    /// An ID3v2 frame as `version` writes it.
    fn frame(version: u8, id: &str, flags: u8, body: &[u8]) -> Vec<u8> {
        let mut f = id.as_bytes().to_vec();
        match version {
            2 => f.extend(&(body.len() as u32).to_be_bytes()[1..]),
            3 => f.extend((body.len() as u32).to_be_bytes().into_iter().chain([0, flags])),
            _ => f.extend(safe(body.len()).into_iter().chain([0, flags])),
        }
        f.extend(body);
        f
    }

    /// An ID3v2 tag of these frames with some padding after them.
    fn tag(version: u8, flags: u8, frames: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = frames.concat().into_iter().chain([0; 300]).collect();
        [b"ID3".as_slice(), &[version, 0, flags], &safe(body.len()), &body].concat()
    }

    /// What an APIC frame holds: a picture of this type, described in Latin-1.
    fn apic_of(kind: u8, picture: &[u8]) -> Vec<u8> {
        [&[0], b"image/jpeg\0".as_slice(), &[kind], b"Cover\0", picture].concat()
    }

    /// Audio that isn't: the walk doesn't look at it.
    const REST: [u8; 700] = [0xAA; 700];

    fn title(version: u8) -> Vec<u8> {
        frame(version, if version == 2 { "TT2" } else { "TIT2" }, 0, b"\0A song")
    }

    #[test]
    fn a_picture_in_an_id3_tag_is_found_in_every_version() {
        let d = Dir::new("id3");
        let pic = jpeg(900);
        let check = |name: &str, tag: Vec<u8>| {
            let p = d.file("a.mp3", &[tag.as_slice(), &REST].concat());
            let w = walk_of(&p);
            assert_eq!((w.skip, w.patches.len()), (tag.len() as u64, 0), "{name}: read from behind the tag");
            let got = artwork(&p).unwrap_or_else(|| panic!("{name}: no picture"));
            assert!(got.mime == "image/jpeg" && got.bytes == pic, "{name}: {} bytes", got.bytes.len());
        };
        for v in [3, 4] {
            check(&format!("2.{v}"), tag(v, 0, &[title(v), frame(v, "APIC", 0, &apic_of(3, &pic)), frame(v, "TALB", 0, b"\0An album")]));
            // Described in UTF-16, which ends with two zeros on an even byte.
            let utf16 = [&[1], b"image/jpeg\0".as_slice(), &[3, 0xFF, 0xFE, b'C', 0, b'v', 0, 0, 0], &pic].concat();
            check(&format!("2.{v}, UTF-16"), tag(v, 0, &[frame(v, "APIC", 0, &utf16)]));
        }
        // 2.2: three letters for the frame and for the picture's kind.
        check("2.2", tag(2, 0, &[title(2), frame(2, "PIC", 0, &[&[0], b"JPG".as_slice(), &[3], b"\0", &pic].concat())]));
        // 2.3 with an extended header (its size, flags, padding size) and a grouped frame.
        let grouped = frame(3, "APIC", 0x20, &[&[7], apic_of(3, &pic).as_slice()].concat());
        let extended = [b"ID3".as_slice(), &[3, 0, 0x40], &safe(10 + grouped.len()), &[0, 0, 0, 6, 0, 0, 0, 0, 0, 0], &grouped].concat();
        check("2.3, extended header, grouped", extended);
        // 2.4 with the frame's length stated in front of it.
        let stated = [safe(apic_of(3, &pic).len()).as_slice(), &apic_of(3, &pic)].concat();
        check("2.4, length stated", tag(4, 0, &[frame(4, "APIC", 0x01, &stated)]));
        // 2.4 by a tagger that wrote its sizes plain: 913 as 00 00 03 91, and
        // 300 as 00 00 01 2C, which seven bits a byte would read as 172.
        for n in [900, 287] {
            let (pic, mut plain) = (jpeg(n), frame(3, "APIC", 0, &apic_of(3, &jpeg(n))));
            plain.extend(title(4));
            let p = d.file("plain.mp3", &[tag(4, 0, &[plain]).as_slice(), &REST].concat());
            assert!(artwork(&p).is_some_and(|got| got.bytes == pic), "sizes written plain, {n} bytes");
        }
        // The front cover, wherever it comes; else the first picture.
        let (back, other) = (jpeg(500), png(400));
        check("the front cover is second", tag(3, 0, &[frame(3, "APIC", 0, &apic_of(4, &back)), frame(3, "APIC", 0, &apic_of(3, &pic))]));
        let p = d.file("b.mp3", &[tag(3, 0, &[frame(3, "APIC", 0, &apic_of(4, &other)), frame(3, "APIC", 0, &apic_of(0, &back))]).as_slice(), &REST].concat());
        assert!(artwork(&p).is_some_and(|got| got.mime == "image/png" && got.bytes == other));
        // Tagged twice: read from behind both.
        let two = [tag(3, 0, &[title(3)]), tag(4, 0, &[frame(4, "APIC", 0, &apic_of(3, &pic))])].concat();
        check("two tags", two);
    }

    #[test]
    fn what_cannot_be_read_as_it_is_is_left_to_symphonia() {
        let d = Dir::new("left");
        let pic = jpeg(900);
        let picture = frame(3, "APIC", 0, &apic_of(3, &pic));
        // Unsynchronised as a whole: the tag is left where it is.
        let w = walk_of(&d.file("a.mp3", &[tag(3, 0x80, &[picture]).as_slice(), &REST].concat()));
        assert!(!w.hides() && w.places.is_empty());
        // No picture in it: nothing to hide, and nothing found.
        let p = d.file("b.mp3", &[tag(3, 0, &[title(3)]).as_slice(), &REST].concat());
        assert!(!walk_of(&p).hides() && artwork(&p).is_none());
        // Compressed (2.3), unsynchronised (2.4), or only a link to a picture:
        // kept from symphonia when the audio is opened, and not handed out here.
        let link = [&[0], b"-->\0".as_slice(), &[3], b"\0", b"http://example.invalid/cover.jpg"].concat();
        for (v, flags, body) in [(3, 0x80, apic_of(3, &pic)), (4, 0x02, apic_of(3, &pic)), (3, 0, link)] {
            let t = tag(v, 0, &[frame(v, "APIC", flags, &body)]);
            let w = walk_of(&d.file("c.mp3", &[t.as_slice(), &REST].concat()));
            assert!(w.skip == t.len() as u64 && w.places.is_empty(), "2.{v}, flags {flags:#x}");
        }
        // Not a picture of any kind Totems names.
        let p = d.file("d.mp3", &[tag(3, 0, &[frame(3, "APIC", 0, &apic_of(3, &[b'x'; 400]))]).as_slice(), &REST].concat());
        assert!(walk_of(&p).hides() && artwork(&p).is_none());
        // Nor one over the limit (33 MiB here), though it's kept from symphonia all the same.
        let huge = tag(3, 0, &[frame(3, "APIC", 0, &apic_of(3, &jpeg(33 << 20)))]);
        let p = d.file("e.mp3", &[huge.as_slice(), &REST].concat());
        let w = walk_of(&p);
        assert!(w.skip == huge.len() as u64 && w.places.len() == 1 && w.places[0].len == 33 << 20 && artwork(&p).is_none());
    }

    fn block(kind: u8, body: &[u8]) -> Vec<u8> {
        [&[kind], &(body.len() as u32).to_be_bytes()[1..], body].concat()
    }

    /// What a FLAC picture block holds.
    fn flac_picture_of(kind: u32, picture: &[u8]) -> Vec<u8> {
        let n = |n: usize| (n as u32).to_be_bytes();
        [&kind.to_be_bytes(), &n(9), b"image/png".as_slice(), &n(5), b"Cover", &[0; 16], &n(picture.len()), picture].concat()
    }

    #[test]
    fn a_flac_picture_block_is_found_and_marked_as_padding() {
        let d = Dir::new("flac");
        let (pic, back) = (png(1200), jpeg(700));
        let flac = [b"fLaC".as_slice(), &block(0, &[0; 34]), &block(6, &flac_picture_of(4, &back)), &block(4, &[1; 40]), &block(6, &flac_picture_of(3, &pic)), &block(0x81, &[0; 64]), &REST].concat();
        let p = d.file("a.flac", &flac);
        let w = walk_of(&p);
        let second = 42 + 4 + flac_picture_of(4, &back).len() as u64 + 44;
        assert_eq!((w.skip, &w.patches), (0, &vec![(42, vec![1]), (second, vec![1])]));
        assert!(artwork(&p).is_some_and(|got| got.mime == "image/png" && got.bytes == pic), "the front cover, though it's second");
        // The last block keeps its mark; an ID3v2 tag in front without a
        // picture stays in front.
        let t = tag(3, 0, &[title(3)]);
        let flac = [t.as_slice(), b"fLaC", &block(0, &[0; 34]), &block(0x86, &flac_picture_of(3, &pic)), &REST].concat();
        let p = d.file("b.flac", &flac);
        let w = walk_of(&p);
        assert_eq!((w.skip, &w.patches), (0, &vec![(t.len() as u64 + 42, vec![0x81])]));
        assert!(artwork(&p).is_some_and(|got| got.bytes == pic));
    }

    fn atom_of(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&(8 + body.len() as u32).to_be_bytes(), kind.as_slice(), body].concat()
    }

    /// An MP4's tag list with a cover in it.
    fn ilst_of(picture: &[u8]) -> Vec<u8> {
        let text = atom_of(b"\xA9too", &atom_of(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], b"Totems".as_slice()].concat()));
        let cover = atom_of(b"covr", &atom_of(b"data", &[&[0, 0, 0, 13, 0, 0, 0, 0], picture].concat()));
        atom_of(b"ilst", &[text, cover].concat())
    }

    #[test]
    fn an_mp4_cover_is_found_and_renamed() {
        let d = Dir::new("mp4");
        let pic = jpeg(1500);
        let hdlr = atom_of(b"hdlr", &[0; 25]);
        let standard = atom_of(b"meta", &[&[0; 4], hdlr.as_slice(), &ilst_of(&pic)].concat());
        let quicktime = atom_of(b"meta", &[hdlr.as_slice(), &ilst_of(&pic)].concat());
        let (ftyp, mvhd, trak) = (atom_of(b"ftyp", b"M4A \0\0\0\0"), atom_of(b"mvhd", &[0; 100]), atom_of(b"trak", &[0; 300]));
        // mdat with its size in 64 bits, as a long recording has it.
        let mdat = [&[0, 0, 0, 1], b"mdat".as_slice(), &(16u64 + 900).to_be_bytes(), &[0x55; 900]].concat();
        let files = [
            ("in udta", [ftyp.as_slice(), &mdat, &atom_of(b"moov", &[mvhd.as_slice(), &trak, &atom_of(b"udta", &standard)].concat())].concat()),
            ("moov first, meta straight in it", [ftyp.as_slice(), &atom_of(b"moov", &[mvhd.as_slice(), &standard, &trak].concat()), &mdat].concat()),
            ("QuickTime's meta", [ftyp.as_slice(), &atom_of(b"moov", &[mvhd.as_slice(), &atom_of(b"udta", &quicktime)].concat()), &mdat].concat()),
        ];
        for (name, bytes) in files {
            let p = d.file("a.m4a", &bytes);
            let w = walk_of(&p);
            let covr = bytes.windows(4).position(|w| w == b"covr").unwrap() as u64;
            assert_eq!((w.skip, &w.patches), (0, &vec![(covr, UNKNOWN_ATOM.to_vec())]), "{name}");
            assert!(artwork(&p).is_some_and(|got| got.mime == "image/jpeg" && got.bytes == pic), "{name}");
        }
    }

    /// Cut anywhere, or with any byte of its headers wrong: nothing is read
    /// from past the end, nothing runs away, and what's hidden is in the file.
    #[test]
    fn a_broken_file_does_no_harm() {
        let d = Dir::new("broken");
        let pic = jpeg(600);
        let id3 = |v: u8| {
            let old = [&[0], b"JPG".as_slice(), &[3], b"\0", &pic].concat();
            let picture = if v == 2 { frame(2, "PIC", 0, &old) } else { frame(v, "APIC", 0, &apic_of(3, &pic)) };
            [tag(v, 0, &[title(v), picture, title(v)]).as_slice(), &REST[..100]].concat()
        };
        let flac = [b"fLaC".as_slice(), &block(0, &[0; 34]), &block(6, &flac_picture_of(3, &pic)), &block(0x81, &[0; 64]), &REST[..100]].concat();
        let meta = atom_of(b"meta", &[&[0; 4], atom_of(b"hdlr", &[0; 25]).as_slice(), &ilst_of(&pic)].concat());
        let mp4 = [atom_of(b"ftyp", b"M4A \0\0\0\0"), atom_of(b"moov", &[atom_of(b"mvhd", &[0; 100]), atom_of(b"udta", &meta)].concat()), atom_of(b"mdat", &REST[..100])].concat();
        for (name, whole) in [("a.mp3", id3(3)), ("b.mp3", id3(4)), ("c.mp3", id3(2)), ("a.flac", flac), ("a.m4a", mp4)] {
            // Every cut and every wrong byte, walked in memory.
            let sane = |bytes: &[u8], what: &str| {
                let (w, len) = (walk_bytes(bytes), bytes.len() as u64);
                assert!(w.skip <= len && w.patches.iter().all(|(at, b)| *at >= w.skip && at + b.len() as u64 <= len), "{name}, {what}");
                assert!(w.places.iter().all(|p| p.len > 0 && p.at > 0), "{name}, {what}");
                w.hides()
            };
            assert!(sane(&whole, "whole"), "{name}: its picture is found");
            // A sample of them as files: the picture, and the open for audio
            // (it is no audio: an error, not a crash).
            let opened = |bytes: &[u8], what: &str| {
                let p = d.file(name, bytes);
                assert!(artwork(&p).is_none_or(|got| got.bytes.len() <= bytes.len()), "{name}, {what}");
                assert!(Source::open(&p).is_err(), "{name}, {what}");
            };
            for cut in 0..whole.len() {
                let hides = sane(&whole[..cut], &format!("cut at {cut}"));
                if cut % 97 == 0 || (hides && cut % 11 == 0 && cut < 400) {
                    opened(&whole[..cut], &format!("cut at {cut}"));
                }
            }
            for at in 0..whole.len() {
                for wrong in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                    let mut bytes = whole.clone();
                    bytes[at] = wrong;
                    sane(&bytes, &format!("byte {at} is {wrong:#x}"));
                    if at % 53 == 0 && wrong == 0xFF {
                        opened(&bytes, &format!("byte {at} is {wrong:#x}"));
                    }
                }
            }
        }
        // As many frames, blocks or atoms as fit, none of them a picture.
        let frames: Vec<Vec<u8>> = (0..20_000).map(|_| frame(3, "TXXX", 0, b"")).collect();
        assert!(!walk_bytes(&tag(3, 0, &frames)).hides());
        let blocks: Vec<u8> = (0..20_000).flat_map(|_| block(1, b"")).collect();
        assert!(!walk_bytes(&[b"fLaC".as_slice(), &blocks].concat()).hides());
        let atoms: Vec<u8> = (0..20_000).flat_map(|_| atom_of(b"free", b"")).collect();
        assert!(!walk_bytes(&[atom_of(b"ftyp", b"M4A \0\0\0\0"), atoms].concat()).hides());
    }

    #[test]
    fn kinds_are_told_from_the_bytes() {
        let bmp = [b"BM".as_slice(), &[70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0], &[0; 60]].concat();
        let webp = [b"RIFF".as_slice(), &[20, 0, 0, 0], b"WEBPVP8 ", &[0; 20]].concat();
        for (bytes, kind) in [(jpeg(40), Some("image/jpeg")), (png(40), Some("image/png")), (b"GIF89a....".to_vec(), Some("image/gif")), (webp, Some("image/webp")), (bmp, Some("image/bmp"))] {
            assert_eq!(sniff(&bytes), kind);
        }
        for bytes in [b"".as_slice(), b"BM", b"BMP is not one, nor is this text", b"RIFF\x24\0\0\0WAVEfmt ", b"<svg xmlns=", b"\xFF\xD8"] {
            assert_eq!(sniff(bytes), None, "{bytes:?}");
        }
        assert!(may_hold("MP3") && may_hold("m4a") && may_hold("flac") && !may_hold("wav") && !may_hold("ogg") && !may_hold(""));
    }

    fn ffmpeg(args: &[&str], out: &Path) -> bool {
        let run = std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(out).status();
        run.is_ok_and(|s| s.success())
    }

    /// The sound and a cover of `side` pixels of noise, which no JPEG makes small.
    fn sound_and_cover(d: &Dir, side: u32) -> Option<(PathBuf, PathBuf)> {
        let (wav, cover) = (d.0.join("sound.wav"), d.0.join("cover.jpg"));
        let noise = format!("nullsrc=s={side}x{side},geq=lum='random(1)*255':cb=128:cr=128");
        let made = ffmpeg(&["-f", "lavfi", "-i", "aevalsrc='0.4*sin(2*PI*(200*t+30*t*t))':d=6:s=44100", "-ac", "2"], &wav)
            && ffmpeg(&["-f", "lavfi", "-i", &noise, "-frames:v", "1", "-q:v", "2"], &cover);
        if !made {
            eprintln!("ffmpeg not found; skipping");
        }
        made.then_some((wav, cover))
    }

    /// The four kinds of file the walk hides a cover in, with this cover.
    fn with_cover(d: &Dir, wav: &Path, cover: &Path) -> Vec<PathBuf> {
        let kinds: [(&str, &[&str]); 4] = [("a.flac", &[]), ("a.mp3", &["-id3v2_version", "3"]), ("b.mp3", &["-id3v2_version", "4"]), ("a.m4a", &["-c:a", "aac"])];
        let made = kinds.iter().map(|(name, more)| {
            let p = d.0.join(name);
            let (wav, cover) = (wav.to_str().unwrap(), cover.to_str().unwrap());
            let args = [&["-i", wav, "-i", cover, "-map", "0:a", "-map", "1:v", "-c:v", "copy", "-disposition:v", "attached_pic"], *more].concat();
            assert!(ffmpeg(&args, &p), "{name}");
            p
        });
        made.collect()
    }

    fn samples(path: &Path, hide: bool, from: Option<f64>) -> Vec<f32> {
        let mut s = Source::open_with(path, hide).unwrap();
        if let Some(secs) = from {
            s.seek(secs).unwrap();
        }
        let (mut all, mut buf) = (Vec::new(), Vec::new());
        while s.next(&mut buf).is_some() {
            all.extend_from_slice(&buf);
        }
        all
    }

    /// Real files (ffmpeg's): the cover comes out as it went in, symphonia
    /// doesn't get to read it, and not a sample is different for that, from
    /// the start or after a seek. Needs ffmpeg.
    #[test]
    fn a_file_plays_the_same_with_its_cover_out_of_sight() {
        let d = Dir::new("plays");
        let Some((wav, cover)) = sound_and_cover(&d, 600) else { return };
        let picture = std::fs::read(&cover).unwrap();
        assert!(picture.len() > 2 * 64 * 1024, "bigger than symphonia reads at once: {}", picture.len());
        for p in with_cover(&d, &wav, &cover) {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            let got = artwork(&p).unwrap_or_else(|| panic!("{name}: no picture"));
            assert!(got.mime == "image/jpeg" && got.bytes == picture, "{name}: {} bytes for {}", got.bytes.len(), picture.len());
            let (mut hidden, mut plain) = (Source::open_with(&p, true).unwrap(), Source::open_with(&p, false).unwrap());
            assert_eq!((hidden.pictures_held(), plain.pictures_held()), (0, 1), "{name}");
            assert_eq!(format!("{:?}", hidden.info), format!("{:?}", plain.info), "{name}");
            for from in [None, Some(0.0), Some(0.37), Some(2.25), Some(5.9)] {
                let (a, b) = (samples(&p, true, from), samples(&p, false, from));
                assert!(a.len() > 1000 && a == b, "{name} from {from:?}: {} and {} samples", a.len(), b.len());
            }
        }
        // The same sound without a cover is opened as before: nothing hidden.
        let plain = d.0.join("plain.flac");
        assert!(ffmpeg(&["-i", wav.to_str().unwrap()], &plain));
        assert!(!walk_of(&plain).hides() && artwork(&plain).is_none() && Source::open(&plain).is_ok());
    }

    /// What a cover costs an open, hidden and as symphonia reads it, and what
    /// reading it for show costs. Needs ffmpeg.
    /// `cargo test --release bench_cover -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_cover() {
        let d = Dir::new("bench");
        let Some((wav, cover)) = sound_and_cover(&d, 3000) else { return };
        println!("cover: {} bytes", std::fs::metadata(&cover).unwrap().len());
        let median = |f: &mut dyn FnMut()| {
            (0..100).for_each(|_| f()); // the first ones are slower, whatever is measured
            let mut each: Vec<f64> = (0..300)
                .map(|_| {
                    let t = std::time::Instant::now();
                    f();
                    t.elapsed().as_secs_f64() * 1e6
                })
                .collect();
            each.sort_by(f64::total_cmp);
            each[each.len() / 2]
        };
        let mut files = with_cover(&d, &wav, &cover);
        for name in ["plain.flac", "plain.mp3", "plain.m4a"] {
            let p = d.0.join(name);
            assert!(ffmpeg(&["-i", wav.to_str().unwrap()], &p));
            files.push(p);
        }
        for p in files {
            let hidden = median(&mut || drop(Source::open_with(&p, true)));
            let read = median(&mut || drop(Source::open_with(&p, false)));
            let shown = median(&mut || drop(artwork(&p)));
            println!("{:<10} open {hidden:>5.0} us (the cover read with it: {read:>5.0}), artwork {shown:>5.0} us", p.file_name().unwrap().to_string_lossy());
        }
    }
}

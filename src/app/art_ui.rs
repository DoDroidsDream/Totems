//! View › Album Artwork: the picture inside the selected file, in the
//! spectrum analyser's place (one or the other, never both). [Liam
//! 2026-12-27] The phone's, on the PC.
//!
//! It is read, decoded and shrunk to the very pixels it is drawn on by a
//! thread of its own, `artwork`; the newest request wins. Switched off there
//! is neither thread nor picture.

use super::Palette;
use crate::workers::Stamp;
use crossbeam_channel::Sender;
use eframe::egui::{self, Color32, ColorImage, Rect, Stroke, pos2, vec2};
use fast_image_resize::{PixelType, images::Image};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use parking_lot::Mutex;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the last file's picture stays while the next one's is read.
/// Down an album, whose files all have the same one, nothing flickers; a
/// drive that has to wake up first leaves the section empty, not wrong.
const LINGER: Duration = Duration::from_millis(250);

/// A picture that takes more than this as pixels is none: 8,192 square. A
/// few bytes can claim to be any size.
const MOST_BYTES: u64 = 256 << 20;

/// A file, as the index has it.
pub(super) type FileNow = (PathBuf, Stamp);

/// What is asked for: the file's picture for this many pixels.
#[derive(Clone, PartialEq)]
struct Job {
    file: FileNow,
    room: [usize; 2],
}

/// A picture no bigger than the room it is for. `id` goes by its bytes and
/// that room: the next file's is often the same one.
#[derive(Clone)]
struct Picture {
    id: u64,
    image: Arc<ColorImage>,
}

/// What was asked for, and the file's picture if it has one; or the file
/// can't be read now (locked, or its drive is away).
type Answer = (Job, Result<Option<Picture>, Unreadable>);

struct Unreadable;

pub(super) struct Artwork {
    jobs: Sender<Job>,
    /// The thread's last answer, until a frame takes it.
    answer: Arc<Mutex<Option<Answer>>>,
    /// The last frame's, and whether it has been asked for.
    wanted: Option<Job>,
    asked: bool,
    /// When a file that couldn't be read is tried again, and the wait after
    /// that: 1 s, 2, 4... up to 32 s, as for its waveform.
    again: Option<(Instant, u64)>,
    /// Since when the picture that is up is another file's.
    since: Instant,
    /// The file last answered for, and its picture (`Picture::id`) if it has
    /// one: what is drawn.
    shown: Option<(FileNow, Option<(u64, egui::TextureHandle)>)>,
}

impl Artwork {
    pub(super) fn new(ctx: &egui::Context) -> Artwork {
        let (jobs, rx) = crossbeam_channel::unbounded::<Job>();
        let answer = Arc::new(Mutex::new(None));
        let (ctx, out) = (ctx.clone(), answer.clone());
        std::thread::Builder::new()
            .name("artwork".into())
            .spawn(move || {
                let mut last: Option<Picture> = None;
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    // One that makes its decoder panic is no picture.
                    let got = catch_unwind(AssertUnwindSafe(|| read(&job, last.as_ref()))).unwrap_or(Ok(None));
                    if let Ok(Some(new)) = &got {
                        last = Some(new.clone());
                    }
                    *out.lock() = Some((job, got));
                    ctx.request_repaint();
                }
            })
            .expect("spawn artwork worker");
        Artwork { jobs, answer, wanted: None, asked: false, again: None, since: Instant::now(), shown: None }
    }

    /// One frame in `rect` (on whole pixels): the picture of `file`, whole
    /// and in the middle, on the list's background; without one, nothing.
    /// `wait`: its sound is being opened, which goes before.
    pub(super) fn show(&mut self, ui: &egui::Ui, rect: Rect, p: &Palette, file: Option<FileNow>, wait: bool) {
        let ppp = ui.ctx().pixels_per_point();
        let area = Rect::from_min_max(rect.min + vec2(0.0, 1.0 / ppp), rect.max);
        let room = [area.width(), area.height()].map(|v| (v * ppp).round().max(0.0) as usize);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, p.list_bg);
        painter.hline(rect.x_range(), rect.top() + 0.5 / ppp, Stroke::new(1.0 / ppp, p.header_border));
        if room.contains(&0) {
            return;
        }
        self.follow(ui.ctx(), file.map(|file| Job { file, room }), wait);
        if let Some((_, Some((_, texture)))) = &self.shown {
            let size = fitted(texture.size(), room);
            let min = area.min + vec2(((room[0] - size[0]) / 2) as f32, ((room[1] - size[1]) / 2) as f32) / ppp;
            let on = Rect::from_min_size(min, vec2(size[0] as f32, size[1] as f32) / ppp);
            painter.image(texture.id(), on, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }

    /// Ask for `job` if it is a new one, and take the answer there is.
    fn follow(&mut self, ctx: &egui::Context, job: Option<Job>, wait: bool) {
        if self.wanted != job {
            // Files passed by with a key held don't start the time anew.
            let of = |j: &Option<Job>| j.as_ref().map(|j| j.file.clone());
            if of(&self.wanted) != of(&job) {
                self.again = None;
                if self.shown.as_ref().map(|(file, _)| file) == of(&self.wanted).as_ref() {
                    self.since = Instant::now();
                }
            }
            (self.wanted, self.asked) = (job, false);
        }
        if let Some((at, _)) = self.again.filter(|_| self.asked) {
            match at.checked_duration_since(Instant::now()) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => self.asked = false,
            }
        }
        if let Some(job) = self.wanted.as_ref().filter(|_| !self.asked && !wait) {
            let _ = self.jobs.send(job.clone());
            self.asked = true;
        }
        let file = self.wanted.as_ref().map(|w| &w.file);
        // (An answer for a file that was passed by is dropped.)
        let answer = self.answer.lock().take();
        if let Some((job, picture)) = answer.filter(|(j, _)| Some(&j.file) == file) {
            self.again = picture.is_err().then(|| {
                let wait = self.again.map_or(1, |(_, next)| next);
                ctx.request_repaint_after(Duration::from_secs(wait));
                (Instant::now() + Duration::from_secs(wait), (wait * 2).min(32))
            });
            let picture = picture.unwrap_or(None);
            let old = self.shown.take().and_then(|(_, texture)| texture);
            let texture = picture.map(|new| match old {
                Some((id, texture)) if id == new.id => (id, texture),
                _ => (new.id, ctx.load_texture("album artwork", new.image, egui::TextureOptions::LINEAR)),
            });
            self.shown = Some((job.file, texture));
        }
        if self.shown.as_ref().is_some_and(|(of, _)| Some(of) != file) {
            match LINGER.checked_sub(self.since.elapsed()).filter(|_| file.is_some()) {
                Some(left) => ctx.request_repaint_after(left),
                None => self.shown = None,
            }
        }
    }
}

/// The picture of a file; `last` again if it is the same.
fn read(job: &Job, last: Option<&Picture>) -> Result<Option<Picture>, Unreadable> {
    match totems_core::artwork::artwork(&job.file.0) {
        Some(picture) => Ok(drawn(&picture, job.room, last)),
        None if std::fs::File::open(&job.file.0).is_err() => Err(Unreadable),
        None => Ok(None),
    }
}

fn drawn(picture: &totems_core::artwork::Picture, room: [usize; 2], last: Option<&Picture>) -> Option<Picture> {
    let mut hash = DefaultHasher::new();
    (&picture.bytes, room).hash(&mut hash);
    let id = hash.finish();
    match last.filter(|l| l.id == id) {
        Some(same) => Some(same.clone()),
        None => Some(Picture { id, image: Arc::new(decode(picture, room)?) }),
    }
}

/// The picture as pixels, shrunk to fit `room` if it is bigger. A smaller
/// one is left as it is: the graphics card enlarges it as it is drawn.
fn decode(picture: &totems_core::artwork::Picture, room: [usize; 2]) -> Option<ColorImage> {
    let mut reader = ImageReader::with_format(std::io::Cursor::new(&picture.bytes), ImageFormat::from_mime_type(picture.mime)?);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MOST_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if (u64::from(w) * u64::from(h) * 4).max(decoder.total_bytes()) > MOST_BYTES {
        return None;
    }
    let turned = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(turned);
    let (w, h) = (image.width(), image.height());
    let mut rgba = image.into_rgba8().into_raw();
    let mut size = [w as usize, h as usize];
    let to = fitted(size, room);
    if to[0] < size[0] || to[1] < size[1] {
        let big = Image::from_vec_u8(w, h, rgba, PixelType::U8x4).ok()?;
        let mut small = Image::new(to[0] as u32, to[1] as u32, PixelType::U8x4);
        fast_image_resize::Resizer::new().resize(&big, &mut small, None).ok()?; // Lanczos
        (rgba, size) = (small.into_vec(), to);
    }
    Some(ColorImage::from_rgba_unmultiplied(size, &rgba))
}

/// The size of a picture that fills `room` as far as it can, whole and in
/// its own proportions.
fn fitted(size: [usize; 2], room: [usize; 2]) -> [usize; 2] {
    let scale = (room[0] as f64 / size[0] as f64).min(room[1] as f64 / size[1] as f64);
    [0, 1].map(|i| ((size[i] as f64 * scale).round() as usize).clamp(1, room[i].max(1)))
}

#[cfg(test)]
impl Artwork {
    /// The file whose picture is up, and the texture it is.
    pub(super) fn up(&self) -> Option<(&std::path::Path, Option<egui::TextureId>)> {
        self.shown.as_ref().map(|((path, _), t)| (path.as_path(), t.as_ref().map(|(_, t)| t.id())))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// A picture whose left half is one colour and its right half another.
    pub fn halves(w: u32, h: u32, left: [u8; 3], right: [u8; 3], format: ImageFormat) -> Vec<u8> {
        let image = RgbImage::from_fn(w, h, |x, _| Rgb(if x < w / 2 { left } else { right }));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// The start of an MP3 with that picture as its front cover (ID3v2.3).
    pub fn with_cover(picture: &[u8]) -> Vec<u8> {
        let body = [b"\0image/png\0\x03\0".as_slice(), picture].concat();
        let frame = [b"APIC".as_slice(), &(body.len() as u32).to_be_bytes(), &[0, 0], &body].concat();
        let size = [21, 14, 7, 0].map(|shift| (frame.len() >> shift) as u8 & 0x7F);
        [b"ID3\x03\0\0".as_slice(), &size, &frame, &[0xAA; 700]].concat()
    }

    const RED: [u8; 3] = [200, 30, 20];
    const BLUE: [u8; 3] = [20, 40, 210];

    #[test]
    fn a_picture_fills_the_room_whole_and_in_its_own_proportions() {
        assert_eq!(fitted([1000, 1000], [2400, 530]), [530, 530]);
        assert_eq!(fitted([1600, 900], [2400, 530]), [942, 530]);
        assert_eq!(fitted([1600, 900], [800, 530]), [800, 450]);
        assert_eq!(fitted([90, 160], [2400, 530]), [298, 530], "a small one is drawn bigger");
        assert_eq!(fitted([5000, 1], [300, 100]), [300, 1]);
    }

    /// Every kind the core hands out, shrunk to the pixels it's drawn on.
    #[test]
    fn every_kind_of_picture_is_decoded() {
        use ImageFormat::*;
        let near = |c: Color32, want: [u8; 3]| [c.r(), c.g(), c.b()].iter().zip(want).all(|(a, b)| a.abs_diff(b) < 8) && c.a() == 255;
        for (format, mime) in [(Jpeg, "image/jpeg"), (Png, "image/png"), (Gif, "image/gif"), (WebP, "image/webp"), (Bmp, "image/bmp")] {
            let of = |bytes, room| decode(&totems_core::artwork::Picture { mime, bytes }, room).unwrap();
            let big = of(halves(1200, 600, RED, BLUE, format), [300, 300]);
            assert_eq!(big.size, [300, 150], "{mime}");
            assert!(near(big[(5, 5)], RED) && near(big[(294, 144)], BLUE), "{mime}: {:?} {:?}", big[(5, 5)], big[(294, 144)]);
            let small = of(halves(40, 20, RED, BLUE, format), [300, 300]);
            assert_eq!(small.size, [40, 20], "{mime}: enlarged as it is drawn");
        }
    }

    /// A picture cut short, one that isn't one, and a few bytes that claim
    /// to be 60,000 pixels square.
    #[test]
    fn a_damaged_picture_is_none() {
        let png = halves(64, 64, RED, BLUE, ImageFormat::Png);
        let decode = |mime, bytes: &[u8]| decode(&totems_core::artwork::Picture { mime, bytes: bytes.to_vec() }, [100, 100]);
        assert!(decode("image/png", &png).is_some());
        assert!(decode("image/png", &png[..40]).is_none());
        assert!(decode("image/jpeg", &png).is_none());
        // The BMP header's width and height, in pixels.
        let mut bmp = halves(8, 8, RED, BLUE, ImageFormat::Bmp);
        for at in [18, 22] {
            bmp[at..at + 4].copy_from_slice(&60_000u32.to_le_bytes());
        }
        assert!(decode("image/bmp", &bmp).is_none());
        // Grey, a byte a pixel in the file and four here.
        let mut grey = std::io::Cursor::new(Vec::new());
        image::GrayImage::new(8193, 8193).write_to(&mut grey, ImageFormat::Png).unwrap();
        assert!(decode("image/png", grey.get_ref()).is_none());
    }

    /// The drive comes back, or the program that had the file lets go of it.
    #[test]
    fn a_file_that_could_not_be_read_is_tried_again() {
        let path = std::env::temp_dir().join(format!("totems-cover-later-{}.mp3", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let ctx = egui::Context::default();
        let mut a = Artwork::new(&ctx);
        let job = || Some(Job { file: (path.clone(), (1, 1)), room: [100, 100] });
        let t = Instant::now();
        while a.again.is_none() {
            a.follow(&ctx, job(), false);
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(a.asked && a.up().is_some_and(|(_, t)| t.is_none()));
        std::fs::write(&path, with_cover(&halves(64, 64, RED, BLUE, ImageFormat::Png))).unwrap();
        let (due, next) = a.again.unwrap();
        assert!(next == 2 && due > Instant::now());
        while a.up().is_none_or(|(_, t)| t.is_none()) {
            a.follow(&ctx, job(), false);
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(Instant::now() >= due && a.again.is_none());
        let _ = std::fs::remove_file(&path);
    }

    /// The last file's picture stays up while the next one's is read, but
    /// not for long; and a file is not read while its sound is being opened.
    #[test]
    fn the_last_picture_lingers_and_the_sound_goes_first() {
        let ctx = egui::Context::default();
        let mut a = Artwork::new(&ctx);
        let job = |name: &str| Some(Job { file: (PathBuf::from(name), (1, 1)), room: [100, 100] });
        let texture = ctx.load_texture("t", ColorImage::filled([1, 1], Color32::RED), egui::TextureOptions::LINEAR);
        a.follow(&ctx, job("a"), true);
        a.shown = Some(((PathBuf::from("a"), (1, 1)), Some((7, texture))));
        a.follow(&ctx, job("b"), true);
        assert!(!a.asked && a.up().is_some_and(|(p, t)| p.ends_with("a") && t.is_some()));
        let since = a.since;
        a.follow(&ctx, job("c"), true);
        assert_eq!(a.since, since, "a key held down");
        a.follow(&ctx, job("b"), true);
        a.since -= LINGER;
        a.follow(&ctx, job("b"), true);
        assert!(!a.asked && a.shown.is_none(), "a drive that takes its time");
        a.follow(&ctx, job("b"), false);
        assert!(a.asked);
        // Nothing selected and nothing playing: nothing up, at once.
        a.shown = Some(((PathBuf::from("b"), (1, 1)), None));
        a.follow(&ctx, None, false);
        assert!(a.shown.is_none());
    }

    /// From a file on the disk to the pixels: `cargo test --release
    /// bench_artwork -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_artwork() {
        let path = std::env::temp_dir().join(format!("totems-bench-cover-{}.mp3", std::process::id()));
        for side in [600u32, 1400, 3000] {
            // Not flat, or there'd be nothing to decode.
            let photo = RgbImage::from_fn(side, side, |x, y| {
                let v = |k: u32| (((x * k) ^ (y * 3)) % 61 + (x / 9 + y / (5 + k)) % 190) as u8;
                Rgb([v(1), v(2), v(3)])
            });
            for (format, mime) in [(ImageFormat::Jpeg, "image/jpeg"), (ImageFormat::Png, "image/png")] {
                let mut bytes = std::io::Cursor::new(Vec::new());
                photo.write_to(&mut bytes, format).unwrap();
                let bytes = bytes.into_inner();
                std::fs::write(&path, with_cover(&bytes)).unwrap();
                let job = Job { file: (path.clone(), (0, 0)), room: [2136, 534] };
                let time = |last: Option<&Picture>| {
                    let mut ms: Vec<f64> = (0..15)
                        .map(|_| {
                            let t = Instant::now();
                            assert!(std::hint::black_box(read(&job, last)).is_ok_and(|p| p.is_some()));
                            t.elapsed().as_secs_f64() * 1e3
                        })
                        .collect();
                    ms.sort_by(f64::total_cmp);
                    ms[7]
                };
                let same = read(&job, None).ok().flatten().unwrap();
                println!("{side} px {mime} {} KB: {:.1} ms, the same one again {:.2} ms", bytes.len() / 1024, time(None), time(Some(&same)));
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

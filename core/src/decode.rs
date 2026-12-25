//! Thin wrapper over symphonia: open any supported file, decode packets to
//! interleaved f32, seek sample-accurately.

pub use crate::artwork::{Picture, artwork};
use crate::artwork::{self, Walk};
use std::io::Seek;
use std::path::{Path, PathBuf};
use symphonia::core::audio::Channels;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_PCM_ALAW, CODEC_ID_PCM_F32LE, CODEC_ID_PCM_F64LE, CODEC_ID_PCM_MULAW};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::common::Limit;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Duration, Time, TimeBase, Timestamp};

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub duration: Option<f64>,
    pub frames: Option<u64>,
    pub rate: u32,
    pub channels: usize,
    pub bits: Option<u32>,
    pub codec: &'static str,
    /// Which speakers the channels are for, as a WAV channel mask, if the
    /// file says and a WAV can: for region exports.
    pub speakers: Option<u32>,
}

/// Why a file didn't open.
#[derive(Debug)]
pub struct OpenError {
    pub text: String,
    /// The file couldn't be read (locked, unplugged, gone), which can pass:
    /// worth another try. Otherwise it isn't audio Totems can play.
    pub unreadable: bool,
}

impl From<String> for OpenError {
    fn from(text: String) -> Self {
        Self { text, unreadable: false }
    }
}

impl From<&str> for OpenError {
    fn from(text: &str) -> Self {
        text.to_string().into()
    }
}

impl From<std::io::Error> for OpenError {
    fn from(e: std::io::Error) -> Self {
        // Without an OS error code it's symphonia's own, for a file that
        // ends too soon.
        Self { text: e.to_string(), unreadable: e.raw_os_error().is_some() }
    }
}

impl Info {
    pub fn describe(&self) -> String {
        let mut s = String::new();
        if self.rate > 0 {
            let k = self.rate as f64 / 1000.0;
            if self.rate.is_multiple_of(1000) {
                s += &format!("{} kHz", self.rate / 1000);
            } else {
                s += &format!("{k:.1} kHz");
            }
        }
        if let Some(b) = self.bits {
            s += &format!(" · {b}-bit");
        }
        s += match self.channels {
            0 => "",
            1 => " · Mono",
            2 => " · Stereo",
            6 => " · 5.1",
            8 => " · 7.1",
            _ => "",
        };
        if self.channels > 2 && self.channels != 6 && self.channels != 8 {
            s += &format!(" · {} ch", self.channels);
        }
        if !self.codec.is_empty() {
            let c = if self.codec.starts_with("pcm") { "PCM" } else { self.codec };
            s += &format!(" · {}", c.to_uppercase());
        }
        // No rate: drop the separator the next part brought with it.
        s.strip_prefix(" · ").map(str::to_string).unwrap_or(s)
    }
}

pub struct Source {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    pub info: Info,
    /// After a seek: drop decoded audio before this time (seconds).
    skip_until: Option<f64>,
    /// How this file is sought (see `seek`).
    seeking: Seeking,
    /// Where the audio read last ended, and where the stream being read
    /// starts: a chained Ogg's next stream counts from 0 again (seconds).
    at: f64,
    link_start: f64,
}

/// What a file needs so that a seek lands where it was asked to.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Seeking {
    /// symphonia lands on or before the target, ready to decode.
    Plain,
    /// MPEG audio. `delay`: the encoder's, which the timeline starts before.
    /// `guessed`: the file has no Xing or VBRI header, so its length is
    /// symphonia's guess from the first frames' bitrate.
    Mpeg { delay: u32, guessed: bool },
    /// symphonia 0.6.1 multiplies the frame by the block's bytes and lands
    /// past the end of the file: go to the start and read up to the target.
    FromStart,
    /// Matroska / WebM: symphonia can land seconds late. Its time stamps
    /// are whole milliseconds; FLAC packets of a constant number of frames
    /// (`grid`) give the exact frame back.
    Matroska { grid: Option<u64> },
    Ogg,
}

/// `next` hands back an empty buffer after this much skipping, towards a
/// seek's target or over damaged packets (a packet passed over counts 1, one
/// decoded 8: about a millisecond), so a long way never holds up a newer
/// command.
const SKIP_SLICE: usize = 512;

/// Sample rates Totems will play: 1 kHz up to twice 768 kHz, the highest
/// real PCM rate.
const MIN_RATE: u32 = 1_000;
const MAX_RATE: u32 = 1_536_000;

/// The most channels, and frames in one packet, a header may claim. The
/// decoder makes room for a packet when it's opened: a CAF of 132 bytes could
/// ask for 137 GB, which aborts the process. Real files stay far below both
/// (PCM comes in packets of 1,152 frames, a FLAC block has 65,535 at most).
const MAX_CHANNELS: usize = 256;
const MAX_PACKET_FRAMES: u64 = 1 << 20;

fn rate_ok(rate: u32) -> bool {
    (MIN_RATE..=MAX_RATE).contains(&rate)
}

pub(crate) fn probe(src: Box<dyn MediaSource>, hint: &Hint) -> Result<Box<dyn FormatReader>, OpenError> {
    let mss = MediaSourceStream::new(src, MediaSourceStreamOptions { buffer_len: 64 * 1024 });
    // symphonia 0.6.1 doesn't look at either limit: a picture in the file is
    // read with it unless `Source::open_with` keeps it out of sight.
    let mut meta = MetadataOptions::default();
    meta.limit_tag_bytes = Limit::Maximum(256 * 1024);
    meta.limit_visual_bytes = Limit::Maximum(0);
    symphonia::default::get_probe().probe(hint, mss, FormatOptions::default(), meta).map_err(|e| match e {
        Error::Unsupported(_) => "Unsupported format".into(),
        Error::IoError(e) => e.into(),
        e => e.to_string().into(),
    })
}

/// Read `buf.len()` bytes at `at` without moving a shared file cursor.
pub(crate) fn read_at(file: &std::fs::File, buf: &mut [u8], at: u64) -> std::io::Result<usize> {
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, at);
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, at);
}

/// The data chunk of a RIFF/WAVE file holding MPEG audio (format tag 0x55
/// Layer 3, or 0x50 Layer 1/2), as (offset, length).
fn mpeg_in_wav(file: &std::fs::File) -> Option<(u64, u64)> {
    let file_len = file.metadata().ok()?.len();
    let mut head = [0u8; 12];
    read_at(file, &mut head, 0).ok().filter(|&n| n == 12)?;
    if &head[..4] != b"RIFF" || &head[8..] != b"WAVE" {
        return None;
    }
    let (mut at, mut mpeg) = (12u64, false);
    for _ in 0..64 {
        let mut ch = [0u8; 10];
        if read_at(file, &mut ch, at).ok()? < 8 {
            return None;
        }
        let size = u32::from_le_bytes(ch[4..8].try_into().ok()?) as u64;
        match &ch[..4] {
            b"fmt " => mpeg = matches!(u16::from_le_bytes([ch[8], ch[9]]), 0x55 | 0x50),
            b"data" if mpeg => {
                let start = at + 8;
                return Some((start, size.min(file_len.saturating_sub(start))));
            }
            b"data" => return None,
            _ => {}
        }
        at = at.checked_add(8 + size + (size & 1))?;
    }
    None
}

/// Byte overrides for a WAV header symphonia can't read as is (offset,
/// bytes), or None if there's nothing to fix:
/// - RF64 / BW64 (recorders switch to it past 4 GB): magic becomes RIFF and
///   the data size comes from the ds64 chunk;
/// - RIFF or data sizes left 0 or 0xFFFFFFFF by a crashed or streaming
///   recorder, or claiming more than the file holds (a placeholder, a copy
///   cut short): the data runs to the end of the file.
///
/// Sizes stay 32-bit, so past 4 GB of data only the first 4 GB plays.
fn wav_repair(file: &std::fs::File) -> Option<Vec<(u64, Vec<u8>)>> {
    let file_len = file.metadata().ok()?.len();
    let mut head = [0u8; 12];
    read_at(file, &mut head, 0).ok().filter(|&n| n == 12)?;
    let rf64 = matches!(&head[..4], b"RF64" | b"BW64");
    if !(rf64 || &head[..4] == b"RIFF") || &head[8..] != b"WAVE" {
        return None;
    }
    let mut patches = Vec::new();
    if rf64 {
        patches.push((0, b"RIFF".to_vec()));
    }
    let (mut at, mut ds64_data) = (12u64, None);
    for _ in 0..64 {
        let mut ch = [0u8; 24];
        if read_at(file, &mut ch, at).ok()? < 8 {
            return None;
        }
        let size = u32::from_le_bytes(ch[4..8].try_into().ok()?);
        match &ch[..4] {
            b"ds64" => ds64_data = Some(u64::from_le_bytes(ch[16..24].try_into().ok()?)),
            b"data" => {
                let start = at + 8;
                let avail = file_len.saturating_sub(start);
                let real = match (size, ds64_data) {
                    (u32::MAX, Some(d)) => d.min(avail),
                    (0 | u32::MAX, _) => avail,
                    (n, _) => (n as u64).min(avail),
                };
                let real = real.min(u32::MAX as u64 - 1) as u32;
                if real != size {
                    patches.push((at + 4, real.to_le_bytes().to_vec()));
                }
                let riff = u32::from_le_bytes(head[4..8].try_into().ok()?) as u64;
                let need = start + real as u64 - 8;
                if rf64 || riff < need || riff > file_len - 8 {
                    let fixed = (file_len - 8).min(u32::MAX as u64) as u32;
                    patches.push((4, fixed.to_le_bytes().to_vec()));
                }
                return (!patches.is_empty()).then_some(patches);
            }
            _ => {}
        }
        at = at.checked_add(8 + size as u64 + (size as u64 & 1)).filter(|&a| a < file_len)?;
    }
    None
}

/// A byte range of a file, optionally with some bytes replaced, as a media
/// source of its own.
struct Window {
    file: std::fs::File,
    start: u64,
    len: u64,
    pos: u64,
    /// (offset within the window, replacement bytes)
    patches: Vec<(u64, Vec<u8>)>,
    seekable: bool,
}

impl Window {
    fn new(file: std::fs::File, start: u64, len: u64, patches: Vec<(u64, Vec<u8>)>) -> Self {
        Self { file, start, len, pos: 0, patches, seekable: true }
    }
}

/// Whether symphonia only guessed the length of this MPEG audio (from
/// `start`, `len` bytes): from a source that can't seek it takes a length
/// from a Xing or VBRI header, but never guesses one.
fn length_is_guessed(file: std::fs::File, start: u64, len: u64) -> bool {
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let src = Window { seekable: false, ..Window::new(file, start, len, Vec::new()) };
    probe(Box::new(src), &hint).is_ok_and(|f| f.default_track(TrackType::Audio).is_some_and(|t| t.num_frames.is_none()))
}

impl std::io::Read for Window {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = (buf.len() as u64).min(self.len.saturating_sub(self.pos)) as usize;
        if n == 0 {
            return Ok(0);
        }
        let got = read_at(&self.file, &mut buf[..n], self.start + self.pos)?;
        let (a, b) = (self.pos, self.pos + got as u64);
        for (off, bytes) in &self.patches {
            let (pa, pb) = (*off, off + bytes.len() as u64);
            if pa < b && pb > a {
                let (from, to) = (pa.max(a), pb.min(b));
                buf[(from - a) as usize..(to - a) as usize].copy_from_slice(&bytes[(from - pa) as usize..(to - pa) as usize]);
            }
        }
        self.pos = b;
        Ok(got)
    }
}

impl std::io::Seek for Window {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let p = match to {
            std::io::SeekFrom::Start(p) => p as i128,
            std::io::SeekFrom::Current(d) => self.pos as i128 + d as i128,
            std::io::SeekFrom::End(d) => self.len as i128 + d as i128,
        };
        if p < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

impl MediaSource for Window {
    fn is_seekable(&self) -> bool {
        self.seekable
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

impl Source {
    pub fn open(path: &Path) -> Result<Source, String> {
        Self::try_open(path).map_err(|e| e.text)
    }

    /// `open`, saying whether another try could do better.
    pub fn try_open(path: &Path) -> Result<Source, OpenError> {
        Self::open_with(path, true)
    }

    /// `try_open`. `hide_pictures`: false lets symphonia read the file's
    /// pictures with it, as it does by itself: for the tests of what hiding
    /// them changes, which is nothing else.
    pub(crate) fn open_with(path: &Path, hide_pictures: bool) -> Result<Source, OpenError> {
        let mut file = std::fs::File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut hint = Hint::new();
        let ext = path.extension().and_then(|e| e.to_str());
        if let Some(ext) = ext {
            hint.with_extension(ext);
        }
        // The checks below and their readers get handles of their own: on
        // Windows a cloned handle shares one file cursor, so their reads
        // would move the first reader's position (a lengthless FLAC then
        // repeated audio, a piped Matroska decoded to silence).
        let own = || std::fs::File::open(path);
        // A cover in the file isn't read with it (`artwork.rs`): the file is
        // read from behind an ID3v2 tag that holds one, and with a FLAC's or
        // an MP4's marked as something to pass over. Should that not open,
        // the file as it is. Only where a picture can be: any other kind of
        // file is opened without a read more.
        let walked = hide_pictures && ext.is_some_and(artwork::may_hold);
        let pictures = walked.then(|| artwork::walk(&file, file_len)).filter(Walk::hides);
        let mut window = None;
        let first = match pictures {
            Some(Walk { skip, patches, .. }) => {
                let patches = patches.into_iter().map(|(at, bytes)| (at - skip, bytes)).collect();
                match probe(Box::new(Window::new(file, skip, file_len - skip, patches)), &hint) {
                    Ok(format) => {
                        window = (skip > 0).then_some((skip, file_len - skip));
                        Ok(format)
                    }
                    Err(_) => probe(Box::new(own()?), &hint),
                }
            }
            None => {
                if walked {
                    file.rewind()?; // the walk's reads move the cursor on Windows
                }
                probe(Box::new(file), &hint)
            }
        };
        // Opened, but with no length (or none) it may be a WAV with an
        // unfinished header that `wav_repair` can fix.
        let lengthless = first.as_ref().is_ok_and(|f| {
            f.default_track(TrackType::Audio).is_some_and(|t| matches!(t.num_frames, None | Some(0)))
        });
        // So may one that claims more than the file holds (at the least:
        // 24 bits may be stored in 32, ADPCM blocks have headers). The
        // shortest header is 44 bytes.
        let overlong = first.as_ref().is_ok_and(|f| {
            let track = f.default_track(TrackType::Audio);
            let claimed = track.and_then(|t| {
                let p = t.codec_params.as_ref()?.audio()?;
                let bits = match p.codec {
                    CODEC_ID_PCM_F64LE => 64,
                    CODEC_ID_PCM_F32LE => 32,
                    CODEC_ID_PCM_ALAW | CODEC_ID_PCM_MULAW => 8,
                    _ => p.bits_per_sample.unwrap_or(4), // ADPCM
                } as u128
                    * p.channels.as_ref()?.count() as u128;
                Some(t.num_frames? as u128 * bits / 8)
            });
            f.format_info().short_name == "wave" && claimed.is_some_and(|c| c + 44 > file_len as u128)
        });
        let format = match first {
            Ok(f) if !lengthless && !overlong => f,
            first => {
                let file = own()?;
                if let Some((start, len)) = mpeg_in_wav(&file) {
                    // MP3 inside a WAV (format tag 0x55: old samplers, some
                    // break packs): play the data chunk as the MP3 it is.
                    let mut hint = Hint::new();
                    hint.with_extension("mp3");
                    window = Some((start, len));
                    probe(Box::new(Window::new(file, start, len, Vec::new())), &hint)?
                } else if let Some(patches) = wav_repair(&file) {
                    // RF64/BW64, or sizes a crashed or streaming recorder
                    // left as 0 / 0xFFFFFFFF or a placeholder: read it
                    // through a fixed header.
                    probe(Box::new(Window::new(file, 0, file_len, patches)), &hint)?
                } else {
                    first?
                }
            }
        };
        let track = format.default_track(TrackType::Audio).ok_or("No audio track")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("No audio track")?
            .clone();
        if params.channels.as_ref().is_some_and(|c| c.count() > MAX_CHANNELS)
            || params.max_frames_per_packet.is_some_and(|n| n > MAX_PACKET_FRAMES)
        {
            return Err("Damaged header".into());
        }
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|_| "Unsupported codec".to_string())?;
        // The decoder's word before the container's: an MP4 has no room for a
        // rate over 65,535 Hz, and 96 kHz AAC states 48,000 there (it played
        // at half speed).
        let decoded = decoder.codec_params();
        let stated_rate = decoded.sample_rate.or(params.sample_rate);
        let rate = stated_rate.unwrap_or(0);
        // A header can claim any rate. Past these bounds the resampler's
        // table (grows with the input rate) or output (grows as the rate
        // falls) explodes. No rate at all means the first packet tells
        // (checked in `next`); a stated rate of 0 is just broken.
        if stated_rate.is_some() && !rate_ok(rate) {
            return Err(format!("Unsupported sample rate ({rate} Hz)").into());
        }
        let frames = track.num_frames;
        let duration = match (track.time_base, track.duration) {
            (Some(tb), Some(d)) => tb.calc_duration(d).map(|t| t.as_secs_f64()),
            _ => None,
        }
        .or_else(|| frames.filter(|_| rate > 0).map(|f| f as f64 / rate as f64));
        // Frames counted at a rate that isn't so.
        let frames = if stated_rate == params.sample_rate { frames } else { duration.map(|d| (d * rate as f64).round() as u64) };
        let speakers = match params.channels.as_ref().or(decoded.channels.as_ref()) {
            // symphonia's first 18 positions are the WAV mask's.
            Some(Channels::Positioned(p)) => u32::try_from(p.bits()).ok().filter(|m| *m != 0 && *m < 1 << 18),
            _ => None,
        };
        let info = Info {
            duration,
            frames,
            rate,
            channels: params.channels.as_ref().map(|c| c.count()).unwrap_or(0),
            bits: params.bits_per_sample,
            codec: decoder.codec_info().short_name,
            speakers,
        };
        let seeking = match format.format_info().short_name {
            "mp1" | "mp2" | "mp3" => {
                // Only a file with no encoder delay stated can be without a
                // header: the others needn't be asked.
                let guessed = track.delay.is_none() && frames.is_some() && {
                    let file = own()?;
                    let (start, len) = window.unwrap_or((0, file_len));
                    length_is_guessed(file, start, len)
                };
                Seeking::Mpeg { delay: track.delay.unwrap_or(0), guessed }
            }
            "matroska" => {
                // STREAMINFO starts with the smallest and largest block.
                let grid = params.extra_data.as_deref().filter(|d| info.codec == "flac" && d.len() >= 4 && d[..2] == d[2..4]);
                Seeking::Matroska { grid: grid.map(|d| u16::from_be_bytes([d[0], d[1]]) as u64).filter(|&n| n > 0) }
            }
            "ogg" => Seeking::Ogg,
            _ if matches!(info.codec, "adpcm_ima_wav" | "adpcm_ms") => Seeking::FromStart,
            _ => Seeking::Plain,
        };
        Ok(Source {
            path: path.to_path_buf(),
            track_id: track.id,
            time_base: track.time_base,
            format,
            decoder,
            info,
            skip_until: None,
            seeking,
            at: 0.0,
            link_start: 0.0,
        })
    }

    /// How many pictures symphonia read with the file and is keeping.
    #[cfg(test)]
    pub(crate) fn pictures_held(&mut self) -> usize {
        let mut meta = self.format.metadata();
        let mut held = 0;
        loop {
            held += meta.current().map_or(0, |r| r.media.visuals.len() + r.per_track.iter().map(|t| t.metadata.visuals.len()).sum::<usize>());
            if meta.pop().is_none() {
                return held;
            }
        }
    }

    /// Decode the next chunk into `out` (cleared first). Returns the channel
    /// count, or None at end of stream. `out` can come back empty while a
    /// seek is still on its way to its target, or passing over a damaged
    /// stretch (`SKIP_SLICE`): carry on.
    pub fn next(&mut self, out: &mut Vec<f32>) -> Option<usize> {
        out.clear();
        let mut errors = 0;
        let mut skipped = 0;
        loop {
            if skipped >= SKIP_SLICE {
                return Some(self.info.channels.max(1));
            }
            let mut packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return None,
                // A chained Ogg moved on to its next stream: carry on with a
                // fresh decoder if it's the same shape of audio.
                Err(Error::ResetRequired) => {
                    if self.next_link() {
                        continue;
                    }
                    return None;
                }
                Err(Error::IoError(_)) => return None,
                Err(_) => {
                    errors += 1;
                    if errors > 64 {
                        return None;
                    }
                    continue;
                }
            };
            if packet.track_id != self.track_id {
                continue;
            }
            if matches!(self.seeking, Seeking::Mpeg { guessed: true, .. }) {
                // The end it would be trimmed to is a guess, 13 s into a
                // 20 s file that starts with its busiest part.
                packet.trim_end = Duration::ZERO;
            }
            // Decoders drop `trim_start` frames (encoder delay) themselves,
            // so the decoded audio starts there.
            let start_ts = packet.pts.saturating_add(packet.trim_start);
            let start = self.time_base.and_then(|tb| tb.calc_time(start_ts)).map(|t| self.link_start + self.exact(t.as_secs_f64()));
            // Far before a seek's target: no need to decode it.
            if let (Some(t), Some(start)) = (self.skip_until, start) {
                // No packet with an unstated length is anywhere near 2 s.
                let len = self.time_base.and_then(|tb| tb.calc_duration(packet.dur)).map(|d| d.as_secs_f64()).filter(|d| *d > 0.0);
                if start + len.unwrap_or(2.0) + self.lead_in().max(MIN_LEAD_IN) <= t {
                    self.at = start + len.unwrap_or(0.0);
                    skipped += 1;
                    continue;
                }
            }
            match self.decoder.decode(&packet) {
                Ok(buf) => {
                    let ch = buf.spec().channels().count().max(1);
                    if self.info.rate == 0 {
                        self.info.rate = buf.spec().rate();
                        if !rate_ok(self.info.rate) {
                            return None;
                        }
                    }
                    if self.info.channels == 0 {
                        self.info.channels = ch;
                    }
                    buf.copy_to_vec_interleaved(out);
                    if let Some(start) = start {
                        self.at = start + (out.len() / ch) as f64 / self.info.rate as f64;
                    }
                    if let Some(t) = self.skip_until {
                        // Readers land up to a few packets early (MP3 preroll),
                        // and a packet may decode to nothing (Vorbis after a
                        // reset): drop audio until the target, however many
                        // packets that takes.
                        match start {
                            Some(start) => {
                                let skip = ((t - start) * self.info.rate as f64).round().max(0.0);
                                if skip >= (out.len() / ch) as f64 {
                                    out.clear();
                                    skipped += 8;
                                    continue;
                                }
                                self.skip_until = None;
                                out.drain(..skip as usize * ch);
                            }
                            None => self.skip_until = None,
                        }
                    }
                    if out.is_empty() {
                        continue;
                    }
                    return Some(ch);
                }
                // A damaged packet: carry on with the next, however many
                // there are (each is a packet less to go), in slices like
                // any skipping.
                Err(_) => skipped += 8,
            }
        }
    }

    /// Switch to the stream that follows (chained Ogg). False if there is
    /// none, or it has a different rate or channel count.
    fn next_link(&mut self) -> bool {
        let Some(track) = self.format.default_track(TrackType::Audio) else { return false };
        let Some(params) = track.codec_params.as_ref().and_then(|p| p.audio()).cloned() else { return false };
        let same_rate = params.sample_rate.is_none_or(|r| r == self.info.rate);
        let same_ch = params.channels.as_ref().is_none_or(|c| c.count() == self.info.channels);
        if !(same_rate && same_ch) {
            return false;
        }
        let Ok(decoder) = symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default())
        else {
            return false;
        };
        (self.track_id, self.time_base, self.decoder) = (track.id, track.time_base, decoder);
        self.link_start = self.at;
        true
    }

    /// Seconds of audio to decode before a seek's target, after a reset, for
    /// the audio at the target to come out right.
    fn lead_in(&self) -> f64 {
        let frames = match self.seeking {
            Seeking::Mpeg { .. } => MPEG_LEAD_IN,
            // The previous packet's overlap.
            _ if self.info.codec == "aac" => 2048,
            _ => return 0.0,
        };
        frames as f64 / self.info.rate.max(1) as f64
    }

    /// A packet's time stamp (seconds) without its rounding to milliseconds,
    /// where that can be told (`Seeking::Matroska`).
    fn exact(&self, t: f64) -> f64 {
        let (Seeking::Matroska { grid: Some(n) }, rate) = (self.seeking, self.info.rate as f64) else { return t };
        let on_grid = (t * rate / n as f64).round() * n as f64 / rate;
        if (on_grid - t).abs() <= 0.0011 { on_grid } else { t }
    }

    /// Seek to `secs`. Subsequent `next` output starts exactly there (in
    /// Matroska other than FLAC, within its time stamps' millisecond or two).
    pub fn seek(&mut self, secs: f64) -> Result<(), String> {
        let secs = secs.max(0.0);
        let rate = self.info.rate.max(1) as f64;
        let stated = self.info.frames.map(|f| f as f64 / rate);
        let reader_time = |t: f64| Time::try_from_secs_f64(t.max(0.0)).ok_or("bad time");
        if self.link_start > 0.0 {
            self.reopen()?; // back from a chained Ogg's later stream
        }
        match self.seeking {
            Seeking::Plain => self.reader_to(SeekTo::Time { time: reader_time(secs - self.lead_in())?, track_id: Some(self.track_id) })?,
            Seeking::Mpeg { delay, guessed } => {
                let end = stated.unwrap_or(f64::MAX);
                if secs > end && !guessed {
                    return Err("past the end".into());
                }
                // Past a guessed end the reader won't go: read on from there.
                let ts = ((secs.min(end) - self.lead_in()) * rate).round() as i64;
                let ts = Timestamp::from(ts.max(-(delay as i64)));
                self.reader_to(SeekTo::Timestamp { ts, track_id: self.track_id })?;
            }
            Seeking::FromStart => {
                if stated.is_some_and(|end| secs > end) {
                    return Err("past the end".into());
                }
                self.reader_to(SeekTo::Timestamp { ts: Timestamp::ZERO, track_id: self.track_id })?;
            }
            Seeking::Ogg => {
                // The reader refuses the very end of the first stream and
                // all past it: the next streams are found by reading on.
                let t = stated.map_or(secs, |end| secs.min(end - MIN_LEAD_IN));
                // The first packet decoded only primes the next. Near the
                // start there may be none before the target to do that (at
                // 8 kHz, 32 ms of it went missing).
                let t = if t < MIN_LEAD_IN { 0.0 } else { t };
                if self.reader_to(SeekTo::Time { time: reader_time(t)?, track_id: Some(self.track_id) }).is_err() {
                    self.reopen()?;
                }
            }
            Seeking::Matroska { .. } => {
                // Ask for ever earlier until it lands early enough, or start
                // over. A reader that has been sought keeps a packet of
                // where it was: each try gets a new one.
                self.reopen()?;
                for back in [0.0, 1.0, 6.0, 30.0] {
                    let to = secs - MIN_LEAD_IN - back;
                    if to <= 0.0 {
                        break;
                    }
                    let landed = self.format.seek(SeekMode::Accurate, SeekTo::Time { time: reader_time(to)?, track_id: Some(self.track_id) });
                    let landed = landed.ok().and_then(|l| self.time_base?.calc_time(l.actual_ts));
                    if landed.is_some_and(|l| l.as_secs_f64() <= secs - MIN_LEAD_IN / 2.0) {
                        break;
                    }
                    self.reopen()?;
                }
            }
        }
        self.decoder.reset();
        self.skip_until = Some(secs);
        Ok(())
    }

    fn reader_to(&mut self, to: SeekTo) -> Result<(), String> {
        self.format.seek(SeekMode::Accurate, to).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Start over with a new reader and decoder.
    fn reopen(&mut self) -> Result<(), String> {
        let again = Source::open(&self.path)?;
        *self = Source { info: self.info.clone(), ..again };
        Ok(())
    }
}

/// The least audio decoded before a seek's target by formats that say no
/// more (`Source::lead_in`), in seconds: more than any packet's overlap.
const MIN_LEAD_IN: f64 = 0.2;

/// What an MPEG decoder needs before a seek's target, in frames of audio. A
/// Layer 3 packet may use up to 511 bytes of the packets before it (255 in
/// MPEG-2), which at 32 kbit/s, where a variable bitrate goes for a quiet
/// moment, is nine of them, and overlaps with one more; symphonia backs up
/// by at most three.
const MPEG_LEAD_IN: usize = 14 * 1152;

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal 16-bit mono PCM WAV whose header claims `rate`.
    fn wav_with_rate(rate: u32) -> Vec<u8> {
        let data = [0u8; 4000];
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&1u16.to_le_bytes()); // mono
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&rate.wrapping_mul(2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(&data);
        v
    }

    /// B6: with no sample rate the readout started with a stray separator
    /// ("· 16-bit · Mono · PCM").
    #[test]
    fn describe_has_no_leading_separator() {
        let i = Info { rate: 0, bits: Some(16), channels: 1, codec: "pcm_s16le", ..Default::default() };
        assert_eq!(i.describe(), "16-bit · Mono · PCM");
        let i = Info { rate: 44_100, bits: Some(24), channels: 2, codec: "pcm_s24le", ..Default::default() };
        assert_eq!(i.describe(), "44.1 kHz · 24-bit · Stereo · PCM");
        let i = Info { rate: 0, bits: None, channels: 0, codec: "mp3", ..Default::default() };
        assert_eq!(i.describe(), "MP3");
        assert_eq!(Info::default().describe(), "");
    }

    /// B1: a 44-byte header claiming 4.29 GHz made the player build a ~9 GB
    /// resampler table (out-of-memory abort); 10 Hz turned one packet into
    /// 156 MB and stalled the decoder for 3 s. Absurd rates are rejected.
    #[test]
    fn absurd_sample_rates_are_rejected() {
        let dir = std::env::temp_dir().join(format!("totems-rates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // B7: rate 0 played one sample at the device rate and flashed ▶.
        for (rate, ok) in [(u32::MAX, false), (20_000_000, false), (10, false), (0, false), (8_000, true), (768_000, true)] {
            let p = dir.join(format!("r{rate}.wav"));
            std::fs::write(&p, wav_with_rate(rate)).unwrap();
            let r = Source::open(&p);
            assert_eq!(r.is_ok(), ok, "{rate} Hz: {:?}", r.as_ref().err());
            if !ok {
                assert!(r.err().unwrap().contains("sample rate"));
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}


#[cfg(test)]
mod header_tests {
    use super::*;

    /// 16-bit stereo PCM: (plain WAV bytes, the samples).
    fn plain() -> (Vec<u8>, Vec<i16>) {
        let samples: Vec<i16> = (0..48000 * 2).map(|i| ((i * 37) % 20000) as i16 - 10000).collect();
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&48000u32.to_le_bytes());
        v.extend_from_slice(&(48000u32 * 4).to_le_bytes());
        v.extend_from_slice(&4u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(&data);
        (v, samples)
    }

    /// The same audio as RF64 (or BW64): sizes 0xFFFFFFFF, real ones in ds64.
    fn rf64(magic: &[u8; 4]) -> Vec<u8> {
        let (p, _) = plain();
        let data_len = (p.len() - 44) as u64;
        let mut v = Vec::new();
        v.extend_from_slice(magic);
        v.extend_from_slice(&u32::MAX.to_le_bytes());
        v.extend_from_slice(b"WAVEds64");
        v.extend_from_slice(&28u32.to_le_bytes());
        v.extend_from_slice(&((p.len() + 36 - 8) as u64).to_le_bytes()); // riff size
        v.extend_from_slice(&data_len.to_le_bytes()); // data size
        v.extend_from_slice(&(data_len / 4).to_le_bytes()); // sample count
        v.extend_from_slice(&0u32.to_le_bytes()); // table length
        v.extend_from_slice(&p[12..36]); // fmt chunk
        v.extend_from_slice(b"data");
        v.extend_from_slice(&u32::MAX.to_le_bytes());
        v.extend_from_slice(&p[44..]);
        v
    }

    fn decode_bytes(name: &str, bytes: &[u8]) -> Result<(Info, Vec<f32>), String> {
        let p = std::env::temp_dir().join(format!("totems-hdr-{}-{name}.wav", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        let r = Source::open(&p).map(|mut s| {
            let (mut all, mut buf) = (Vec::new(), Vec::new());
            while s.next(&mut buf).is_some() {
                all.extend_from_slice(&buf);
            }
            (s.info.clone(), all)
        });
        let _ = std::fs::remove_file(&p);
        r
    }

    /// The decoder makes room for a packet when it's opened, so a CAF of 132
    /// bytes could ask for 137 GB (a failed allocation aborts the process),
    /// and 65,535 channels made every packet 290 MB. Refused before there is
    /// a decoder.
    #[test]
    fn headers_that_ask_for_the_earth_are_refused() {
        let caf = |per_packet: u32| {
            let mut v = b"caff\0\x01\0\0desc".to_vec();
            v.extend(32i64.to_be_bytes());
            v.extend(48000f64.to_be_bytes());
            v.extend(b"lpcm");
            for x in [0u32, 4, per_packet, 2, 16] {
                v.extend(x.to_be_bytes());
            }
            v.extend(b"data");
            v.extend(68i64.to_be_bytes());
            v.extend([0u8; 68]);
            v
        };
        let aiff = |ch: u16| {
            let data = vec![0u8; ch as usize * 2 * 4];
            let mut v = b"FORM".to_vec();
            v.extend((4 + 26 + 16 + data.len() as u32).to_be_bytes());
            v.extend(b"AIFFCOMM\0\0\0\x12");
            v.extend(ch.to_be_bytes());
            v.extend(4u32.to_be_bytes());
            v.extend(16u16.to_be_bytes());
            v.extend([0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]); // 48,000 as an 80-bit float
            v.extend(b"SSND");
            v.extend((8 + data.len() as u32).to_be_bytes());
            v.extend([0u8; 8]);
            v.extend(data);
            v
        };
        for (name, bytes, ok) in [
            ("caf", caf(1), true),
            ("caf-packets", caf(0x1000_0000), false),
            ("caf-packets-most", caf(u32::MAX), false),
            ("aiff", aiff(2), true),
            ("aiff-many", aiff(64), true),
            ("aiff-channels", aiff(u16::MAX), false),
        ] {
            let r = decode_bytes(name, &bytes).map(|(i, _)| i.channels);
            assert_eq!(r.is_ok(), ok, "{name}: {r:?}");
            assert!(ok || r == Err("Damaged header".into()), "{name}: {r:?}");
        }
    }

    /// A header claiming far more than the file holds (a recorder's
    /// placeholder, a copy cut short) went by the claim: 6 hours in the
    /// Length column for 5 s, and a waveform of one flat block.
    #[test]
    fn a_wav_claiming_more_than_it_holds_has_its_real_length() {
        let (p, samples) = plain();
        let want: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let claim = |b: &[u8], data: u32| {
            let mut b = b.to_vec();
            b[4..8].copy_from_slice(&(data + 36).to_le_bytes());
            b[40..44].copy_from_slice(&data.to_le_bytes());
            b
        };
        // The same audio as 32-bit float: that format doesn't state its bits.
        let mut float = p[..44].to_vec();
        float[20] = 3;
        float[28..32].copy_from_slice(&(48000u32 * 8).to_le_bytes());
        (float[32], float[34]) = (8, 32);
        float.extend(want.iter().flat_map(|s| s.to_le_bytes()));
        for (name, bytes, frames) in [
            ("a little", claim(&p, 192_004), 48000),
            ("placeholder", claim(&p, 0x7FFF_FF00), 48000),
            ("float", claim(&float, 768_000), 48000),
            ("cut short", p[..44 + 100_000].to_vec(), 25_000),
            ("cut inside a frame", p[..44 + 100_003].to_vec(), 25_000),
        ] {
            let (info, got) = decode_bytes(name, &bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(info.frames, Some(frames as u64), "{name}");
            assert!(info.duration.is_some_and(|d| (d - frames as f64 / 48000.0).abs() < 1e-6), "{name}: {:?}", info.duration);
            assert!(got == want[..frames * 2], "{name}: {} samples", got.len());
        }
    }

    /// B30: RF64/BW64 (field recorders past 4 GB), and WAVs whose sizes a
    /// crashed or streaming recorder left as 0 or 0xFFFFFFFF, didn't open.
    #[test]
    fn rf64_and_unfinished_headers_play() {
        let (p, samples) = plain();
        let want: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let mut crashed = p.clone();
        crashed[4..8].copy_from_slice(&0u32.to_le_bytes());
        crashed[40..44].copy_from_slice(&0u32.to_le_bytes());
        let mut data_zero = p.clone();
        data_zero[40..44].copy_from_slice(&0u32.to_le_bytes());
        let mut streaming = p.clone();
        streaming[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        streaming[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut too_long = p.clone();
        too_long[40..44].copy_from_slice(&(p.len() as u32 * 3).to_le_bytes());
        for (name, bytes) in [
            ("plain", p.clone()),
            ("rf64", rf64(b"RF64")),
            ("bw64", rf64(b"BW64")),
            ("crashed", crashed),
            ("data-zero", data_zero),
            ("streaming", streaming),
            ("too-long", too_long),
        ] {
            let (info, got) = decode_bytes(name, &bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!((info.rate, info.channels), (48000, 2), "{name}");
            assert_eq!(got.len(), want.len(), "{name}: sample count");
            assert!(got == want, "{name}: samples differ");
            assert!(info.duration.is_some_and(|d| (d - 1.0).abs() < 1e-6), "{name}: duration {:?}", info.duration);
        }
    }
}

#[cfg(test)]
mod lengthless_tests {
    use super::*;

    fn piped(args: &[&str], out: &Path) -> bool {
        std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=2", "-ac", "1"])
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success() && !o.stdout.is_empty())
            .is_some_and(|o| std::fs::write(out, o.stdout).is_ok())
    }

    fn all(p: &Path) -> Vec<f32> {
        let mut s = Source::open(p).unwrap();
        let (mut v, mut buf) = (Vec::new(), Vec::new());
        while s.next(&mut buf).is_some() {
            v.extend_from_slice(&buf);
        }
        v
    }

    /// Files with no length in their header (FLAC or Matroska written to a
    /// pipe) went through the header-repair checks, whose reads moved the
    /// file cursor the first reader shares on Windows: the FLAC repeated
    /// audio, the Matroska decoded to silence. Needs ffmpeg.
    #[test]
    fn lengthless_files_decode_whole() {
        let d = std::env::temp_dir().join(format!("totems-lengthless-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (wav, flac, mka) = (d.join("ref.wav"), d.join("streamed.flac"), d.join("piped.mka"));
        if !piped(&["-f", "wav", "pipe:1"], &wav)
            || !piped(&["-f", "flac", "pipe:1"], &flac)
            || !piped(&["-c:a", "flac", "-f", "matroska", "pipe:1"], &mka)
        {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let want = all(&wav);
        assert_eq!(want.len(), 96000, "reference");
        for f in [&flac, &mka] {
            let got = all(f);
            assert!(got == want, "{}: {} samples, first difference at {:?}", f.display(), got.len(), got.iter().zip(&want).position(|(a, b)| a != b));
        }
        let _ = std::fs::remove_dir_all(d);
    }
}

#[cfg(test)]
mod seek_tests {
    /// B17: WAVs holding MP3 (format tag 0x55; 152 of 982 files in one
    /// break pack on Liam's drive) were "Unsupported format". They play as
    /// the MP3 stream they contain. Needs ffmpeg.
    #[test]
    fn mp3_inside_wav_plays() {
        let dir = std::env::temp_dir();
        let wav = dir.join(format!("totems-mp3in-{}.wav", std::process::id()));
        let mp3 = dir.join(format!("totems-mp3in-{}.mp3", std::process::id()));
        let mk = |out: &Path, fmt: &str| {
            std::process::Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=f=440:r=44100:d=2", "-ac", "2", "-c:a", "libmp3lame", "-f", fmt])
                .arg(out)
                .status()
                .is_ok_and(|s| s.success())
        };
        if !mk(&wav, "wav") || !mk(&mp3, "mp3") {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        assert_eq!(&std::fs::read(&wav).unwrap()[20..22], &[0x55, 0], "ffmpeg wrote an MPEG WAV");
        let s = Source::open(&wav).unwrap();
        assert_eq!((s.info.rate, s.info.channels, s.info.codec), (44100, 2, "mp3"));
        let (a, b) = (decode(&wav, None), decode(&mp3, None));
        assert!(a.len() > 44100 * 2 * 19 / 10, "{} samples", a.len());
        // Same stream as the plain MP3 (allowing for the wrapper's lack of
        // a gapless header), and seeks work inside the wrapper.
        let off = b.windows(64).position(|w| w == &a[20000..20064]).expect("same audio as the .mp3");
        assert_eq!(off % 2, 0);
        let got = decode(&wav, Some(1.0));
        assert!((got.len() as i64 - (a.len() as i64 - 88200)).abs() <= 2 * 1152 * 2, "seek length");
        for p in [wav, mp3] {
            let _ = std::fs::remove_file(p);
        }
    }

    use super::*;
    use std::path::PathBuf;

    fn encode(ext: &str, codec: &str) -> Option<PathBuf> {
        let p = std::env::temp_dir().join(format!("totems-seek-{}.{ext}", std::process::id()));
        // AAC codes noise as noise (PNS: the decoder makes up its own), so
        // it gets tones instead.
        let src = if codec == "aac" {
            "aevalsrc=0.3*sin(2*PI*440*t)+0.2*sin(2*PI*3001*t)|0.3*sin(2*PI*660*t):s=44100:d=4"
        } else {
            "anoisesrc=color=pink:sample_rate=44100:duration=4:seed=7"
        };
        std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg(src)
            .args(["-ac", "2", "-c:a", codec])
            .arg(&p)
            .status()
            .ok()
            .filter(|s| s.success())
            .map(|_| p)
    }

    fn decode(p: &Path, seek: Option<f64>) -> Vec<f32> {
        let mut s = Source::open(p).unwrap();
        if let Some(t) = seek {
            s.seek(t).unwrap();
        }
        let (mut all, mut buf) = (Vec::new(), Vec::new());
        while s.next(&mut buf).is_some() {
            all.extend_from_slice(&buf);
        }
        all
    }

    /// B22: a chained Ogg (streams back to back) stopped after the first.
    #[test]
    fn chained_ogg_plays_every_link() {
        let Some(p) = encode("ogg", "libvorbis") else { return };
        let one = decode(&p, None).len();
        let bytes = std::fs::read(&p).unwrap();
        let chained = p.with_file_name(format!("totems-chained-{}.ogg", std::process::id()));
        std::fs::write(&chained, [bytes.as_slice(), bytes.as_slice()].concat()).unwrap();
        let both = decode(&chained, None);
        let _ = std::fs::remove_file(p);
        let _ = std::fs::remove_file(&chained);
        assert_eq!(both.len(), 2 * one, "second link dropped");
        assert!(both[..one] == both[one..], "links decode the same");
    }

    /// B18: MP3 and Ogg seeks started up to 47 ms early (the skip was
    /// applied to the first packet only, and ignored the encoder-delay
    /// trim), which shifted waveform clicks, range audition and region
    /// export. Needs ffmpeg; skipped without it.
    #[test]
    fn seek_is_sample_accurate_in_every_format() {
        // (steady-state tolerance, tolerance for the first 2048 frames: MP3
        // decoders need a few frames to settle after a seek, about -46 dB)
        for (ext, codec, tol, head_tol) in [
            ("wav", "pcm_s16le", 0.0, 0.0),
            ("flac", "flac", 0.0, 0.0),
            ("mp3", "libmp3lame", 1e-4, 5e-3),
            ("ogg", "libvorbis", 1e-4, 1e-4),
            ("m4a", "aac", 1e-3, 1e-4),
        ] {
            let Some(p) = encode(ext, codec) else {
                eprintln!("ffmpeg not found; skipping");
                return;
            };
            let full = decode(&p, None);
            for t in [0.0, 0.01, 1.0, 2.5] {
                let got = decode(&p, Some(t));
                let s = (t * 44100.0).round() as usize * 2;
                assert_eq!(got.len(), full.len() - s, "{ext} seek {t}: length");
                let (a, b) = (&got[8192..16384], &full[s + 8192..s + 16384]);
                let err = a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max);
                assert!(err <= tol, "{ext} seek {t}: max diff {err}");
                // Right after the seek too (no decoder warm-up glitch).
                let head = got[..4096].iter().zip(&full[s..s + 4096]).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max);
                assert!(head <= head_tol, "{ext} seek {t}: first 2048 frames differ by {head}");
            }
            let _ = std::fs::remove_file(p);
        }
    }

    /// ffmpeg's `src` (lavfi), encoded with `args`, in a file of its own.
    fn make(name: &str, src: &str, args: &[&str]) -> Option<PathBuf> {
        let p = std::env::temp_dir().join(format!("totems-seek-{}-{name}", std::process::id()));
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", src])
            .args(args)
            .arg(&p)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("ffmpeg not found; skipping");
        }
        ok.then_some(p)
    }

    /// The most two decodes differ over the first `n` samples.
    fn differ(a: &[f32], b: &[f32], n: usize) -> f32 {
        a.iter().zip(b).take(n).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max)
    }

    /// Seeks in an IMA or Microsoft ADPCM WAV said they worked and then
    /// decoded nothing: clicks ended playback and selections were silent.
    #[test]
    fn adpcm_seeks_land_on_the_frame() {
        for codec in ["adpcm_ima_wav", "adpcm_ms"] {
            let Some(p) = make(&format!("{codec}.wav"), "anoisesrc=color=pink:sample_rate=48000:duration=20:seed=7", &["-ac", "2", "-c:a", codec])
            else {
                return;
            };
            let full = decode(&p, None);
            for t in [0.0, 0.01, 1.0, 13.7, 19.9] {
                let s = (t * 48000.0f64).round() as usize * 2;
                assert!(decode(&p, Some(t)) == full[s..], "{codec} seek {t}");
            }
            assert!(Source::open(&p).unwrap().seek(30.0).is_err(), "past the end");
            let _ = std::fs::remove_file(p);
        }
    }

    /// A VBR MP3's quiet frames are so small that a loud one may draw on
    /// nine packets before it; with three, up to 270 ms after a seek were
    /// silent or wrong.
    #[test]
    fn vbr_mp3_is_right_from_a_seek_on() {
        let Some(p) = make("sweep.mp3", "aevalsrc='0.4*sin(2*PI*(200*t+30*t*t))':d=20:s=48000", &["-q:a", "2"]) else { return };
        let full = decode(&p, None);
        for t in [0.0, 0.05, 0.2, 1.0, 4.6, 10.2, 19.4] {
            let got = decode(&p, Some(t));
            let s = (t * 48000.0f64).round() as usize;
            assert_eq!(got.len(), full.len() - s, "seek {t}: length");
            let err = differ(&got, &full[s..], got.len());
            assert!(err <= 1e-6, "seek {t}: off by {err}");
        }
        let _ = std::fs::remove_file(p);
    }

    /// Matroska and WebM seeks landed up to 5 s late in ffmpeg's files.
    #[test]
    fn matroska_seeks_land_on_target() {
        let src = "aevalsrc='0.4*sin(2*PI*(200*t+30*t*t))':d=20:s=44100";
        let Some(flac) = make("a.mka", src, &["-c:a", "flac"]) else { return };
        let full = decode(&flac, None);
        for t in [0.0, 0.1, 1.0, 4.6, 10.2, 19.4] {
            let s = (t * 44100.0f64).round() as usize;
            assert!(decode(&flac, Some(t)) == full[s..], "FLAC seek {t}");
        }
        // Back again on the same reader (a loop's next pass, a click).
        let mut s = Source::open(&flac).unwrap();
        let mut buf = Vec::new();
        for t in [15.0, 2.0, 2.0, 18.0] {
            s.seek(t).unwrap();
            let mut got = Vec::new();
            while got.len() < 20_000 && s.next(&mut buf).is_some() {
                got.extend_from_slice(&buf);
            }
            let at = (t * 44100.0f64) as usize;
            assert!(got[..] == full[at..at + got.len()], "second seek, to {t}");
        }
        drop(s);
        // Vorbis time stamps are whole milliseconds, so to 2 ms.
        let Some(webm) = make("a.webm", src, &["-c:a", "libvorbis"]) else { return };
        let full = decode(&webm, None).len() as i64;
        for t in [0.0, 0.1, 1.0, 4.6, 10.2, 19.4] {
            let off = decode(&webm, Some(t)).len() as i64 - (full - (t * 44100.0f64).round() as i64);
            assert!(off.abs() <= 88, "Vorbis seek {t}: {off} frames out");
        }
        for p in [flac, webm] {
            let _ = std::fs::remove_file(p);
        }
    }

    /// An MP3 with no Xing or VBRI header has its length guessed from its
    /// first frames' bitrate, and stopped there: a 20 s file at 13.5 s.
    #[test]
    fn mp3_without_a_length_header_plays_whole() {
        // Busy, then quiet: the guess comes out far too short.
        let src = "anoisesrc=color=pink:sample_rate=48000:duration=20:seed=7,volume='if(lt(t,2),1,0.001)':eval=frame";
        let Some(with) = make("xing.mp3", src, &["-q:a", "4"]) else { return };
        let Some(without) = make("noxing.mp3", src, &["-q:a", "4", "-write_xing", "0", "-id3v2_version", "0"]) else { return };
        let (a, b) = (decode(&with, None), decode(&without, None));
        let s = Source::open(&without).unwrap();
        assert!(s.info.frames.unwrap() < 17 * 48000, "the guess is short: {:?}", s.info.frames);
        assert_eq!(s.seeking, Seeking::Mpeg { delay: 0, guessed: true });
        assert_eq!(a.len(), 20 * 48000, "with a header it ends where the header says");
        assert!(b.len() >= 20 * 48000, "only {} frames of 20 s", b.len());
        // Seeks reach past the guess.
        for t in [1.0, 17.0, 19.0] {
            let got = decode(&without, Some(t));
            let s = (t * 48000.0f64) as usize;
            assert_eq!(got.len(), b.len() - s, "seek {t}");
            assert!(differ(&got, &b[s..], got.len()) <= 1e-6, "seek {t}");
        }
        for p in [with, without] {
            let _ = std::fs::remove_file(p);
        }
    }

    /// The streams after a chained Ogg's first play, but couldn't be sought
    /// to; and once playing one, the first couldn't be gone back to.
    #[test]
    fn chained_ogg_seeks_into_every_link() {
        let Some(one) = make("one.ogg", "aevalsrc='0.4*sin(2*PI*(200*t+90*t*t))':d=4:s=48000", &["-c:a", "libvorbis"]) else { return };
        let bytes = std::fs::read(&one).unwrap();
        let p = one.with_extension("chain.ogg");
        std::fs::write(&p, [&bytes[..], &bytes[..], &bytes[..]].concat()).unwrap();
        let full = decode(&p, None);
        assert_eq!(full.len(), 3 * 4 * 48000);
        for t in [1.0, 3.9, 4.0, 4.1, 7.0, 11.5] {
            let got = decode(&p, Some(t));
            let s = (t * 48000.0f64).round() as usize;
            assert_eq!(got.len(), full.len() - s, "seek {t}");
            assert!(differ(&got, &full[s..], got.len()) <= 1e-4, "seek {t}");
        }
        let mut s = Source::open(&p).unwrap();
        let mut buf = Vec::new();
        while s.next(&mut buf).is_some() {}
        s.seek(1.0).unwrap();
        s.next(&mut buf).unwrap();
        assert!(differ(&buf, &full[48000..], buf.len()) <= 1e-4, "back from the last link");
        drop(s);
        for p in [one, p] {
            let _ = std::fs::remove_file(p);
        }
    }

    /// Skipping a long way hands back empty buffers on the way, so whoever
    /// is waiting can turn to something newer.
    #[test]
    fn a_long_skip_comes_in_slices() {
        let Some(p) = make("long.wav", "sine=f=440:r=48000:d=600", &["-c:a", "adpcm_ima_wav"]) else { return };
        let mut s = Source::open(&p).unwrap();
        s.seek(590.0).unwrap();
        let (mut buf, mut empty) = (Vec::new(), 0);
        while s.next(&mut buf) == Some(1) && buf.is_empty() {
            empty += 1;
        }
        assert!(empty > 10 && !buf.is_empty(), "{empty} slices, then {} samples", buf.len());
        drop(s);
        let _ = std::fs::remove_file(p);
    }

    /// 88.2 and 96 kHz AAC in an MP4 played at half speed: the container has
    /// no room for the rate and states half of it.
    #[test]
    fn high_rate_aac_in_m4a_has_its_real_rate() {
        for rate in [44_100u32, 88_200, 96_000] {
            let Some(p) = make(&format!("aac{rate}.m4a"), &format!("sine=f=1000:r={rate}:d=2"), &["-c:a", "aac"]) else { return };
            let info = Source::open(&p).unwrap().info;
            let full = decode(&p, None);
            assert_eq!(info.rate, rate);
            // The header leaves out up to a packet of padding.
            let (d, f) = (info.duration.unwrap(), info.frames.unwrap());
            assert!((d - 2.0).abs() < 0.05, "{rate} Hz: {d} s");
            assert_eq!(f, (d * rate as f64).round() as u64, "{rate} Hz");
            assert!((f..=f + 2048).contains(&(full.len() as u64)), "{rate} Hz: {} decoded, {f} stated", full.len());
            for t in [0.0, 0.5, 1.9] {
                let s = (t * rate as f64).round() as usize;
                let got = decode(&p, Some(t));
                assert_eq!(got.len(), full.len() - s, "{rate} Hz, seek {t}");
                let err = differ(&got, &full[s..], got.len()); // its noise is random
                assert!(err <= 2e-2, "{rate} Hz, seek {t}: off by {err}");
            }
            let _ = std::fs::remove_file(p);
        }
    }

    /// The first packet decoded after a seek only primes the next: with none
    /// before the target, up to 32 ms of a low-rate Vorbis file went missing.
    #[test]
    fn low_rate_ogg_seeks_near_the_start() {
        for rate in [8_000u32, 11_025, 16_000, 22_050, 44_100, 48_000, 96_000] {
            let Some(p) = make(&format!("near{rate}.ogg"), &format!("anoisesrc=r={rate}:d=2:a=0.3:s=7"), &["-c:a", "libvorbis"]) else { return };
            let full = decode(&p, None);
            for s in [1usize, 5, 100, 200, 300, 577, 1500, 2100, 3000, 9000] {
                let got = decode(&p, Some(s as f64 / rate as f64));
                assert_eq!(got.len(), full.len() - s, "{rate} Hz, seek to frame {s}");
                assert!(differ(&got, &full[s..], got.len()) <= 1e-4, "{rate} Hz, seek to frame {s}");
            }
            let _ = std::fs::remove_file(p);
        }
    }

    /// 64 bad packets in a row (1.5 s of AAC) ended a file for good. It goes
    /// on after them, in slices, and damage to the very end still ends.
    #[test]
    fn a_damaged_stretch_is_passed_over() {
        let Some(p) = make("damaged.m4a", "anoisesrc=r=44100:d=60:a=0.3:s=7", &["-c:a", "aac"]) else { return };
        let whole = std::fs::read(&p).unwrap();
        let audio = whole.windows(4).position(|w| w == b"moov").unwrap() - 4; // the index comes after it
        let damage = |from: usize, to: usize| {
            let mut b = whole.clone();
            b[from..to].fill(0);
            std::fs::write(&p, b).unwrap();
            let mut s = Source::open(&p).unwrap();
            let (mut n, mut empty, mut buf) = (0, 0, Vec::new());
            while let Some(ch) = s.next(&mut buf) {
                n += buf.len() / ch;
                empty += buf.is_empty() as usize;
            }
            (n as f64 / 44100.0, empty)
        };
        let (secs, empty) = damage(audio / 5, audio * 3 / 5);
        assert!((secs - 36.0).abs() < 1.0, "60 s with 12-36 s damaged: {secs:.1} s");
        assert!(empty > 5, "{empty} slices: a newer command had to wait");
        let (secs, _) = damage(audio / 5, audio);
        assert!((secs - 12.0).abs() < 1.0, "damaged from 12 s to the end: {secs:.1} s");
        let _ = std::fs::remove_file(p);
    }

    /// Seeks against a plain decode of the same file, and what they cost:
    /// `TOTEMS_AUDIO_LIST=files.txt cargo test --release bench_seek --
    /// --ignored --nocapture` (one path per line). For each of four targets:
    /// how much of the start is wrong (off by over 0.02), the frames missing
    /// (or extra) at the end, and seek + first audio, median of 5.
    #[test]
    #[ignore]
    fn bench_seek() {
        let list = std::fs::read_to_string(std::env::var("TOTEMS_AUDIO_LIST").expect("set TOTEMS_AUDIO_LIST")).unwrap();
        let (mut files, mut wrong) = (0, Vec::new());
        for p in list.lines().map(PathBuf::from) {
            let Ok(mut s) = Source::open(&p) else { continue };
            let (mut buf, mut full, mut ch) = (Vec::new(), Vec::<f32>::new(), 1);
            while let Some(c) = s.next(&mut buf) {
                ch = c;
                full.extend(buf.iter().step_by(c));
            }
            let rate = s.info.rate as f64;
            let mut line = format!("{} {} ch{ch}, header {:?}, {} decoded:", p.file_name().unwrap().to_string_lossy(), s.info.codec, s.info.frames, full.len());
            let mut worst = 0usize;
            for frac in [0.05, 0.23, 0.51, 0.97] {
                let at = (full.len() as f64 * frac) as usize;
                let mut ms = Vec::new();
                for _ in 0..5 {
                    let mut s = Source::open(&p).unwrap();
                    let t = std::time::Instant::now();
                    if s.seek(at as f64 / rate).is_ok() {
                        while s.next(&mut buf).is_some() && buf.is_empty() {}
                    }
                    ms.push(t.elapsed().as_secs_f64() * 1e3);
                }
                ms.sort_by(f64::total_cmp);
                let mut s = Source::open(&p).unwrap();
                if let Err(e) = s.seek(at as f64 / rate) {
                    line += &format!(" | {frac}: failed ({e})");
                    worst = usize::MAX;
                    continue;
                }
                let mut got: Vec<f32> = Vec::new();
                while let Some(c) = s.next(&mut buf) {
                    got.extend(buf.iter().step_by(c));
                }
                let want = &full[at..];
                let n = got.len().min(want.len()).min(12_000);
                let bad = (0..n).rev().find(|&i| (got[i] - want[i]).abs() > 0.02).map_or(0, |i| i + 1);
                worst = worst.max(if got.is_empty() { usize::MAX } else { bad });
                line += &format!(" | {frac}: {:.1} ms wrong, {:+} frames, {:.2} ms", bad as f64 / rate * 1e3, got.len() as i64 - want.len() as i64, ms[2]);
            }
            files += 1;
            if worst > 0 {
                wrong.push(worst as f64 / rate * 1e3);
            }
            println!("{line}");
        }
        wrong.sort_by(f64::total_cmp);
        println!("{files} files, {} with a wrong start; ms wrong: median {:?}, most {:?}", wrong.len(), wrong.get(wrong.len() / 2), wrong.last());
    }
}

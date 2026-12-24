//! The patched Vorbis decoder (see README.md) against ffmpeg's: every channel
//! count, a tone of its own in each channel. Needs ffmpeg; skipped without it.

use std::path::Path;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::{FormatOptions, TrackType, probe::Hint};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

fn ffmpeg(args: &[&str], out: &Path) -> bool {
    std::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error"])
        .args(args)
        .arg(out)
        .status()
        .is_ok_and(|s| s.success())
}

fn decode(p: &Path) -> Vec<f32> {
    let mss = MediaSourceStream::new(Box::new(std::fs::File::open(p).unwrap()), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&Hint::new(), mss, FormatOptions::default(), MetadataOptions::default())
        .unwrap();
    let track = format.default_track(TrackType::Audio).unwrap();
    let params = track.codec_params.as_ref().unwrap().audio().unwrap().clone();
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).unwrap();
    let (mut all, mut buf) = (Vec::new(), Vec::new());
    while let Ok(Some(packet)) = format.next_packet() {
        decoder.decode(&packet).unwrap().copy_to_vec_interleaved(&mut buf);
        all.extend_from_slice(&buf);
    }
    all
}

#[test]
fn vorbis_matches_ffmpeg_at_every_channel_count() {
    let mut bad = Vec::new();
    for (layout, ch) in [("mono", 1usize), ("stereo", 2), ("3.0", 3), ("quad", 4), ("5.0", 5), ("5.1", 6), ("7.1", 8)] {
        let p = std::env::temp_dir().join(format!("totems-vorbis-{}-{ch}.ogg", std::process::id()));
        let raw = p.with_extension("f32");
        let tones: Vec<String> = (0..ch).map(|c| format!("0.4*sin(2*PI*{}*t)", 200 + 130 * c)).collect();
        let src = format!("aevalsrc='{}':c={layout}:s=48000:d=1", tones.join("|"));
        if !ffmpeg(&["-f", "lavfi", "-i", &src, "-c:a", "libvorbis"], &p)
            || !ffmpeg(&["-i", p.to_str().unwrap(), "-f", "f32le"], &raw)
        {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let want: Vec<f32> =
            std::fs::read(&raw).unwrap().chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        let got = decode(&p);
        for f in [&p, &raw] {
            let _ = std::fs::remove_file(f);
        }
        assert!(got.len().min(want.len()) > 40_000 * ch, "{layout}: {} samples, ffmpeg {}", got.len(), want.len());
        let mut worst = vec![0f32; ch];
        for (g, w) in got.chunks(ch).zip(want.chunks(ch)) {
            for c in 0..ch {
                worst[c] = worst[c].max((g[c] - w[c]).abs());
            }
        }
        if worst.iter().any(|w| *w > 1e-3) {
            bad.push(format!("{layout}: off by up to {worst:.2?} (tones of 0.4)"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

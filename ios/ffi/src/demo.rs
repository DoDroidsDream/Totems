//! Sounds to find on a phone that has no files yet.

use std::path::Path;

/// Four short sounds, so there is something to find on a phone with no
/// files yet. 44.1 kHz on purpose: a phone plays at 48 kHz, so they go
/// through the resampler.
pub fn seed_demo(dir: &Path) -> usize {
    const RATE: f64 = 44100.0;
    let tau = std::f64::consts::TAU;
    /// Seconds in and white noise to a sample.
    type Wave<'a> = &'a dyn Fn(f64, f64) -> f64;
    let sounds: [(&str, f64, Wave); 4] = [
        ("Kick 808.wav", 0.6, &|t, _| (tau * (45.0 * t + 12.0 * (1.0 - (-t * 30.0).exp()))).sin() * (-t * 6.0).exp()),
        ("Tone 440.wav", 1.5, &|t, _| (tau * 440.0 * t).sin() * 0.5),
        ("Sweep Up.wav", 2.0, &|t, _| (tau * (200.0 * t + 400.0 * t * t)).sin() * 0.5),
        ("Snare Noise.wav", 0.4, &|t, n| (n * 0.7 + (tau * 190.0 * t).sin() * 0.3) * (-t * 14.0).exp()),
    ];
    let mut written = 0;
    for (name, secs, f) in sounds {
        let frames = (secs * RATE) as u32;
        let mut seed = 0x2545_F491u32;
        let mut wav = Vec::with_capacity(44 + frames as usize * 2);
        wav.extend(b"RIFF");
        wav.extend((36 + frames * 2).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend((RATE as u32).to_le_bytes());
        wav.extend((RATE as u32 * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((frames * 2).to_le_bytes());
        for i in 0..frames {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = seed as f64 / u32::MAX as f64 * 2.0 - 1.0;
            let t = i as f64 / RATE;
            // 5 ms off the end, so no sound stops on a step.
            let tail = ((secs - t) / 0.005).min(1.0);
            wav.extend((((f(t, noise) * tail).clamp(-1.0, 1.0) * 32767.0 * 0.8) as i16).to_le_bytes());
        }
        if std::fs::create_dir_all(dir).and_then(|_| std::fs::write(dir.join(name), wav)).is_ok() {
            written += 1;
        }
    }
    written
}

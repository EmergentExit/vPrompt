//! Pure audio helpers: downmix + resample, silence trimming, WAV encoding.
//! Platform independent; no OS calls.

use crate::platform::Captured;

pub const TARGET_RATE: u32 = 16_000;
const FRAME_MS: usize = 20;
const PAD_MS: usize = 150;
const MIN_FLOOR: f32 = 0.01;
const MIN_SPEECH_SECS: f32 = 0.3;

/// Downmix to mono (channel average) and linearly resample to 16 kHz.
pub fn to_mono_16k(c: &Captured) -> Vec<f32> {
    let ch = c.channels.max(1) as usize;
    let mono: Vec<f32> = if ch == 1 {
        c.samples.clone()
    } else {
        c.samples
            .chunks_exact(ch)
            .map(|f| f.iter().sum::<f32>() / ch as f32)
            .collect()
    };
    if c.rate == TARGET_RATE || c.rate == 0 || mono.is_empty() {
        return mono;
    }
    let out_len = (mono.len() as u64 * TARGET_RATE as u64 / c.rate as u64) as usize;
    let step = c.rate as f64 / TARGET_RATE as f64;
    (0..out_len)
        .map(|i| {
            let pos = i as f64 * step;
            let idx = pos as usize;
            let frac = (pos - idx as f64) as f32;
            let a = mono[idx.min(mono.len() - 1)];
            let b = mono[(idx + 1).min(mono.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}

fn frame_rms(f: &[f32]) -> f32 {
    if f.is_empty() {
        return 0.0;
    }
    (f.iter().map(|x| x * x).sum::<f32>() / f.len() as f32).sqrt()
}

fn frame_size(rate: u32) -> usize {
    (rate as usize * FRAME_MS / 1000).max(1)
}

/// Per-frame RMS values and the speech threshold:
/// `max(0.01, min(3 x p10, 0.25 x p90))`.
/// Hold-to-talk clips are mostly speech, so p10 is itself a speech-level frame
/// and 3 x p10 alone would exceed most speech frames (dropping the utterance).
/// Capping at a quarter of the 90th-percentile level keeps the threshold below
/// typical speech while 3 x p10 still adapts to a noisy floor.
fn analyse(s: &[f32], rate: u32) -> (Vec<f32>, f32) {
    let rms: Vec<f32> = s.chunks(frame_size(rate)).map(frame_rms).collect();
    if rms.is_empty() {
        return (rms, MIN_FLOOR);
    }
    let mut sorted = rms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len() - 1;
    let p10 = sorted[n / 10];
    let p90 = sorted[n * 9 / 10];
    let thr = MIN_FLOOR.max((3.0 * p10).min(0.25 * p90));
    (rms, thr)
}

/// Trim leading/trailing silence, keeping 150 ms of padding around speech.
/// Returns an empty slice when no speech is found.
pub fn trim_silence(s: &[f32], rate: u32) -> &[f32] {
    let (rms, thr) = analyse(s, rate);
    let (Some(first), Some(last)) = (
        rms.iter().position(|&r| r > thr),
        rms.iter().rposition(|&r| r > thr),
    ) else {
        return &s[..0];
    };
    let frame = frame_size(rate);
    let pad = rate as usize * PAD_MS / 1000;
    let start = (first * frame).saturating_sub(pad);
    let end = ((last + 1) * frame + pad).min(s.len());
    &s[start..end]
}

/// Encode mono samples as a 16-bit PCM WAV.
pub fn encode_wav(s: &[f32], rate: u32) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut w = hound::WavWriter::new(&mut cur, spec).expect("wav header");
        for &x in s {
            let v = (x.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            w.write_sample(v).expect("wav sample");
        }
        w.finalize().expect("wav finalize");
    }
    cur.into_inner()
}

/// True when the audio holds less than 0.3 s of speech (voiced frames only,
/// so padding and silence do not count).
pub fn too_short(s: &[f32], rate: u32) -> bool {
    let (rms, thr) = analyse(s, rate);
    let voiced = rms.iter().filter(|&&r| r > thr).count() * FRAME_MS;
    (voiced as f32 / 1000.0) < MIN_SPEECH_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn resample_48k_stereo_to_16k_mono_length() {
        let c = Captured { samples: vec![0.5; 48_000 * 2], rate: 48_000, channels: 2 };
        let out = to_mono_16k(&c);
        assert!((out.len() as i64 - 16_000).abs() <= 1);
        assert!((out[100] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn trim_keeps_speech_with_padding() {
        let rate = 16_000;
        let mut s = vec![0.0; rate as usize];
        s.extend(sine(rate, 1.0, 0.5));
        s.extend(vec![0.0; rate as usize]);
        let t = trim_silence(&s, rate);
        let secs = t.len() as f32 / rate as f32;
        assert!((secs - 1.3).abs() <= 0.02, "got {secs}");
    }

    #[test]
    fn all_silence_is_too_short() {
        let s = vec![0.0; 16_000 * 2];
        assert!(trim_silence(&s, 16_000).is_empty());
        assert!(too_short(&s, 16_000));
        assert!(too_short(&[], 16_000));
    }

    #[test]
    fn short_blip_is_too_short_but_speech_is_not() {
        let rate = 16_000;
        let with_silence = |secs: f32| {
            let mut v = vec![0.0; rate as usize / 2];
            v.extend(sine(rate, secs, 0.5));
            v.extend(vec![0.0; rate as usize / 2]);
            v
        };
        assert!(too_short(&with_silence(0.1), rate));
        assert!(!too_short(&with_silence(1.0), rate));
    }

    #[test]
    fn continuous_sine_without_silence_is_kept() {
        let rate = 16_000;
        let s = sine(rate, 1.0, 0.5);
        assert!(!too_short(&s, rate));
        assert!(trim_silence(&s, rate).len() as f32 >= 0.98 * s.len() as f32);
    }

    #[test]
    fn continuous_varying_speech_is_kept() {
        let rate = 16_000;
        // Amplitude-modulated sine, level 0.03..0.08, no silence.
        let s: Vec<f32> = (0..rate as usize * 2)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let amp = 0.055 + 0.025 * (2.0 * std::f32::consts::PI * 1.5 * t).sin();
                amp * 1.414 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
            })
            .collect();
        assert!(!too_short(&s, rate));
        assert!(trim_silence(&s, rate).len() as f32 >= 0.9 * s.len() as f32);
    }

    #[test]
    fn wav_header_valid() {
        let s = sine(16_000, 0.5, 0.5);
        let bytes = encode_wav(&s, 16_000);
        let r = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
        let sp = r.spec();
        assert_eq!((sp.channels, sp.sample_rate, sp.bits_per_sample), (1, 16_000, 16));
        assert_eq!(sp.sample_format, hound::SampleFormat::Int);
        assert_eq!(r.len() as usize, s.len());
    }
}

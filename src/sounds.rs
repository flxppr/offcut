//! Sound effects made from scratch, and recording from the microphone.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const RATE: u32 = 44100;

/// At a given second: a tone, how loud the hiss under it is, and how bright the hiss is. All from 0 to 1.
type Recipe = fn(f32) -> (f32, f32, f32);

/// (name, seconds, how it sounds).
pub const ALL: [(&str, f32, Recipe); 20] = [
    ("Whoosh", 0.7, |t| (0.0, hump(t, 0.7) * 1.6, 0.02 + 0.2 * hump(t, 0.7))),
    ("Swish", 0.3, |t| (0.0, hump(t, 0.3), 0.15 + 0.5 * t)),
    ("Riser", 2.0, |t| (sweep(t, 180.0, 1500.0, 2.0) * 0.25 * t, 0.3 * t, 0.05 + 0.2 * t)),
    ("Drop", 1.2, |t| (sweep(t, 900.0, 45.0, 1.2) * 0.8 * fall(t, 1.2), 0.0, 0.0)),
    ("Boom", 1.8, |t| (sweep(t, 130.0, 32.0, 1.0) * (-2.2 * t).exp(), 0.9 * (-9.0 * t).exp(), 0.08)),
    ("Thump", 0.4, |t| (sweep(t, 160.0, 45.0, 0.2) * (-11.0 * t).exp(), 0.0, 0.0)),
    ("Pop", 0.14, |t| (sweep(t, 300.0, 1100.0, 0.14) * (-22.0 * t).exp(), 0.0, 0.0)),
    ("Click", 0.06, |t| (sine(2200.0, t) * 0.4 * (-160.0 * t).exp(), (-220.0 * t).exp(), 0.9)),
    ("Ding", 1.6, |t| ((sine(1318.5, t) * 0.5 + sine(2637.0, t) * 0.2) * (-3.0 * t).exp(), 0.0, 0.0)),
    ("Bell", 2.4, |t| ((sine(660.0, t) * 0.35 + sine(1325.0, t) * 0.2 + sine(1980.0, t) * 0.12) * (-1.8 * t).exp(), 0.0, 0.0)),
    ("Success", 0.8, |t| {
        let i = ((t / 0.1) as usize).min(3);
        (sine([523.25, 659.25, 784.0, 1046.5][i], t) * 0.45 * (-5.0 * (t - i as f32 * 0.1)).exp(), 0.0, 0.0)
    }),
    ("Coin", 0.5, |t| (sine(if t < 0.08 { 987.8 } else { 1318.5 }, t).signum() * 0.22 * fall(t, 0.5), 0.0, 0.0)),
    ("Wrong", 0.6, |t| ((t * 130.0).fract() * 0.5 - 0.25 + if (t % 0.3) > 0.22 { -((t * 130.0).fract() * 0.5 - 0.25) } else { 0.0 }, 0.0, 0.0)),
    ("Beep", 0.3, |t| (sine(1000.0, t) * 0.5 * fall(t, 0.3).min(0.2) * 5.0, 0.0, 0.0)),
    ("Laser", 0.35, |t| (sweep(t, 2600.0, 180.0, 0.35) * 0.5 * fall(t, 0.35), 0.0, 0.0)),
    ("Glitch", 0.45, |t| ((sine(([180.0, 1400.0, 90.0, 2600.0, 440.0, 60.0])[(t * 26.0) as usize % 6], t)).signum() * 0.25, 0.25 * ((t * 40.0) as u32 % 3 / 2) as f32, 0.9)),
    ("Shutter", 0.22, |t| (0.0, (-90.0 * t).exp() + if t > 0.1 { 0.8 * (-80.0 * (t - 0.1)).exp() } else { 0.0 }, 0.55)),
    ("Heartbeat", 1.0, |t| {
        let thump = |at: f32| if t < at { 0.0 } else { sine(52.0, t - at) * (-14.0 * (t - at)).exp() };
        (thump(0.0) + thump(0.28) * 0.75, 0.0, 0.0)
    }),
    ("Typing", 1.4, |t| (0.0, 0.8 * (-120.0 * (t % 0.14)).exp() * [1.0, 0.7, 0.9, 0.5, 0.8][(t / 0.14) as usize % 5], 0.6)),
    ("Rain", 6.0, |_| (0.0, 0.35, 0.35)),
];

fn sine(f: f32, t: f32) -> f32 {
    (TAU * f * t).sin()
}
/// A tone that glides from `a` to `b` Hz.
fn sweep(t: f32, a: f32, b: f32, len: f32) -> f32 {
    let k = (b / a).ln() / len;
    (TAU * a * ((k * t.min(len)).exp() - 1.0) / k + TAU * b * (t - len).max(0.0)).sin()
}
/// Swells and goes.
fn hump(t: f32, len: f32) -> f32 {
    (std::f32::consts::PI * t / len).sin().max(0.0).powi(2)
}
fn fall(t: f32, len: f32) -> f32 {
    (1.0 - t / len).max(0.0)
}

fn make(len: f32, recipe: Recipe) -> Vec<i16> {
    let n = (len * RATE as f32) as usize;
    let (mut seed, mut low) = (0x2F6E_2B1Du32, 0.0);
    let edge = RATE as usize / 400; // too short to hear, long enough not to click
    (0..n)
        .map(|i| {
            let (tone, hiss, bright) = recipe(i as f32 / RATE as f32);
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let white = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
            low += (white - low) * bright.clamp(0.001, 1.0);
            // A darker hiss is also a quieter one, so make up for that.
            let v = tone + low * hiss / bright.clamp(0.02, 1.0).sqrt() * 0.6;
            let ends = (i.min(n - 1 - i) as f32 / edge as f32).min(1.0);
            (v.clamp(-1.0, 1.0) * ends * 30000.0) as i16
        })
        .collect()
}

/// The file of a sound effect, made the first time it is wanted.
pub fn file(i: usize, dir: &Path) -> Result<PathBuf, String> {
    let (name, len, recipe) = ALL[i];
    let path = dir.join(format!("{name}.wav"));
    if !path.exists() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        write_wav(&path, &make(len, recipe), RATE, 1).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

fn write_wav(path: &Path, pcm: &[i16], rate: u32, channels: u16) -> std::io::Result<()> {
    let bytes = pcm.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * channels as u32 * 2).to_le_bytes());
    out.extend((channels * 2).to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(bytes.to_le_bytes());
    out.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    std::fs::write(path, out)
}

/// Listens to the microphone until it is finished.
/// shortcut: keeps it all in memory, 11 MB a minute; write it out as it goes if people record for hours.
pub struct Recorder {
    stream: cpal::Stream,
    heard: Arc<Mutex<Vec<i16>>>,
    rate: u32,
    channels: u16,
    /// Where on the timeline it goes.
    pub at: f64,
}
impl Recorder {
    pub fn start(at: f64) -> Result<Self, String> {
        let device = cpal::default_host().default_input_device().ok_or("no microphone found")?;
        let config: cpal::StreamConfig = device.default_input_config().map_err(|e| e.to_string())?.into();
        let heard = Arc::new(Mutex::new(vec![]));
        let into = heard.clone();
        let listen = move |data: &[f32], _: &cpal::InputCallbackInfo| into.lock().unwrap().extend(data.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));
        let stream = device.build_input_stream(config, listen, |e| eprintln!("microphone: {e}"), None).map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self { stream, heard, rate: config.sample_rate, channels: config.channels, at })
    }
    pub fn finish(self, dir: &Path) -> Result<PathBuf, String> {
        drop(self.stream);
        let pcm = self.heard.lock().unwrap();
        if pcm.is_empty() {
            return Err("the microphone gave no sound".into());
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let path = dir.join(format!("Recording {stamp}.wav"));
        write_wav(&path, &pcm, self.rate, self.channels).map_err(|e| e.to_string())?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_can_be_heard_and_read() {
        let dir = std::env::temp_dir().join(format!("offcut sounds {}", std::process::id()));
        for (i, (name, len, recipe)) in ALL.into_iter().enumerate() {
            let pcm = make(len, recipe);
            let top = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap();
            let stuck = pcm.iter().filter(|s| s.unsigned_abs() >= 29990).count();
            assert!(top > 4000, "{name} is too quiet: {top}");
            assert!(stuck * 20 < pcm.len(), "{name} is distorted");
            let m = crate::ffmpeg::probe(&file(i, &dir).unwrap(), 1).unwrap();
            assert!((m.duration - len as f64).abs() < 0.02, "{name} lasts {}", m.duration);
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}

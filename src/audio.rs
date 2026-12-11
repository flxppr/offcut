//! Sound: FFmpeg mixes it, both for playback and for export, so the two always match.
use crate::ffmpeg::{WAVE_RATE, command};
use crate::model::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Adds one input per audible clip to `c` and returns the filter that mixes them into `[mix]`,
/// with time zero at `from`. `first` is the index the first added input gets.
pub fn mix(p: &Project, from: f64, first: usize, c: &mut Command) -> String {
    let mut chains = String::new();
    // Silence underneath, so there is always something to mix and it lasts long enough.
    let mut labels = "[quiet]".to_string();
    let total = (p.duration() - from).max(0.1);
    let mut n = first;
    for track in p.tracks.iter().filter(|t| !t.muted) {
        for (i, clip) in track.clips.iter().enumerate() {
            let Some(m) = p.media_of(clip).filter(|m| m.has_audio && !clip.muted) else { continue };
            // A transition lets this clip ring out under the next one.
            let tail = track.clips.get(i + 1).filter(|n| (n.start - clip.end()).abs() < 1e-3).and_then(|n| n.crossing()).map_or(0.0, |t| t.dur);
            let end = clip.end() + tail;
            let skip = (from - clip.start).max(0.0);
            let len = end - clip.start - skip;
            let src = clip.src_at(skip);
            if len <= 0.01 || src >= m.duration {
                continue;
            }
            let length = clip.src_at(skip + len) - src;
            c.args(["-ss", &format!("{src:.6}"), "-t", &format!("{length:.6}"), "-i"]).arg(&m.path);
            let mut f = format!("[{n}:a:0]aresample=48000:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts=stereo");
            match &clip.speed.pieces(skip, skip + len)[..] {
                [one] => f += &tempo(one.speed),
                // A changing speed is played in steps, each cut to length so the sound stays in time.
                many => {
                    let k = many.len();
                    f += &format!(",asplit={k}{};\n", (0..k).map(|j| format!("[s{n}_{j}]")).collect::<String>());
                    for (j, p) in many.iter().enumerate() {
                        let a = p.src - many[0].src;
                        f += &format!("[s{n}_{j}]atrim={a:.6}:{:.6},asetpts=PTS-STARTPTS{},apad,atrim=0:{:.6}[p{n}_{j}];\n", a + p.len * p.speed, tempo(p.speed), p.len);
                    }
                    f += &format!("{}concat=n={k}:v=0:a=1", (0..k).map(|j| format!("[p{n}_{j}]")).collect::<String>());
                }
            }
            f += &voiced(clip);
            f += &format!(",volume='{}':eval=frame", volume_expr(&clip.volume, skip));
            let intro = clip.crossing().map_or(0.0, |t| t.dur).max(clip.fade_in);
            // Only fades that have not finished by now; one cut in half starts part-way up.
            if intro > skip {
                f += &format!(",volume='min(1,(t+{skip:.6})/{intro:.6})':eval=frame");
            }
            let outro = if tail > 0.0 { tail } else { clip.fade_out };
            if outro > 0.0 {
                f += &format!(",volume='clip(({len:.6}-t)/{outro:.6},0,1)':eval=frame");
            }
            let delay = ((clip.start - from).max(0.0) * 1000.0).round();
            chains += &format!("{f},adelay={delay}:all=1[a{n}];\n");
            labels += &format!("[a{n}]");
            n += 1;
        }
    }
    let count = n - first + 1;
    format!(
        "{chains}anullsrc=r=48000:cl=stereo,atrim=0:{total:.6}[quiet];\n\
         {labels}amix=inputs={count}:normalize=0:duration=first,alimiter=limit=0.98:level=0[mix]"
    )
}

/// What is done to the sound of a clip itself, as more filters.
fn voiced(c: &Clip) -> String {
    let mut f = String::new();
    if c.denoise {
        f += ",afftdn=nr=18:nf=-35";
    }
    let (steps, more) = match c.voice {
        None => (0.0, ""),
        Some(Voice::Chipmunk) => (9.0, ""),
        Some(Voice::High) => (4.0, ""),
        Some(Voice::Low) => (-4.0, ""),
        Some(Voice::Monster) => (-9.0, ",acrusher=bits=10:mix=0.3,bass=g=6"),
        // Every part of the sound in step with the others makes it buzz on one note.
        Some(Voice::Robot) => (0.0, ",afftfilt=real='hypot(re,im)':imag='0':win_size=512:overlap=0.75,volume=1.6"),
        Some(Voice::Echo) => (0.0, ",aecho=0.8:0.75:320|640:0.45|0.25"),
        Some(Voice::Hall) => (0.0, ",aecho=0.85:0.8:37|61|97|149:0.4|0.32|0.25|0.2"),
        Some(Voice::Phone) => (0.0, ",highpass=f=450,highpass=f=450,lowpass=f=3000,lowpass=f=3000,acrusher=bits=8:mix=0.4"),
        Some(Voice::Megaphone) => (0.0, ",highpass=f=700,lowpass=f=4500,acrusher=bits=6:mix=0.5,volume=1.5,aecho=0.9:0.5:60:0.3"),
        Some(Voice::Underwater) => (-2.0, ",lowpass=f=500,lowpass=f=700,vibrato=f=4:d=0.4,volume=1.8"),
        Some(Voice::Alien) => (5.0, ",vibrato=f=14:d=0.7,flanger=delay=4:depth=4:speed=1.5"),
    };
    let steps = steps + c.pitch;
    if steps != 0.0 {
        // Played faster or slower to change the pitch, then put back to its own length.
        let k = 2f64.powf(steps / 12.0);
        f += &format!(",asetrate={:.0},aresample=48000{}", 48000.0 * k, tempo(1.0 / k));
    }
    f + more
}

/// atempo goes as low as half speed, so slower needs several in a row.
fn tempo(mut speed: f64) -> String {
    let mut s = String::new();
    while speed < 0.5 {
        s += ",atempo=0.5";
        speed /= 0.5;
    }
    if (speed - 1.0).abs() > 1e-6 {
        s += &format!(",atempo={speed:.6}");
    }
    s
}

/// The volume as an FFmpeg expression of `t`, for sound that starts `skip` seconds into the clip.
fn volume_expr(a: &Anim, skip: f64) -> String {
    let Some(last) = a.keys.last() else { return format!("{:.4}", a.base) };
    // FFmpeg has no words for the fancier curves, so those become short straight lines.
    let mut keys = vec![];
    for w in a.keys.windows(2) {
        if matches!(w[0].ease, Ease::Linear | Ease::Smooth | Ease::In | Ease::Out | Ease::Hold) {
            keys.push(w[0]);
        } else {
            let at = |i: i32| w[0].t + (w[1].t - w[0].t) * i as f64 / 16.0;
            keys.extend((0..16).map(|i| crate::model::Key { t: at(i), v: a.at(at(i)), ease: Ease::Linear }));
        }
    }
    keys.push(*last);
    let mut e = format!("{:.4}", last.v);
    for w in keys.windows(2).rev() {
        let (k, n) = (w[0], w[1]);
        let u = format!("((t+{skip:.4}-{:.4})/{:.4})", k.t, n.t - k.t);
        let shape = match k.ease {
            Ease::Linear => u,
            Ease::Smooth => format!("({u}*{u}*(3-2*{u}))"),
            Ease::In => format!("pow({u},3)"),
            Ease::Out => format!("(1-pow(1-{u},3))"),
            _ => "0".into(),
        };
        e = format!("if(lt(t+{skip:.4},{:.4}),{:.4}+{:.4}*{shape},{e})", n.t, k.v, n.v - k.v);
    }
    format!("max(0,if(lt(t+{skip:.4},{:.4}),{:.4},{e}))", a.keys[0].t, a.keys[0].v)
}

/// Filters can outgrow a Windows command line, so they go through a file.
pub fn write_filter(text: &str) -> std::io::Result<std::path::PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!("offcut-{}-{}.txt", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&path, text)?;
    Ok(path)
}

struct Shared {
    buf: Mutex<VecDeque<f32>>,
    playing: AtomicBool,
    /// Frames the sound card has taken.
    played: AtomicU64,
    done: AtomicBool,
}

struct Run {
    child: Child,
    filter: std::path::PathBuf,
    stop: Arc<AtomicBool>,
}
impl Drop for Run {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.child.kill().ok();
        self.child.wait().ok();
        std::fs::remove_file(&self.filter).ok();
    }
}

/// Plays the timeline's sound, and is the clock the picture follows.
pub struct Player {
    out: Option<(cpal::Stream, u32)>,
    shared: Arc<Shared>,
    run: Option<Run>,
    from: f64,
    /// Used instead of the sound card when there is none.
    wall: Option<Instant>,
}

impl Player {
    pub fn new() -> Self {
        let shared = Arc::new(Shared { buf: Default::default(), playing: false.into(), played: 0.into(), done: false.into() });
        Self { out: open_output(shared.clone()), shared, run: None, from: 0.0, wall: None }
    }

    pub fn play(&mut self, p: &Project, from: f64) {
        self.stop();
        self.from = from;
        let Some((_, rate)) = self.out else {
            self.wall = Some(Instant::now());
            return;
        };
        match self.start(p, from, rate) {
            Ok(run) => self.run = Some(run),
            Err(_) => self.wall = Some(Instant::now()),
        }
    }

    fn start(&self, p: &Project, from: f64, rate: u32) -> std::io::Result<Run> {
        let mut c = command("ffmpeg");
        c.args(["-v", "error"]);
        let filter = write_filter(&mix(p, from, 0, &mut c))?;
        c.arg("-/filter_complex").arg(&filter);
        c.args(["-map", "[mix]", "-f", "f32le", "-ac", "2", "-ar", &rate.to_string(), "pipe:1"]);
        let mut child = c.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut pipe = child.stdout.take().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, quit) = (self.shared.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut bytes = [0u8; 8192];
            while !quit.load(Ordering::Relaxed) && pipe.read_exact(&mut bytes).is_ok() {
                let mut buf = shared.buf.lock().unwrap();
                buf.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                let full = buf.len() > rate as usize; // half a second, in stereo
                drop(buf);
                // A short head start keeps the beginning from stuttering.
                shared.playing.store(true, Ordering::Relaxed);
                while full && !quit.load(Ordering::Relaxed) && shared.buf.lock().unwrap().len() > rate as usize / 2 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            if !quit.load(Ordering::Relaxed) {
                shared.playing.store(true, Ordering::Relaxed);
                shared.done.store(true, Ordering::Relaxed);
            }
        });
        Ok(Run { child, filter, stop })
    }

    pub fn stop(&mut self) {
        self.run = None;
        self.wall = None;
        self.shared.playing.store(false, Ordering::Relaxed);
        self.shared.buf.lock().unwrap().clear();
        self.shared.played.store(0, Ordering::Relaxed);
        self.shared.done.store(false, Ordering::Relaxed);
    }

    /// Where playback has got to, in timeline seconds.
    pub fn position(&self) -> f64 {
        match (&self.out, self.wall) {
            (_, Some(w)) => self.from + w.elapsed().as_secs_f64(),
            (Some((_, rate)), _) => self.from + self.shared.played.load(Ordering::Relaxed) as f64 / *rate as f64,
            _ => self.from,
        }
    }
}

fn open_output(shared: Arc<Shared>) -> Option<(cpal::Stream, u32)> {
    let device = cpal::default_host().default_output_device()?;
    let config: cpal::StreamConfig = device.default_output_config().ok()?.into();
    let (rate, channels) = (config.sample_rate, config.channels as usize);
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                data.fill(0.0);
                if !shared.playing.load(Ordering::Relaxed) {
                    return;
                }
                let mut buf = shared.buf.lock().unwrap();
                let done = shared.done.load(Ordering::Relaxed);
                let mut n = 0;
                for frame in data.chunks_mut(channels) {
                    // Time stands still while the mixer catches up, and runs on after it ends.
                    if buf.len() < 2 && !done {
                        break;
                    }
                    let (l, r) = (buf.pop_front().unwrap_or(0.0), buf.pop_front().unwrap_or(0.0));
                    match frame {
                        [mono] => *mono = (l + r) / 2.0,
                        [a, b, ..] => (*a, *b) = (l, r),
                        [] => {}
                    }
                    n += 1;
                }
                shared.played.fetch_add(n, Ordering::Relaxed);
            },
            |e| eprintln!("sound: {e}"),
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some((stream, rate))
}

/// How many waveform bars there are per second of file.
pub const PEAKS: usize = 100;
/// Loudness over time, for drawing.
pub fn peaks(pcm: &[i16]) -> Vec<u8> {
    pcm.chunks(WAVE_RATE / PEAKS).map(|c| (c.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) >> 7).min(255) as u8).collect()
}

/// Finds the beats: how often the low end gets suddenly louder, and when that pattern lines up best.
/// Steady tempo only. shortcut: music that speeds up or slows down drifts off, track it piecewise then.
pub fn beats(pcm: &[i16]) -> Vec<f64> {
    const HOP: usize = 110; // ~10 ms
    let rate = WAVE_RATE as f64 / HOP as f64;
    let mut low = 0.0;
    let smooth = 1.0 - (-2.0 * std::f64::consts::PI * 150.0 / WAVE_RATE as f64).exp();
    let energy: Vec<f64> = pcm
        .as_chunks::<HOP>().0.iter()
        .map(|c| {
            let (mut bass, mut all) = (0.0, 0.0);
            for &s in c {
                let s = s as f64 / 32768.0;
                low += (s - low) * smooth;
                bass += low * low;
                all += s * s;
            }
            (1.0 + 1000.0 * (bass * 3.0 + all) / HOP as f64).ln()
        })
        .collect();
    let mut rise: Vec<f64> = energy.windows(2).map(|w| (w[1] - w[0]).max(0.0)).collect();
    let n = rise.len();
    if n < rate as usize * 4 {
        return vec![];
    }
    let mean = rise.iter().sum::<f64>() / n as f64;
    if mean < 1e-6 {
        return vec![];
    }
    rise.iter_mut().for_each(|r| *r -= mean);
    let at = |x: f64| {
        let i = x.floor();
        let f = x - i;
        let g = |k: usize| rise.get(k).copied().unwrap_or(0.0);
        g(i as usize) * (1.0 - f) + g(i as usize + 1) * f
    };
    // How well the song matches itself one beat later, for every tempo, leaning towards 120.
    let score = |bpm: f64| {
        let lag = rate * 60.0 / bpm;
        let fit: f64 = (0..n - lag.ceil() as usize - 1).map(|i| rise[i] * at(i as f64 + lag)).sum();
        fit * (-0.5 * ((bpm / 120.0).log2() / 0.9).powi(2)).exp()
    };
    let best = |from: f64, to: f64, step: f64| {
        let k = ((to - from) / step) as usize;
        (0..=k).map(|i| from + i as f64 * step).max_by(|a, b| score(*a).total_cmp(&score(*b))).unwrap()
    };
    let rough = best(60.0, 200.0, 0.5);
    // Neighbouring tempos look the same one beat apart, but not over the whole song.
    let comb = |bpm: f64, phase: f64| {
        let lag = rate * 60.0 / bpm;
        (0..).map(|i| phase + i as f64 * lag).take_while(|x| *x < n as f64).map(at).sum::<f64>()
    };
    let mut top = (f64::MIN, rough, 0.0);
    for i in -100..=100 {
        let bpm = rough + i as f64 * 0.02;
        let lag = rate * 60.0 / bpm;
        for phase in 0..lag.ceil() as usize {
            let s = comb(bpm, phase as f64);
            if s > top.0 {
                top = (s, bpm, phase as f64);
            }
        }
    }
    let lag = rate * 60.0 / top.1;
    (0..).map(|i| top.2 + i as f64 * lag).take_while(|x| *x < n as f64).map(|x| (x + 1.0) / rate).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_beats_of_a_click_track() {
        for bpm in [93.0, 128.0, 150.0] {
            let mut pcm = vec![0i16; WAVE_RATE * 30];
            let gap = 60.0 / bpm;
            for b in 0..(30.0 / gap) as usize {
                let at = ((0.2 + b as f64 * gap) * WAVE_RATE as f64) as usize;
                for i in 0..600 {
                    if let Some(s) = pcm.get_mut(at + i) {
                        *s = ((i as f64 * 0.05).sin() * 20000.0 * (1.0 - i as f64 / 600.0)) as i16;
                    }
                }
            }
            let found = beats(&pcm);
            assert!(found.len() > 20, "{bpm}: only {} beats", found.len());
            for f in &found {
                let off = (f - 0.2) / gap;
                let err = (off - off.round()).abs() * gap;
                assert!(err < 0.04, "{bpm}: beat at {f} is {err} s off");
            }
            let found_gap = (found[10] - found[0]) / 10.0;
            assert!((found_gap - gap).abs() < 0.005, "{bpm}: gap {found_gap}, not {gap}");
        }
        assert!(beats(&vec![0; WAVE_RATE * 30]).is_empty(), "silence has no beats");
    }

    #[test]
    fn every_voice_works_and_keeps_its_length() {
        let mut c = Clip::new(1, Source::Media(1), 0.0, 2.0);
        c.denoise = true;
        for v in Voice::ALL {
            c.voice = Some(*v);
            let f = format!("sine=f=300:r=48000:d=2,aformat=sample_fmts=fltp:channel_layouts=stereo{}", voiced(&c));
            let out = command("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", &f, "-f", "s16le", "-ac", "1", "pipe:1"]).output().unwrap();
            assert!(out.status.success(), "{v:?}: {}", String::from_utf8_lossy(&out.stderr));
            let secs = out.stdout.len() as f64 / 2.0 / 48000.0;
            // Echoes ring on a little.
            assert!(secs > 1.8 && secs < 3.0, "{v:?} lasts {secs}");
            let loud = out.stdout.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b).unsigned_abs()).max().unwrap();
            assert!(loud > 200, "{v:?} is silent");
        }
    }

    #[test]
    fn very_slow_speeds_are_chained() {
        assert_eq!(tempo(1.0), "");
        assert_eq!(tempo(0.25), ",atempo=0.5,atempo=0.500000");
    }
}

//! Renders the timeline to a video file.
use crate::audio;
use crate::ffmpeg::command;
use crate::model::Project;
use std::process::Command;
use crate::render::{Compositor, Snapshot};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// FFmpeg encoder names, best first, with what to call them.
pub const ENCODERS: [(&str, &str); 10] = [
    ("libx264", "H.264 (processor)"),
    ("libx265", "HEVC (processor)"),
    ("libsvtav1", "AV1 (processor)"),
    ("hevc_amf", "HEVC (AMD graphics card)"),
    ("hevc_nvenc", "HEVC (NVIDIA graphics card)"),
    ("hevc_qsv", "HEVC (Intel graphics)"),
    ("h264_amf", "H.264 (AMD graphics card)"),
    ("h264_nvenc", "H.264 (NVIDIA graphics card)"),
    ("h264_qsv", "H.264 (Intel graphics)"),
    ("h264_videotoolbox", "H.264 (Apple)"),
];

/// The encoders that really work on this computer, tried out on one blank second.
pub fn working_encoders() -> Vec<(&'static str, &'static str)> {
    ENCODERS
        .into_iter()
        .filter(|(enc, _)| {
            command("ffmpeg")
                .args(["-v", "quiet", "-f", "lavfi", "-i", "color=s=640x360:d=0.2", "-c:v", enc, "-f", "null", "-"])
                .status()
                .is_ok_and(|s| s.success())
        })
        .collect()
}

#[derive(Clone)]
pub struct Settings {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub encoder: String,
    /// Lower looks better and makes bigger files. 18 is hard to tell from the original.
    pub quality: u32,
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU32,
    pub total: AtomicU32,
    pub cancel: AtomicBool,
}

pub fn run(p: &Project, s: &Settings, comp: &mut Compositor, progress: &Progress) -> Result<(), String> {
    let frames = (p.duration() * p.fps as f64).round() as u32;
    if frames == 0 {
        return Err("the timeline is empty".into());
    }
    if p.media.iter().any(|m| same_file(&m.path, &s.path)) {
        return Err("that would overwrite a file the project uses".into());
    }
    progress.total.store(frames, Ordering::Relaxed);
    let kind = s.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if kind == "mp3" {
        return sound_only(p, &s.path, progress);
    }
    let gif = kind == "gif";
    let (w, h) = (s.width & !1, s.height & !1);
    let mut c = command("ffmpeg");
    c.args(["-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "nv12", "-s", &format!("{w}x{h}"), "-r", &p.fps.to_string(), "-i", "pipe:0"]);
    // A GIF has no sound, but one palette of its own.
    let graph = if gif {
        format!("[0:v]setparams=range=tv:colorspace=bt709,fps={},split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=sierra2_4a[out]", p.fps.min(20))
    } else {
        audio::mix(p, 0.0, 1, &mut c)
    };
    let filter = audio::write_filter(&graph).map_err(|e| e.to_string())?;
    c.arg("-/filter_complex").arg(&filter);
    if gif {
        c.args(["-map", "[out]"]);
    } else {
        encode(&mut c, s, frames as f64 / p.fps as f64);
    }
    // Only a finished export gets the real name.
    let part = s.path.with_extension(format!("part.{}", if gif || kind == "mov" { &kind } else { "mp4" }));
    let mut child = c
        .arg(&part)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run ffmpeg: {e}"))?;
    let mut err = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        err.read_to_string(&mut s).ok();
        s
    });
    // Drawing a frame, fetching it from the graphics card and handing it to FFmpeg all overlap.
    let (tx, rx) = std::sync::mpsc::sync_channel::<Snapshot>(2);
    let mut pipe = child.stdin.take().unwrap();
    let (fetched, frames_in) = std::sync::mpsc::sync_channel::<Vec<u8>>(2);
    let fetcher = std::thread::spawn(move || -> Result<(), String> {
        for shot in rx {
            // Fails once FFmpeg has stopped, which says why itself.
            if fetched.send(shot.read()?).is_err() {
                break;
            }
        }
        Ok(())
    });
    let writer = std::thread::spawn(move || frames_in.iter().all(|f| pipe.write_all(&f).is_ok()));
    let mut trouble = None;
    for i in 0..frames {
        if progress.cancel.load(Ordering::Relaxed) {
            trouble = Some("cancelled".to_string());
            break;
        }
        comp.render(p, i as f64 / p.fps as f64, w, h, true);
        match comp.snapshot() {
            Ok(shot) => {
                if tx.send(shot).is_err() {
                    break;
                }
            }
            Err(e) => {
                trouble = Some(e);
                break;
            }
        }
        progress.done.store(i + 1, Ordering::Relaxed);
    }
    drop(tx);
    if trouble.is_some() {
        child.kill().ok();
    }
    let fetched = fetcher.join().unwrap_or_else(|_| Err("the export thread crashed".into()));
    writer.join().ok();
    let trouble = trouble.or(fetched.err());
    let ok = child.wait().is_ok_and(|s| s.success());
    let said = errors.join().unwrap_or_default();
    std::fs::remove_file(&filter).ok();
    let result = match trouble {
        Some(t) => Err(t),
        None if !ok => Err(said.lines().last().unwrap_or("ffmpeg stopped without saying why").to_string()),
        None => std::fs::rename(&part, &s.path).map_err(|e| e.to_string()),
    };
    if result.is_err() {
        std::fs::remove_file(&part).ok();
    }
    result
}

fn encode(c: &mut Command, s: &Settings, secs: f64) {
    let q = s.quality.to_string();
    c.args(["-map", "0:v", "-map", "[mix]", "-vf", "format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709", "-c:v", &s.encoder]);
    match s.encoder.as_str() {
        "h264_amf" | "hevc_amf" => c.args(["-rc", "cqp", "-qp_i", &q, "-qp_p", &q, "-quality", "quality"]),
        "h264_nvenc" | "hevc_nvenc" => c.args(["-rc", "vbr", "-cq", &q, "-preset", "p5"]),
        "h264_qsv" | "hevc_qsv" => c.args(["-global_quality", &q]),
        "h264_videotoolbox" => c.args(["-q:v", &(100 - s.quality * 2).to_string()]),
        // It counts quality differently.
        "libsvtav1" => c.args(["-crf", &(s.quality + 10).to_string(), "-preset", "8"]),
        _ => c.args(["-crf", &q, "-preset", "medium"]),
    };
    if s.encoder == "libx265" || s.encoder.starts_with("hevc") {
        c.args(["-tag:v", "hvc1"]); // or Apple players refuse it
    }
    c.args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"]);
    c.args(["-c:a", "aac", "-b:a", "256k", "-t", &format!("{secs:.6}"), "-movflags", "+faststart"]);
}

fn sound_only(p: &Project, path: &Path, progress: &Progress) -> Result<(), String> {
    let mut c = command("ffmpeg");
    c.args(["-y", "-v", "error"]);
    let filter = audio::write_filter(&audio::mix(p, 0.0, 0, &mut c)).map_err(|e| e.to_string())?;
    c.arg("-/filter_complex").arg(&filter);
    c.args(["-map", "[mix]", "-t", &format!("{:.6}", p.duration()), "-c:a", "libmp3lame", "-q:a", "1"]).arg(path);
    let out = c.output().map_err(|e| format!("could not run ffmpeg: {e}"));
    std::fs::remove_file(&filter).ok();
    let out = out?;
    progress.done.store(progress.total.load(Ordering::Relaxed), Ordering::Relaxed);
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("ffmpeg failed").into()) }
}

/// Saves one frame as a picture.
pub fn still(p: &Project, t: f64, path: &Path, comp: &mut Compositor) -> Result<(), String> {
    let (w, h) = (p.width & !1, p.height & !1);
    comp.render(p, t, w, h, true);
    let data = comp.snapshot()?.read()?;
    let mut c = command("ffmpeg");
    c.args(["-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "nv12", "-color_range", "tv", "-colorspace", "bt709", "-s", &format!("{w}x{h}"), "-i", "pipe:0"]);
    let mut child = c.args(["-vf", "scale=in_color_matrix=bt709:in_range=tv", "-frames:v", "1"]).arg(path).stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    child.stdin.take().unwrap().write_all(&data).map_err(|e| e.to_string())?;
    if child.wait().is_ok_and(|s| s.success()) { Ok(()) } else { Err("could not write the picture".into()) }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffmpeg::{probe, read_mono};
    use crate::model::*;

    fn make(dir: &Path, name: &str, args: &[&str]) -> PathBuf {
        let path = dir.join(name);
        assert!(command("ffmpeg").args(["-y", "-v", "error"]).args(args).arg(&path).status().unwrap().success());
        path
    }
    fn pixel(video: &Path, t: f64, x: u32, y: u32) -> [u8; 3] {
        let vf = format!("crop=2:2:{x}:{y},scale=1:1:in_color_matrix=bt709,format=rgb24");
        let out = command("ffmpeg")
            .args(["-v", "error", "-ss", &t.to_string(), "-i"])
            .arg(video)
            .args(["-frames:v", "1", "-vf", &vf, "-f", "rawvideo", "pipe:1"])
            .output()
            .unwrap();
        out.stdout[..3].try_into().unwrap()
    }
    #[track_caller]
    fn close(got: [u8; 3], want: [u8; 3]) {
        assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 14), "got {got:?}, wanted about {want:?}");
    }

    /// Two clips, a crossfade, a moving overlay, a speed change, a fade and mixed sound.
    #[test]
    fn exports_what_the_timeline_says() {
        let dir = std::env::temp_dir().join(format!("offcut test {}", std::process::id())); // with a space
        std::fs::create_dir_all(&dir).unwrap();
        let tagged = ["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-pix_fmt", "yuv420p", "-shortest"];
        let clip = |name: &str, color: &str, hz: u32| {
            let (v, a) = (format!("color={color}:s=640x360:r=25:d=4,scale=out_color_matrix=bt709"), format!("sine=f={hz}:d=4"));
            make(&dir, name, &[&["-f", "lavfi", "-i", &v, "-f", "lavfi", "-i", &a][..], &tagged[..]].concat())
        };
        let red = clip("it's red.mp4", "0xC81E1E", 440);
        let blue = clip("blue.mp4", "0x1E1EC8", 880);
        let green = make(&dir, "green.png", &["-f", "lavfi", "-i", "color=0x1EC81E:s=640x360", "-frames:v", "1"]);

        let mut p = Project { width: 640, height: 360, ..Default::default() };
        p.media = vec![probe(&red, 1).unwrap(), probe(&blue, 2).unwrap(), probe(&green, 3).unwrap()];
        assert_eq!(p.media.iter().map(|m| m.kind).collect::<Vec<_>>(), [MediaKind::Video, MediaKind::Video, MediaKind::Image]);
        assert!(p.media[0].has_audio && (p.media[0].duration - 4.0).abs() < 0.1);

        p.tracks[0].insert(Clip::new(10, Source::Media(1), 0.0, 2.0));
        let mut b = Clip::new(11, Source::Media(2), 2.0, 2.0);
        b.speed.base = 2.0;
        b.transition = Some(Transition::new(TransitionKind::Crossfade, 1.0));
        b.fade_out = 1.0;
        p.tracks[0].insert(b);
        // A quarter-size green picture that slides from the left to the right.
        let mut g = Clip::new(12, Source::Media(3), 0.0, 2.0);
        g.scale.base = 0.25;
        g.x.keys = vec![Key { t: 0.0, v: -0.25, ease: Ease::Hold }, Key { t: 1.0, v: 0.25, ease: Ease::Linear }];
        p.tracks[1].insert(g);
        let mut words = Clip::new(13, Source::Text(Text { content: "MMMM\nMMMM".into(), size: 300.0, shadow: false, outline: 4.0, ..Default::default() }), 2.0, 0.5);
        words.x.base = 0.0;
        p.tracks[1].insert(words);

        let file = dir.join("p.offcut");
        p.save(&file).unwrap();
        assert!(Project::load(&file).unwrap() == p, "a project survives saving and loading");

        let out = dir.join("out.mp4");
        let s = Settings { path: out.clone(), width: 640, height: 360, encoder: "libx264".into(), quality: 14 };
        let mut comp = Compositor::headless().unwrap();
        run(&p, &s, &mut comp, &Default::default()).unwrap();

        let m = probe(&out, 0).unwrap();
        assert_eq!((m.width, m.height, m.has_audio), (640, 360, true));
        assert!((m.duration - 4.0).abs() < 0.1, "lasts {}", m.duration);
        let (r, b, g) = ([0xC8, 0x1E, 0x1E], [0x1E, 0x1E, 0xC8], [0x1E, 0xC8, 0x1E]);
        close(pixel(&out, 0.5, 10, 10), r);
        close(pixel(&out, 0.5, 160, 180), g); // the overlay, on the left
        close(pixel(&out, 0.5, 480, 180), r);
        close(pixel(&out, 1.5, 480, 180), g); // and now on the right
        close(pixel(&out, 1.5, 160, 180), r);
        close(pixel(&out, 2.5, 10, 10), [0x73, 0x1E, 0x73]); // half way through the crossfade
        close(pixel(&out, 3.0, 10, 10), b);
        close(pixel(&out, 3.5, 10, 10), [0x0F, 0x0F, 0x64]); // half faded out
        let white = (0..60).any(|i| pixel(&out, 2.2, 200 + i * 4, 120).iter().all(|c| *c > 225));
        assert!(white, "the text shows up");

        let pcm = read_mono(&out).unwrap();
        let loud = |a: f64, b: f64| {
            let s = &pcm[(a * 11025.0) as usize..(b * 11025.0) as usize];
            (s.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt()
        };
        assert!(loud(0.5, 1.5) > 500.0, "there is sound");
        assert!(loud(3.8, 3.95) < loud(3.0, 3.2) * 0.4, "and it fades out");

        // Refuses to write over its own source, and reports a hopeless setting.
        assert!(run(&p, &Settings { path: red.clone(), ..s.clone() }, &mut comp, &Default::default()).is_err());
        assert!(run(&p, &Settings { encoder: "nonsense".into(), path: dir.join("x.mp4"), ..s }, &mut comp, &Default::default()).is_err());
        assert!(probe(&red, 1).is_ok() && !dir.join("x.mp4").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A file that turns from black to white, and from silence to a tone, after three seconds.
    fn turning(dir: &Path) -> PathBuf {
        let v = "color=black:s=320x180:r=30:d=6,drawbox=c=white:t=fill:enable='gte(t,3)'";
        let a = "aevalsrc='if(gte(t,3),0.5*sin(2*PI*440*t),0)':d=6";
        make(dir, "turning.mp4", &["-f", "lavfi", "-i", v, "-f", "lavfi", "-i", a, "-pix_fmt", "yuv420p", "-g", "30", "-shortest"])
    }
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("offcut {name} {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn export(p: &Project, out: &Path) {
        let s = Settings { path: out.into(), width: p.width, height: p.height, encoder: "libx264".into(), quality: 14 };
        run(p, &s, &mut Compositor::headless().unwrap(), &Default::default()).unwrap();
    }
    /// When the sound starts.
    fn onset(file: &Path) -> f64 {
        let pcm = read_mono(file).unwrap();
        pcm.iter().position(|s| s.unsigned_abs() > 3000).unwrap() as f64 / 11025.0
    }

    #[test]
    fn motion_blur_smears_what_moves() {
        let dir = scratch("smear");
        let mut p = Project { width: 640, height: 360, ..Default::default() };
        let mut c = Clip::new(1, Source::Fill(Fill { top: [255; 4], bottom: [255; 4], aspect: Some(1.0) }), 0.0, 2.0);
        // A square 144 pixels wide that goes 64 pixels a frame, and is in the middle after a second.
        c.x.keys = vec![Key { t: 0.0, v: -3.0, ease: Ease::Linear }, Key { t: 2.0, v: 3.0, ease: Ease::Linear }];
        p.tracks[0].insert(c);
        let mut comp = Compositor::headless().unwrap();
        let mut look = |p: &Project, name: &str| {
            let out = dir.join(name);
            still(p, 1.0, &out, &mut comp).unwrap();
            [320, 320 - 72 - 20, 320 - 72 + 20, 320 - 72 - 90].map(|x| pixel(&out, 0.0, x, 180)[0])
        };
        let sharp = look(&p, "sharp.png");
        assert!(sharp[0] > 240 && sharp[1] < 15 && sharp[2] > 240 && sharp[3] < 15, "{sharp:?}");
        p.tracks[0].clips[0].motion_blur = 1.0;
        let soft = look(&p, "soft.png");
        assert!(soft[0] > 200 && (30..120).contains(&soft[1]) && (130..230).contains(&soft[2]) && soft[3] < 15, "{soft:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn speed_curves_keep_picture_and_sound_together() {
        let dir = scratch("speed");
        let mut p = Project { width: 320, height: 180, ..Default::default() };
        p.media = vec![probe(&turning(&dir), 1).unwrap()];
        let mut c = Clip::new(2, Source::Media(1), 0.0, 2.8);
        // One second normal, then up to triple speed, which reaches the third second of the file two seconds in.
        c.speed.keys = vec![Key { t: 1.0, v: 1.0, ease: Ease::Linear }, Key { t: 2.0, v: 3.0, ease: Ease::Linear }];
        // Only the left half is left to see.
        c.look.mask = Some(Mask { shape: MaskShape::Box, x: -0.25, y: 0.0, w: 0.5, h: 1.0, turn: 0.0, feather: 0.0, invert: false });
        p.tracks[0].insert(c);
        let out = dir.join("out.mp4");
        export(&p, &out);
        close(pixel(&out, 1.9, 50, 90), [0; 3]);
        close(pixel(&out, 2.1, 50, 90), [255; 3]);
        close(pixel(&out, 2.1, 250, 90), [0; 3]); // behind the mask
        let heard = onset(&out);
        assert!((heard - 2.0).abs() < 0.08, "the tone starts at {heard}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reversing_and_stabilizing_make_usable_files() {
        use crate::bake::{self, Bake};
        let dir = scratch("bake");
        let m = probe(&turning(&dir), 1).unwrap();
        // Seconds 1 to 5 backwards: white and loud first, then black and quiet from two seconds on.
        let r = bake::run(&m, 1.0, 4.0, Bake::Reverse, &dir.join("made")).unwrap();
        let rm = probe(&r, 2).unwrap();
        assert!((rm.duration - 4.0).abs() < 0.15 && rm.has_audio, "lasts {}", rm.duration);
        close(pixel(&r, 1.8, 50, 90), [255; 3]);
        close(pixel(&r, 2.2, 50, 90), [0; 3]);
        let pcm = read_mono(&r).unwrap();
        let loud = |a: f64, b: f64| pcm[(a * 11025.0) as usize..(b * 11025.0) as usize].iter().any(|s| s.unsigned_abs() > 3000);
        assert!(loud(0.2, 1.8) && !loud(2.2, 3.5));
        let s = bake::run(&m, 0.0, 2.0, Bake::Steady, &dir.join("made")).unwrap();
        assert!((probe(&s, 3).unwrap().duration - 2.0).abs() < 0.15);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The average colour of the picture in each ninth of the frame, as NV12 brightness.
    fn ninths(comp: &mut Compositor, p: &Project, t: f64) -> [f64; 9] {
        comp.render(p, t, 192, 108, true);
        let data = comp.snapshot().unwrap().read().unwrap();
        std::array::from_fn(|i| {
            let (cx, cy) = (i % 3, i / 3);
            let sum: u64 = (0..36).flat_map(|y| (0..64).map(move |x| (x, y))).map(|(x, y)| data[(cy * 36 + y) * 192 + cx * 64 + x] as u64).sum();
            sum as f64 / (36.0 * 64.0)
        })
    }
    fn differ(a: [f64; 9], b: [f64; 9]) -> f64 {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max)
    }
    fn still_life() -> Project {
        let mut p = Project { width: 192, height: 108, ..Default::default() };
        p.tracks[0].insert(Clip::new(1, Source::Sample(0), 0.0, 4.0));
        p
    }

    #[test]
    fn every_filter_and_effect_does_something() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = still_life();
        let plain = ninths(&mut comp, &p, 1.3);
        assert!(plain.iter().all(|v| *v > 20.0));
        for (name, _) in crate::presets::FILTERS {
            p.clip_mut(1).unwrap().look = Look { filter: Some(Filter { name: name.into(), amount: 1.0 }), ..Default::default() };
            let d = differ(plain, ninths(&mut comp, &p, 1.3));
            assert!(d > 0.4, "{name} changes the picture by {d}");
        }
        for kind in EffectKind::ALL {
            p.clip_mut(1).unwrap().look = Look { effects: vec![Effect { kind: *kind, amount: 0.8, speed: 1.0 }], ..Default::default() };
            // Some come and go.
            let d = (0..12).map(|i| differ(plain, ninths(&mut comp, &p, 0.5 + i as f64 * 0.21))).fold(0.0, f64::max);
            assert!(d > 0.25, "{kind:?} changes the picture by {d}");
            let seen = ninths(&mut comp, &p, 1.3);
            assert!(seen.iter().any(|v| *v > 24.0), "{kind:?} leaves the picture black");
        }
    }

    #[test]
    fn transitions_start_at_one_picture_and_end_at_the_other() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = still_life();
        p.tracks[0].insert(Clip::new(2, Source::Sample(1), 4.0, 4.0));
        let (a, b) = (ninths(&mut comp, &p, 3.9), ninths(&mut comp, &p, 7.0));
        for kind in TransitionKind::ALL {
            p.clip_mut(2).unwrap().transition = Some(Transition::new(*kind, 1.0));
            let start = differ(a, ninths(&mut comp, &p, 4.001));
            let end = differ(b, ninths(&mut comp, &p, 5.0));
            let mid = ninths(&mut comp, &p, 4.45);
            assert!(start < 4.0, "{kind:?} starts {start} away from the first picture");
            assert!(end < 1.0, "{kind:?} ends {end} away from the second picture");
            // A strobe is always fully one or the other.
            let between = differ(a, mid) > 1.0 && differ(b, mid) > 1.0;
            assert!(between || *kind == TransitionKind::Strobe, "{kind:?} does nothing");
        }
    }

    #[test]
    fn transitions_never_show_the_edges() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = Project { width: 192, height: 108, ..Default::default() };
        let white = |id, start| Clip::new(id, Source::Fill(Fill { top: [255; 4], bottom: [255; 4], aspect: None }), start, 4.0);
        p.tracks[0].insert(white(1, 0.0));
        p.tracks[0].insert(white(2, 4.0));
        use TransitionKind as T;
        for kind in [T::PullOut, T::Shake, T::Swing, T::Stretch, T::WhipUp, T::SlideRight, T::SlideDown] {
            p.clip_mut(2).unwrap().transition = Some(Transition::new(kind, 1.0));
            for i in 1..20 {
                let n = ninths(&mut comp, &p, 4.0 + i as f64 / 20.0);
                let dark = n.into_iter().fold(255.0, f64::min);
                // White is 235 here. Where two pictures meet, one soft line of pixels is fine.
                assert!(dark > 230.0, "{kind:?} shows black at {i}: {n:?}");
            }
        }
    }

    #[test]
    fn clips_can_be_wider_than_they_are() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = Project { width: 192, height: 108, ..Default::default() };
        p.tracks[0].insert(Clip::new(1, Source::Fill(Fill { top: [255; 4], bottom: [255; 4], aspect: None }), 0.0, 4.0));
        let c = p.clip_mut(1).unwrap();
        c.scale.base = 1.0 / 3.0;
        c.wide.put_key(0.0, 1.0, 1e-3);
        c.wide.put_key(2.0, 3.0, 1e-3);
        let lit = |n: [f64; 9]| n.map(|v| v > 200.0);
        let (x, o) = (true, false);
        assert_eq!(lit(ninths(&mut comp, &p, 0.0)), [o, o, o, o, x, o, o, o, o]);
        assert_eq!(lit(ninths(&mut comp, &p, 3.0)), [o, o, o, x, x, x, o, o, o]);
    }

    #[test]
    fn blends_tables_and_wheels_change_colours() {
        let dir = scratch("blends");
        let mut comp = Compositor::headless().unwrap();
        let fill = |id, v: u8| Clip::new(id, Source::Fill(Fill { top: [v, v, v, 255], bottom: [v, v, v, 255], aspect: None }), 0.0, 1.0);
        let mut p = Project { width: 192, height: 108, ..Default::default() };
        p.tracks[0].insert(fill(1, 102)); // 0.4
        p.tracks[1].insert(fill(2, 179)); // 0.7
        let mut gray = |p: &Project| {
            let out = dir.join("x.png");
            still(p, 0.5, &out, &mut comp).unwrap();
            pixel(&out, 0.0, 90, 50)
        };
        let grey = |v: f64| [(v * 255.0) as u8; 3];
        let wanted = [(Blend::Overlay, 0.56), (Blend::SoftLight, 0.496), (Blend::HardLight, 0.64), (Blend::ColorDodge, 1.0), (Blend::ColorBurn, 0.143), (Blend::LinearBurn, 0.1), (Blend::Difference, 0.3)];
        assert_eq!(wanted.len() + Blend::SIMPLE, Blend::ALL.len());
        for (blend, want) in wanted {
            p.tracks[1].clips[0].look.blend = blend;
            close(gray(&p), grey(want));
        }
        p.tracks[1].clips.clear();
        // A table that swaps dark and bright, with the red left out.
        let mut cube = "LUT_3D_SIZE 2\n".to_string();
        for i in 0..8 {
            cube += &format!("0 {} {}\n", 1 - (i >> 1 & 1), 1 - (i >> 2 & 1));
        }
        std::fs::write(dir.join("a.cube"), cube).unwrap();
        p.tracks[0].clips[0].look.lut = Some(Lut { path: dir.join("a.cube"), amount: 1.0 });
        close(gray(&p), [0, 153, 153]);
        p.tracks[0].clips[0].look.lut = Some(Lut { path: dir.join("gone.cube"), amount: 1.0 });
        close(gray(&p), [102; 3]);
        let look = &mut p.tracks[0].clips[0].look;
        look.lut = None;
        look.wheels[1] = [1.0, 0.0, 0.0]; // towards red
        let [r, g, b] = gray(&p);
        assert!(r > 130 && g < 100 && b < 100, "{r} {g} {b}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_mask_hides_something() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = Project { width: 192, height: 108, ..Default::default() };
        p.tracks[0].insert(Clip::new(1, Source::Fill(Fill { top: [255; 4], bottom: [255; 4], aspect: None }), 0.0, 1.0));
        let mut seen: Vec<[f64; 9]> = vec![];
        for shape in [MaskShape::Circle, MaskShape::Box, MaskShape::Half, MaskShape::Strip, MaskShape::Heart, MaskShape::Star] {
            p.tracks[0].clips[0].look.mask = Some(Mask { shape, x: 0.0, y: 0.0, w: 0.5625, h: 0.9, turn: 0.0, feather: 0.0, invert: false });
            let n = ninths(&mut comp, &p, 0.5);
            assert!(n[4] > 100.0 && n.iter().any(|v| *v < 225.0), "{shape:?} {n:?}");
            assert!(seen.iter().all(|s| differ(*s, n) > 1.0), "{shape:?} looks like another");
            seen.push(n);
        }
    }

    #[test]
    fn finds_scenes_and_loudness() {
        let dir = scratch("scenes");
        let m = probe(&turning(&dir), 1).unwrap();
        let cuts = crate::bake::scenes(&m, 1.0, 4.0).unwrap();
        assert!(cuts.len() == 1 && (cuts[0] - 3.0).abs() < 0.05, "{cuts:?}");
        assert_eq!(crate::bake::loudness(&m, 0.0, 2.0).unwrap(), None);
        let loud = crate::bake::loudness(&m, 3.2, 2.5).unwrap().unwrap();
        assert!((-16.0..-5.0).contains(&loud), "{loud}");
        // At double speed the cut comes sooner.
        let mut p = Project::default();
        p.media = vec![m];
        let mut c = Clip::new(2, Source::Media(1), 1.0, 2.0);
        (c.src_in, c.speed.base) = (1.0, 2.0);
        p.tracks[0].insert(c);
        assert_eq!(p.cut_at(2, &cuts), 2);
        assert!((p.tracks[0].clips[1].start - 2.0).abs() < 0.04, "{}", p.tracks[0].clips[1].start);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn animations_end_at_rest() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = still_life();
        p.clip_mut(1).unwrap().scale.base = 0.5;
        let plain = ninths(&mut comp, &p, 2.0);
        for kind in MotionKind::ALL {
            let m = Some(Motion { kind: *kind, dur: 1.0 });
            (p.clip_mut(1).unwrap().enter, p.clip_mut(1).unwrap().leave) = (m, m);
            assert!(differ(plain, ninths(&mut comp, &p, 2.0)) < 0.5, "{kind:?} does not come to rest");
            // Some only mean something for text.
            if !kind.wordy() {
                assert!(differ(plain, ninths(&mut comp, &p, 0.1)) > 1.0, "{kind:?} does nothing going in");
                assert!(differ(plain, ninths(&mut comp, &p, 3.9)) > 1.0, "{kind:?} does nothing going out");
            }
        }
    }

    #[test]
    fn words_come_and_light_up_one_at_a_time() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = Project { width: 192, height: 108, ..Default::default() };
        let t = Text { content: "MMMM MMMM".into(), size: 260.0, shadow: false, ..Default::default() };
        let mut c = Clip::new(1, Source::Text(t), 0.0, 4.0);
        c.enter = Some(Motion { kind: MotionKind::Words, dur: 2.0 });
        p.tracks[0].insert(c);
        // The middle row, to the left and the right.
        let mut sides = |p: &Project, t| {
            let n = ninths(&mut comp, p, t);
            (n[3], n[5])
        };
        let (half, all) = (sides(&p, 0.5), sides(&p, 1.5));
        assert!(half.0 > 30.0 && half.1 < 17.0, "the second word comes later: {half:?}");
        assert!(all.1 > 30.0);
        let c = p.clip_mut(1).unwrap();
        (c.enter, c.cycle) = (None, Some(Cycle { kind: CycleKind::Spoken, speed: 1.0 }));
        if let Source::Text(t) = &mut c.source {
            t.lit_color = [0, 0, 0, 255];
        }
        let (early, late) = (sides(&p, 0.5), sides(&p, 3.5));
        assert!(early.0 < 17.0 && early.1 > 30.0 && late.0 > 30.0 && late.1 < 17.0, "{early:?} {late:?}");
    }

    #[test]
    fn adjustments_stickers_and_backgrounds_show() {
        let mut comp = Compositor::headless().unwrap();
        let mut p = still_life();
        let plain = ninths(&mut comp, &p, 1.0);
        let mut c = Clip::new(2, Source::Adjust, 0.0, 4.0);
        c.look.brightness = -1.0;
        p.tracks[1].insert(c);
        let dark = ninths(&mut comp, &p, 1.0);
        assert!(plain.iter().zip(dark).all(|(a, b)| b < a - 10.0), "an adjustment layer darkens everything behind it");
        // In front of the adjustment, so untouched by it.
        p.tracks.push(Track::new(TrackKind::Video));
        p.tracks[3].insert(Clip::new(3, Source::Fill(Fill { top: [255; 4], bottom: [255; 4], aspect: Some(1.0) }), 0.0, 4.0));
        assert!(ninths(&mut comp, &p, 1.0)[4] > dark[4] + 60.0);
        p.tracks[3].clips.clear();
        p.tracks[3].insert(Clip::new(4, Source::Sticker("\u{1F602}".into()), 0.0, 4.0));
        assert!(ninths(&mut comp, &p, 1.0)[4] > dark[4] + 15.0, "the emoji shows");
        let empty = Project { width: 192, height: 108, background: [255; 3], ..Default::default() };
        assert!(ninths(&mut comp, &empty, 0.0).iter().all(|v| *v > 225.0));
    }

    #[test]
    fn blurred_background_gif_and_sound_files() {
        let dir = scratch("kinds");
        let mut p = Project { width: 180, height: 320, background_blur: true, ..Default::default() };
        p.media = vec![probe(&turning(&dir), 1).unwrap()];
        p.tracks[0].insert(Clip::new(2, Source::Media(1), 0.0, 5.0));
        let png = dir.join("still.png");
        still(&p, 4.5, &png, &mut Compositor::headless().unwrap()).unwrap();
        let top = pixel(&png, 0.0, 90, 20)[0];
        assert!((120..250).contains(&top), "above a white picture there is a dimmer copy of it, not {top}");
        for name in ["out.gif", "out.mp3"] {
            let s = Settings { path: dir.join(name), width: 90, height: 160, encoder: "libx264".into(), quality: 20 };
            run(&p, &s, &mut Compositor::headless().unwrap(), &Default::default()).unwrap();
            let m = probe(&s.path, 9).unwrap();
            assert!((m.duration - 5.0).abs() < 0.2, "{name} lasts {}", m.duration);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_transition_shows_between_two_halves_of_one_video() {
        let dir = scratch("split");
        // Gets brighter all the time, so every moment can be told apart.
        let v = "color=black:s=320x180:r=30:d=6,geq=lum='40+T*28':cb=128:cr=128";
        let file = make(&dir, "ramp.mp4", &["-f", "lavfi", "-i", v, "-pix_fmt", "yuv420p"]);
        let mut p = Project { width: 320, height: 180, ..Default::default() };
        p.media = vec![probe(&file, 1).unwrap()];
        p.tracks[0].insert(Clip::new(2, Source::Media(1), 0.0, 5.0));
        p.next_id = 10;
        let right = p.split(2, 3.0).unwrap();
        p.set_transition(right, Some(Transition::new(TransitionKind::Wipe, 1.0)));
        assert_eq!(p.duration(), 4.0);
        let out = dir.join("out.mp4");
        export(&p, &out);
        // Halfway, the left of the picture is already a second further into the video than the right.
        let (l, r) = (pixel(&out, 2.5, 30, 90)[0] as i32, pixel(&out, 2.5, 290, 90)[0] as i32);
        assert!((20..50).contains(&(l - r)), "left {l}, right {r}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn one_colour_changes_by_itself() {
        let dir = scratch("hsl");
        let file = make(&dir, "two.mp4", &["-f", "lavfi", "-i", "color=red:s=160x180:d=1,pad=320:180:0:0:blue", "-pix_fmt", "yuv420p"]);
        let mut p = Project { width: 320, height: 180, ..Default::default() };
        p.media = vec![probe(&file, 1).unwrap()];
        p.tracks[0].insert(Clip::new(2, Source::Media(1), 0.0, 1.0));
        p.clip_mut(2).unwrap().look.hsl[0] = [1.0, 0.0, 0.0];
        let out = dir.join("out.mp4");
        export(&p, &out);
        let (l, r) = (pixel(&out, 0.5, 80, 90), pixel(&out, 0.5, 240, 90));
        assert!(l[1] > 90 && l[0] > 180, "red turned orange: {l:?}");
        assert!(r[2] > 200 && r[0] < 40 && r[1] < 40, "blue stayed: {r:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn things_can_be_followed() {
        let dir = scratch("follow");
        // A patterned square that goes right and down over a plain background.
        let filter = "color=gray:s=640x360:r=30:d=3[b];smptebars=s=64x64:r=30:d=3[s];[b][s]overlay=x='100+100*t':y='60+50*t'";
        let file = make(&dir, "moving.mp4", &["-filter_complex", filter, "-pix_fmt", "yuv420p"]);
        let mut p = Project { width: 640, height: 360, ..Default::default() };
        p.media = vec![probe(&file, 1).unwrap()];
        p.tracks[0].insert(Clip::new(2, Source::Media(1), 0.0, 3.0));
        let mut c = Clip::new(3, Source::Sticker("x".into()), 0.5, 2.5);
        // Where the square is after a second.
        (c.x.base, c.y.base) = (232.0 / 640.0 - 0.5, 142.0 / 360.0 - 0.5);
        p.tracks[1].insert(c);
        let path = crate::track::follow(&p, 3, 1.0, &mut Compositor::headless().unwrap()).unwrap();
        assert!(path.lost.is_none());
        let end = path.points.last().unwrap();
        let (x, y) = (232.0 + 100.0 * (end.0 - 1.0), 142.0 + 50.0 * (end.0 - 1.0));
        assert!((end.1 - (x / 640.0 - 0.5)).abs() < 0.01 && (end.2 - (y / 360.0 - 0.5)).abs() < 0.015, "{end:?}, not {x} {y}");
        let local: Vec<_> = path.points.iter().map(|p| (p.0 - 0.5, p.1, p.2)).collect();
        let short = crate::track::simpler(&local, 0.0015);
        assert!(short.len() < 12, "a straight line needs few keyframes, not {}", short.len());
        let c = p.clip_mut(3).unwrap();
        c.go_along(&short);
        assert!((c.x.at(1.5) - (332.0 / 640.0 - 0.5)).abs() < 0.01, "{}", c.x.at(1.5));
        // Nothing to hold on to on the plain part.
        (c.x, c.y) = (Anim::new(0.4), Anim::new(0.4));
        assert!(crate::track::follow(&p, 3, 1.0, &mut Compositor::headless().unwrap()).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn slow_motion_can_be_smoothed() {
        let dir = scratch("smooth");
        let file = make(&dir, "ten.mp4", &["-f", "lavfi", "-i", "testsrc2=s=160x90:r=10:d=1", "-pix_fmt", "yuv420p"]);
        let m = probe(&file, 1).unwrap();
        let out = crate::bake::run(&m, 0.0, 1.0, crate::bake::Bake::Smooth(40), &dir).unwrap();
        let count = std::process::Command::new("ffprobe").args(["-v", "error", "-count_frames", "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"]).arg(&out).output().unwrap();
        let n: u32 = String::from_utf8_lossy(&count.stdout).trim().parse().unwrap();
        assert!(n > 30, "only {n} pictures in a second");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn curves_bend_the_colours() {
        let dir = scratch("curves");
        let file = make(&dir, "gray.mp4", &["-f", "lavfi", "-i", "color=0x808080:s=320x180:d=1", "-pix_fmt", "yuv420p"]);
        let mut p = Project { width: 320, height: 180, ..Default::default() };
        p.media = vec![probe(&file, 1).unwrap()];
        p.tracks[0].insert(Clip::new(2, Source::Media(1), 0.0, 1.0));
        let out = dir.join("out.mp4");
        let mut look = |curves| {
            p.clip_mut(2).unwrap().look.curves = curves;
            export(&p, &out);
            pixel(&out, 0.5, 100, 90).map(|v| v as i32)
        };
        let mut all = [[0.0; 5]; 4];
        all[0][2] = 0.2;
        let up = look(all);
        assert!(up.iter().all(|v| (170..190).contains(v)), "everything brighter: {up:?}");
        let mut red = [[0.0; 5]; 4];
        red[1][2] = 0.2;
        let r = look(red);
        assert!(r[0] > 165 && r[1] < 145 && r[2] < 145, "only red: {r:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn moved_files_are_found_again() {
        let dir = scratch("find");
        let deep = dir.join("some/where/else");
        std::fs::create_dir_all(&deep).unwrap();
        let file = make(&deep, "Holiday.MP4", &["-f", "lavfi", "-i", "color=red:s=64x64:d=1", "-pix_fmt", "yuv420p"]);
        make(&dir, "other.mp4", &["-f", "lavfi", "-i", "color=red:s=64x64:d=1", "-pix_fmt", "yuv420p"]);
        let lost = |id, name: &str| Media { id, path: format!("Z:/gone/{name}").into(), ..probe(&file, 1).unwrap() };
        let found = crate::ffmpeg::find(&dir, &[lost(5, "holiday.mp4"), lost(6, "never.mp4")]);
        assert_eq!(found.iter().map(|m| (m.id, m.path.clone())).collect::<Vec<_>>(), [(5, file)]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn huge_text_is_as_big_in_every_export() {
        let dir = scratch("huge");
        let words = Text { content: "I".into(), size: 800.0, shadow: false, ..Default::default() };
        let mut p = Project { width: 320, height: 180, ..Default::default() };
        p.tracks[0].insert(Clip::new(2, Source::Text(words), 0.0, 1.0));
        p.clip_mut(2).unwrap().scale.base = 5.0;
        let shares = [(320, 180), (1920, 1080)].map(|(w, h)| {
            (p.width, p.height) = (w, h);
            let out = dir.join("out.mp4");
            export(&p, &out);
            // How much of the middle line is white.
            let white = (0..40).filter(|i| pixel(&out, 0.5, w * i / 40, h / 2)[0] > 128).count();
            white as i32
        });
        assert!(shares[0] > 5 && (shares[0] - shares[1]).abs() <= 2, "{shares:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}

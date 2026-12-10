//! Renders the timeline to a video file.
use crate::audio;
use crate::ffmpeg::command;
use crate::model::Project;
use crate::render::{Compositor, Snapshot};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// FFmpeg encoder names, best first, with what to call them.
pub const ENCODERS: [(&str, &str); 6] = [
    ("libx264", "H.264 (processor)"),
    ("libx265", "H.265 (processor)"),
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
    let (w, h) = (s.width & !1, s.height & !1);
    let mut c = command("ffmpeg");
    c.args(["-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "nv12", "-s", &format!("{w}x{h}"), "-r", &p.fps.to_string(), "-i", "pipe:0"]);
    let filter = audio::write_filter(&audio::mix(p, 0.0, 1, &mut c)).map_err(|e| e.to_string())?;
    c.arg("-/filter_complex").arg(&filter);
    let q = s.quality.to_string();
    c.args(["-map", "0:v", "-map", "[mix]", "-vf", "format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709", "-c:v", &s.encoder]);
    match s.encoder.as_str() {
        "h264_amf" => c.args(["-rc", "cqp", "-qp_i", &q, "-qp_p", &q, "-quality", "quality"]),
        "h264_nvenc" => c.args(["-rc", "vbr", "-cq", &q, "-preset", "p5"]),
        "h264_qsv" => c.args(["-global_quality", &q]),
        "h264_videotoolbox" => c.args(["-q:v", &(100 - s.quality * 2).to_string()]),
        _ => c.args(["-crf", &q, "-preset", "medium"]),
    };
    if s.encoder == "libx265" {
        c.args(["-tag:v", "hvc1"]); // or Apple players refuse it
    }
    c.args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"]);
    c.args(["-c:a", "aac", "-b:a", "256k", "-t", &format!("{:.6}", frames as f64 / p.fps as f64), "-movflags", "+faststart"]);
    // Only a finished export gets the real name.
    let part = s.path.with_extension("part.mp4");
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
        b.transition = Some(Transition { kind: TransitionKind::Crossfade, dur: 1.0 });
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
}

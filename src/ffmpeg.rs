//! Finding and talking to FFmpeg: probing files, reading frames, reading sound.
use crate::model::{Media, MediaKind};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::Instant;

pub fn command(tool: &str) -> Command {
    let exe = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(&exe))).filter(|p| p.exists());
    let mut c = Command::new(beside.unwrap_or_else(|| PathBuf::from(&exe)));
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c
}

/// None when both tools run, otherwise what to tell the user.
pub fn missing() -> Option<String> {
    let bad: Vec<_> = ["ffmpeg", "ffprobe"]
        .into_iter()
        .filter(|t| !command(t).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()))
        .collect();
    (!bad.is_empty()).then(|| format!("{} not found. Install FFmpeg (winget install ffmpeg) and restart.", bad.join(" and ")))
}

pub fn probe(path: &Path, id: u64) -> Result<Media, String> {
    let out = command("ffprobe")
        .args(["-v", "error", "-of", "json", "-show_streams", "-show_format"])
        .arg(path)
        .output()
        .map_err(|e| format!("could not run ffprobe: {e}"))?;
    let j: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let empty = vec![];
    let streams = j["streams"].as_array().unwrap_or(&empty);
    // Cover art in music files shows up as a video stream.
    let video = streams.iter().find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
    let audio = streams.iter().any(|s| s["codec_type"] == "audio");
    let num = |v: &serde_json::Value| v.as_str().and_then(|s| s.parse::<f64>().ok());
    let duration = num(&j["format"]["duration"]).unwrap_or(0.0);
    let format = j["format"]["format_name"].as_str().unwrap_or("");
    let still = format.ends_with("_pipe") || format == "image2";
    let kind = match (video, audio) {
        (Some(_), _) if still => MediaKind::Image,
        (Some(_), _) => MediaKind::Video,
        (None, true) => MediaKind::Audio,
        _ => return Err("there is no picture or sound in this file".into()),
    };
    if kind != MediaKind::Image && duration <= 0.0 {
        return Err("could not tell how long this file is".into());
    }
    let dim = |k: &str| video.and_then(|v| v[k].as_u64()).unwrap_or(0) as u32;
    let (mut width, mut height) = (dim("width"), dim("height"));
    let turned = video.and_then(|v| v["side_data_list"].as_array()).into_iter().flatten().find_map(|s| s["rotation"].as_f64());
    if turned.is_some_and(|r| (r.abs() - 90.0).abs() < 1.0 || (r.abs() - 270.0).abs() < 1.0) {
        std::mem::swap(&mut width, &mut height);
    }
    if kind != MediaKind::Audio && (width == 0 || height == 0) {
        return Err("could not read the picture size".into());
    }
    let untagged = video.is_some_and(|v| v["color_space"].as_str().is_none_or(|c| c == "unknown"));
    let assume_bt709 = kind == MediaKind::Video && untagged && height.min(width) >= 720;
    let format = video.and_then(|v| v["pix_fmt"].as_str()).unwrap_or("");
    let alpha = ["yuva", "rgba", "bgra", "argb", "abgr", "gbrap", "ya8", "ya16", "pal8"].iter().any(|a| format.starts_with(a));
    Ok(Media { alpha, id, path: path.to_owned(), kind, duration, width, height, has_audio: audio, assume_bt709 })
}

/// Looks through a folder and everything in it for files with the same names as these.
pub fn find(dir: &Path, missing: &[Media]) -> Vec<Media> {
    let mut left: Vec<&Media> = missing.iter().collect();
    let mut found = vec![];
    let (mut dirs, mut seen) = (std::collections::VecDeque::from([dir.to_owned()]), 0);
    while let Some(dir) = dirs.pop_front() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            seen += 1;
            // shortcut: gives up after this many files, raise it if somebody's drive is bigger
            if left.is_empty() || seen > 500_000 {
                return found;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push_back(e.path());
                continue;
            }
            let name = e.file_name().to_string_lossy().to_lowercase();
            left.retain(|m| {
                let new = (m.name().to_lowercase() == name).then(|| probe(&e.path(), m.id).ok()).flatten();
                let still_gone = new.is_none();
                found.extend(new);
                still_gone
            });
        }
    }
    found
}

/// What a decoder was opened for. A different answer means it has to be reopened.
#[derive(Clone, PartialEq)]
pub struct DecodeSpec {
    pub media: Media,
    pub src_in: f64,
    pub speed: crate::model::Anim,
    pub fps: u32,
    pub w: u32,
    pub h: u32,
}

/// Decoder threads that have not finished yet.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Waits for decoders to put their FFmpeg away, so none is left running.
pub fn wait_for_decoders() {
    let since = Instant::now();
    while RUNNING.load(Ordering::SeqCst) > 0 && since.elapsed().as_secs() < 2 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Reads one clip's frames, resampled to the project frame rate, on its own thread.
pub struct Decoder {
    pub spec: DecodeSpec,
    rx: Receiver<Vec<u8>>,
    next: i64,
    opened: Instant,
    started: bool,
}
impl DecodeSpec {
    /// Plain video comes as NV12, which is much less to move around than RGBA.
    pub fn nv12(&self) -> bool {
        self.media.kind == MediaKind::Video && !self.media.alpha
    }
    fn frame_bytes(&self) -> usize {
        let pixels = (self.w * self.h) as usize;
        if self.nv12() { pixels * 3 / 2 } else { pixels * 4 }
    }
}
impl Decoder {
    pub fn open(spec: DecodeSpec, first: i64) -> Self {
        let (tx, rx) = sync_channel(4);
        let s = spec.clone();
        RUNNING.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            decode(s, first, tx);
            RUNNING.fetch_sub(1, Ordering::SeqCst);
        });
        Self { spec, rx, next: first, opened: Instant::now(), started: false }
    }

    /// Whether frame `k` is something this decoder can still reach without seeking.
    pub fn can_reach(&self, k: i64) -> bool {
        k >= self.next - 1 && k < self.next + self.spec.fps as i64 * 2
    }
    /// Has not got as far as frame `k` yet.
    pub fn is_behind(&self, k: i64) -> bool {
        self.next <= k
    }
    /// Still waiting for a first frame: reopening now would only throw that work away.
    pub fn is_warming_up(&self) -> bool {
        !self.started && self.opened.elapsed().as_millis() < 400
    }
    /// The newest frame up to `k`, if there is one that was not handed out before.
    pub fn advance(&mut self, k: i64, wait: bool) -> Option<Vec<u8>> {
        let mut newest = None;
        while self.next <= k {
            let got = if wait { self.rx.recv().map_err(|_| TryRecvError::Disconnected) } else { self.rx.try_recv() };
            match got {
                Ok(f) => {
                    self.started = true;
                    self.next += 1;
                    newest = Some(f);
                }
                Err(TryRecvError::Empty) => break,
                // The file ended. Keep counting so the last frame is held.
                Err(TryRecvError::Disconnected) => self.next = k + 1,
            }
        }
        newest
    }
}

fn decode(s: DecodeSpec, first: i64, tx: SyncSender<Vec<u8>>) {
    let start = first as f64 / s.fps as f64;
    let from = s.src_in + s.speed.travelled(start);
    let mut c = command("ffmpeg");
    c.args(["-v", "error"]);
    if s.media.kind == MediaKind::Video {
        // Hardware decoding is slower to start, so only use it where it pays off.
        if s.media.width.max(s.media.height) > 1920 {
            c.args(["-hwaccel", "auto"]);
        } else {
            // Every thread holds frames of its own; four keep up with HD easily.
            c.args(["-threads", "4"]);
        }
        // Seeking past the end gives no frame at all; the last one is the right answer.
        c.args(["-ss", &format!("{:.6}", from.min(s.media.duration - 0.1).max(0.0))]);
    }
    let matrix = if s.media.assume_bt709 { ":in_color_matrix=bt709" } else { "" };
    let (format, matrix) = if s.nv12() { ("nv12", format!("{matrix}:out_color_matrix=bt709:out_range=tv")) } else { ("rgba", matrix.into()) };
    // When each moment of the file is due on the timeline.
    let pieces = s.speed.pieces(start, f64::INFINITY);
    let due = pieces.iter().enumerate().rev().fold(String::new(), |later, (i, p)| {
        let this = format!("{:.6}+(T-{:.6})/{:.6}", p.at - start, p.src - pieces[0].src, p.speed);
        match pieces.get(i + 1) {
            Some(next) => format!("if(lt(T-STARTT,{:.6}),{this},{later})", next.src - pieces[0].src),
            None => this,
        }
    });
    let due = due.replace("(T-", "(T-STARTT-");
    let vf = format!("setpts='({due})/TB',fps={},scale={}:{}:flags=bilinear{matrix}", s.fps, s.w, s.h);
    c.arg("-i").arg(&s.media.path);
    c.args(["-map", "0:v:0", "-an", "-sn", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", format, "pipe:1"]);
    let Ok(mut child) = c.stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
    let mut pipe = child.stdout.take().unwrap();
    let mut buf = vec![0; s.frame_bytes()];
    while pipe.read_exact(&mut buf).is_ok() && tx.send(buf.clone()).is_ok() {}
    child.kill().ok();
    child.wait().ok();
}

/// Decodes the whole soundtrack to 11 kHz mono, for waveforms and beats.
pub const WAVE_RATE: usize = 11025;
pub fn read_mono(path: &Path) -> Option<Vec<i16>> {
    let out = command("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-ac", "1", "-ar", &WAVE_RATE.to_string(), "-f", "s16le", "pipe:1"])
        .output()
        .ok()?;
    Some(out.stdout.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
}

/// One small RGBA picture from the middle of a file, for the media list.
pub fn thumbnail(m: &Media, at: f64, w: u32, h: u32) -> Option<Vec<u8>> {
    let mut c = command("ffmpeg");
    c.args(["-v", "error"]);
    if m.kind == MediaKind::Video {
        c.args(["-ss", &format!("{at:.3}")]);
    }
    let fit = format!("scale={w}:{h}:force_original_aspect_ratio=increase:flags=bilinear,crop={w}:{h}");
    let out = c.arg("-i").arg(&m.path).args(["-map", "0:v:0", "-frames:v", "1", "-vf", &fit, "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]).output().ok()?;
    (out.stdout.len() == (w * h * 4) as usize).then_some(out.stdout)
}

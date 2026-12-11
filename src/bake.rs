//! Changes that need the whole clip at once, so they make a new file.
use crate::ffmpeg::command;
use crate::model::Media;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bake {
    Reverse,
    Steady,
    /// Enough new pictures in between for this many a second.
    Smooth(u32),
}

/// Makes the new file in `dir` from `len` seconds of `m`, starting at `from`.
pub fn run(m: &Media, from: f64, len: f64, what: Bake, dir: &Path) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let stem = m.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let word = match what {
        Bake::Reverse => "reversed",
        Bake::Steady => "steady",
        Bake::Smooth(_) => "smooth",
    };
    let dir = dir.join(stamp.to_string());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = dir.join(format!("{stem} {word}.mkv"));
    // FFmpeg runs inside a folder of its own, because filters trip over Windows paths.
    let work = std::env::temp_dir().join(format!("offcut-bake-{stamp}"));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let source = m.path.canonicalize().map_err(|_| "the file is missing".to_string())?;
    let len = len.min(m.duration - from);
    let result = match what {
        Bake::Reverse => reverse(&source, from, len, &work, &out),
        Bake::Steady => steady(&source, from, len, &work, &out),
        Bake::Smooth(fps) => smooth(&source, from, len, fps, &work, &out),
    };
    std::fs::remove_dir_all(&work).ok();
    if result.is_err() {
        std::fs::remove_dir_all(&dir).ok();
    }
    result.map(|()| out)
}

/// One picture out of a video.
pub fn still(m: &Media, at: f64, dir: &Path) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = dir.join(stamp.to_string());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = m.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let out = dir.join(format!("{stem} frozen.png"));
    let mut c = command("ffmpeg");
    c.args(["-y", "-v", "error", "-ss", &format!("{:.6}", at.min(m.duration - 0.1).max(0.0)), "-i"]).arg(&m.path);
    if m.assume_bt709 {
        c.args(["-vf", "scale=in_color_matrix=bt709"]);
    }
    c.args(["-frames:v", "1"]).arg(&out);
    go(c)?;
    out.exists().then_some(out).ok_or_else(|| "there is no picture there".into())
}

/// How loud a stretch of a file is, in LUFS. Nothing when it is silent.
pub fn loudness(m: &Media, from: f64, len: f64) -> Result<Option<f64>, String> {
    let mut c = command("ffmpeg");
    c.args(["-hide_banner", "-nostats", "-ss", &format!("{from:.6}"), "-t", &format!("{len:.6}"), "-i"]).arg(&m.path);
    let said = heard(c.args(["-vn", "-af", "ebur128=framelog=quiet", "-f", "null", "-"]))?;
    // The summary comes last.
    let loud = said.lines().rev().find_map(|l| l.trim().strip_prefix("I:")?.trim().strip_suffix("LUFS")?.trim().parse::<f64>().ok());
    loud.map(|l| Some(l).filter(|l| *l > -60.0)).ok_or_else(|| "could not tell how loud it is".into())
}

/// Where a stretch of a video cuts to something else, in file seconds.
pub fn scenes(m: &Media, from: f64, len: f64) -> Result<Vec<f64>, String> {
    let mut c = command("ffmpeg");
    c.args(["-hide_banner", "-nostats", "-ss", &format!("{from:.6}"), "-t", &format!("{len:.6}"), "-i"]).arg(&m.path);
    let said = heard(c.args(["-an", "-vf", "scale=320:-2,select='gt(scene,0.3)',showinfo", "-f", "null", "-"]))?;
    let times = said.lines().filter_map(|l| l.split_once("pts_time:")?.1.split_whitespace().next()?.parse::<f64>().ok());
    Ok(times.map(|t| from + t).collect())
}

/// What FFmpeg says while it runs.
fn heard(c: &mut Command) -> Result<String, String> {
    let out = c.output().map_err(|e| format!("could not run ffmpeg: {e}"))?;
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() { Ok(said) } else { Err(said.lines().last().unwrap_or("ffmpeg failed").into()) }
}

fn go(mut c: Command) -> Result<(), String> {
    let out = c.output().map_err(|e| format!("could not run ffmpeg: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("ffmpeg failed").to_string())
}

fn ffmpeg(source: &Path, from: f64, len: f64, work: &Path) -> Command {
    let mut c = command("ffmpeg");
    c.current_dir(work).args(["-y", "-v", "error", "-ss", &format!("{from:.6}"), "-t", &format!("{len:.6}"), "-i"]).arg(source);
    c
}
const KEEP: [&str; 14] = ["-map", "0:v:0", "-map", "0:a:0?", "-c:v", "libx264", "-crf", "14", "-preset", "veryfast", "-c:a", "pcm_s16le", "-f", "matroska"];

/// Turning a whole clip around would hold every frame in memory, so it goes a second at a time.
fn reverse(source: &Path, from: f64, len: f64, work: &Path, out: &Path) -> Result<(), String> {
    let mut list = String::new();
    for i in (0..len.ceil().max(1.0) as usize).rev() {
        let a = i as f64;
        let name = format!("{i}.mkv");
        let mut c = ffmpeg(source, from + a, (len - a).min(1.0), work);
        c.args(["-vf", "reverse", "-af", "areverse"]).args(KEEP).arg(&name);
        go(c)?;
        // A sliver at the end can come out with no frames in it.
        if std::fs::metadata(work.join(&name)).is_ok_and(|f| f.len() > 2000) {
            list += &format!("file {name}\n");
        }
    }
    std::fs::write(work.join("list.txt"), list).map_err(|e| e.to_string())?;
    let mut c = command("ffmpeg");
    c.current_dir(work).args(["-y", "-v", "error", "-f", "concat", "-i", "list.txt", "-map", "0", "-c", "copy"]).arg(out);
    go(c)
}

fn steady(source: &Path, from: f64, len: f64, work: &Path, out: &Path) -> Result<(), String> {
    let mut look = ffmpeg(source, from, len, work);
    look.args(["-an", "-vf", "vidstabdetect=result=shake.trf:shakiness=6", "-f", "null", "-"]);
    go(look)?;
    let mut c = ffmpeg(source, from, len, work);
    c.args(["-vf", "vidstabtransform=input=shake.trf:smoothing=30:optzoom=1:interpol=bicubic"]).args(KEEP).arg(out);
    go(c)
}

fn smooth(source: &Path, from: f64, len: f64, fps: u32, work: &Path, out: &Path) -> Result<(), String> {
    let mut c = ffmpeg(source, from, len, work);
    c.args(["-vf", &format!("minterpolate=fps={fps}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1")]).args(KEEP).arg(out);
    go(c)
}

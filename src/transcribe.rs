//! Auto captions: the project's speech, transcribed into timed lines.
//!
//! The mix is rendered to 16 kHz mono float with ffmpeg, then a bundled Python
//! script reads it and prints an SRT using faster-whisper.
use crate::audio;
use crate::captions;
use crate::ffmpeg::command;
use crate::model::Project;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

const SCRIPT: &str = include_str!("transcribe.py");

/// Transcribes the project's audio into (start, end, text) lines.
pub fn captions(p: &Project) -> Result<Vec<(f64, f64, String)>, String> {
    if p.duration() <= 0.0 {
        return Err("the timeline has no sound to caption".into());
    }
    let tmp = std::env::temp_dir();
    let pid = std::process::id();
    let audio = tmp.join(format!("offcut-asr-{pid}.f32"));
    let script = tmp.join(format!("offcut-transcribe-{pid}.py"));
    std::fs::write(&script, SCRIPT).map_err(|e| e.to_string())?;
    let clean = || {
        std::fs::remove_file(&audio).ok();
        std::fs::remove_file(&script).ok();
    };

    // Render the mix to 16 kHz mono float, which is what the model reads. No
    // video input, so the first audio input is index 0.
    let mut c = command("ffmpeg");
    c.args(["-y", "-v", "error"]);
    let graph = audio::mix(p, 0.0, 0, &mut c);
    let filter = audio::write_filter(&graph).map_err(|e| e.to_string())?;
    c.arg("-/filter_complex").arg(&filter);
    c.args(["-map", "[mix]", "-ac", "1", "-ar", "16000", "-f", "f32le"]).arg(&audio);
    let made = c.status();
    std::fs::remove_file(&filter).ok();
    match made {
        Ok(s) if s.success() => {}
        Ok(_) => {
            clean();
            return Err("could not read the audio".into());
        }
        Err(e) => {
            clean();
            return Err(format!("could not run ffmpeg: {e}"));
        }
    }

    let out = transcribe(&script, &audio);
    clean();
    let lines = captions::parse(&out?);
    if lines.is_empty() {
        return Err("no speech was found".into());
    }
    Ok(lines)
}

/// Runs the script, trying `python` then `python3`. Returns its SRT output.
fn transcribe(script: &Path, audio: &Path) -> Result<String, String> {
    let mut last = String::new();
    for py in ["python", "python3"] {
        match Command::new(py).arg(script).arg(audio).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(mut child) => {
                // Drain stderr on its own thread, or a chatty model could fill the pipe and wedge.
                let mut errpipe = child.stderr.take().unwrap();
                let errh = std::thread::spawn(move || {
                    let mut s = String::new();
                    errpipe.read_to_string(&mut s).ok();
                    s
                });
                let mut out = String::new();
                child.stdout.take().unwrap().read_to_string(&mut out).ok();
                let status = child.wait().map_err(|e| e.to_string())?;
                let err = errh.join().unwrap_or_default();
                if status.success() {
                    return Ok(out);
                }
                if err.contains("NO_WHISPER") {
                    return Err("Auto captions needs Python with faster-whisper (pip install faster-whisper).".into());
                }
                return Err(err.lines().next_back().unwrap_or("the transcriber stopped").to_string());
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("Auto captions needs Python on your PATH ({last})."))
}

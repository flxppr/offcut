//! Debug builds only: uses the editor by itself, so it can be tested without touching the mouse.
//!
//! `OFFCUT_ROBOT` names a file with one step per line:
//! `wait MS`, `click X Y`, `right X Y`, `double X Y`, `drag X Y X Y`, `key [ctrl+][shift+][alt+]NAME`, `type TEXT`, `shot FILE.png`, `import FILE` (as if dropped on the window), `export FILE.mp4`, `stats`, `quit`.
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, RawInput, pos2};
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

enum Do {
    Wait(u64),
    Events(Vec<Event>, Modifiers),
    Shot(String),
    Import(String),
    Export(String),
    Stats,
    Quit,
}

static STEPS: LazyLock<Mutex<(VecDeque<Do>, Instant)>> = LazyLock::new(|| {
    let script = std::env::var("OFFCUT_ROBOT").ok().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    Mutex::new((script.lines().flat_map(parse).collect(), Instant::now()))
});

fn parse(line: &str) -> Vec<Do> {
    let (cmd, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
    let n: Vec<f32> = rest.split(' ').filter_map(|x| x.parse().ok()).collect();
    let go = |e: Vec<Event>| Do::Events(e, Modifiers::NONE);
    let button = |x, y, pressed| Event::PointerButton { pos: pos2(x, y), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let mv = |x, y| Event::PointerMoved(pos2(x, y));
    let click = |x, y| vec![go(vec![mv(x, y)]), go(vec![button(x, y, true)]), go(vec![button(x, y, false)])];
    match cmd {
        "wait" => vec![Do::Wait(n[0] as u64)],
        "click" => click(n[0], n[1]),
        "right" => {
            let press = |pressed| Event::PointerButton { pos: pos2(n[0], n[1]), button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
            vec![go(vec![mv(n[0], n[1])]), go(vec![press(true)]), go(vec![press(false)])]
        }
        "double" => [click(n[0], n[1]), click(n[0], n[1])].into_iter().flatten().collect(),
        "drag" => {
            let mut v = vec![go(vec![mv(n[0], n[1])]), go(vec![button(n[0], n[1], true)])];
            v.extend((1..=8).map(|i| i as f32 / 8.0).map(|k| go(vec![mv(n[0] + (n[2] - n[0]) * k, n[1] + (n[3] - n[1]) * k)])));
            v.push(go(vec![button(n[2], n[3], false)]));
            v
        }
        "key" => {
            let mut m = Modifiers::NONE;
            let mut name = rest;
            while let Some((a, b)) = name.split_once('+') {
                match a {
                    "ctrl" => (m.ctrl, m.command) = (true, true),
                    "shift" => m.shift = true,
                    _ => m.alt = true,
                }
                name = b;
            }
            let key = Key::from_name(name).expect(name);
            let e = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: m };
            vec![Do::Events(vec![e(true)], m), Do::Events(vec![e(false)], m)]
        }
        "type" => vec![go(vec![Event::Text(rest.into())])],
        "shot" => vec![Do::Shot(rest.into()), Do::Wait(300)],
        "import" => vec![Do::Import(rest.into())],
        "export" => vec![Do::Export(rest.into())],
        "stats" => vec![Do::Stats],
        "quit" => vec![Do::Quit],
        _ => vec![],
    }
}

/// Frames shown during playback, how many of those waited for a picture, and the longest gap.
static FRAMES: Mutex<(u32, u32, Option<Instant>, Duration)> = Mutex::new((0, 0, None, Duration::ZERO));
pub fn frame(late: bool) {
    let mut f = FRAMES.lock().unwrap();
    f.0 += 1;
    f.1 += late as u32;
    if let Some(t) = f.2 {
        f.3 = f.3.max(t.elapsed());
    }
    f.2 = Some(Instant::now());
}

#[derive(Debug)]
struct Dropped(std::path::PathBuf);
impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Does the next step. Gives back a file name when that step is an export.
pub fn step(ctx: &egui::Context, input: &mut RawInput) -> Option<String> {
    let mut s = STEPS.lock().unwrap();
    if s.0.is_empty() {
        return None;
    }
    ctx.request_repaint();
    if Instant::now() < s.1 {
        return None;
    }
    match s.0.pop_front().unwrap() {
        Do::Wait(ms) => s.1 = Instant::now() + Duration::from_millis(ms),
        Do::Events(e, m) => {
            input.events.push(Event::ModifiersChanged(m));
            input.events.extend(e);
        }
        Do::Shot(path) => ctx.request_screenshot(move |img| {
            use std::io::Write;
            let size = format!("{}x{}", img.width(), img.height());
            let mut c = crate::ffmpeg::command("ffmpeg");
            c.args(["-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &size, "-i", "pipe:0", &path]);
            let mut child = c.stdin(std::process::Stdio::piped()).spawn().unwrap();
            let data: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
            child.stdin.take().unwrap().write_all(&data).unwrap();
            child.wait().ok();
        }),
        Do::Import(f) => input.dropped_files.push(std::sync::Arc::new(Dropped(f.into()))),
        Do::Export(f) => return Some(f),
        Do::Stats => {
            let mut f = FRAMES.lock().unwrap();
            println!("{} frames, {} late, longest gap {:?}", f.0, f.1, f.3);
            *f = (0, 0, None, Duration::ZERO);
        }
        Do::Quit => std::process::exit(0),
    }
    None
}

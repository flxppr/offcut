//! The editor window.
use crate::audio::{self, Player};
use crate::bake::{self, Bake};
use crate::capcut;
use crate::captions;
use crate::icons;
use crate::library::{self, Gallery, Pick, Tab};
use crate::export::{self, Progress, Settings};
use crate::ffmpeg;
use crate::model::*;
use crate::presets;
use crate::render::{Compositor, layer_size};
use crate::sounds::{self, Recorder};
use crate::transcribe;
use crate::{inspector, text, timeline, track};
use eframe::egui::{self, Align2, Color32, FontId, Key as K, Modifiers, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// 0 Dark, 1 Light, 2 AMOLED. Switched from the menu, kept across runs.
pub static THEME: AtomicU8 = AtomicU8::new(0);
pub const THEMES: [&str; 3] = ["Dark", "Light", "AMOLED"];

/// The colours the whole editor is painted from. accent, back (behind panels),
/// panel, raised (on panels), dim (secondary text), text (primary), field (inputs).
#[derive(Clone, Copy)]
pub struct Pal {
    pub accent: Color32,
    pub back: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub dim: Color32,
    pub text: Color32,
    pub field: Color32,
    pub light: bool,
}

pub fn pal() -> Pal {
    let c = Color32::from_rgb;
    match THEME.load(Ordering::Relaxed) {
        1 => Pal { accent: c(30, 111, 235), back: c(226, 228, 233), panel: c(243, 244, 246), raised: c(255, 255, 255), dim: c(107, 114, 128), text: c(28, 31, 35), field: c(255, 255, 255), light: true },
        2 => Pal { accent: c(47, 85, 212), back: c(0, 0, 0), panel: c(14, 14, 14), raised: c(26, 26, 26), dim: c(136, 149, 167), text: c(255, 255, 255), field: c(0, 0, 0), light: false },
        _ => Pal { accent: c(0, 193, 205), back: c(28, 28, 28), panel: c(38, 38, 38), raised: c(50, 50, 50), dim: c(150, 150, 156), text: c(202, 202, 202), field: c(28, 28, 28), light: false },
    }
}

#[allow(non_snake_case)]
pub fn ACCENT() -> Color32 { pal().accent }
#[allow(non_snake_case)]
pub fn BACK() -> Color32 { pal().back }
#[allow(non_snake_case)]
pub fn PANEL() -> Color32 { pal().panel }
#[allow(non_snake_case)]
pub fn RAISED() -> Color32 { pal().raised }
#[allow(non_snake_case)]
pub fn DIM() -> Color32 { pal().dim }
#[allow(non_snake_case)]
pub fn TEXT() -> Color32 { pal().text }
/// What reads on top of an accent-filled button.
#[allow(non_snake_case)]
pub fn INK() -> Color32 { if THEME.load(Ordering::Relaxed) == 0 { Color32::BLACK } else { Color32::WHITE } }
pub const THUMB: (u32, u32) = (160, 90);
pub const WHOLE: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

/// What the background work found out about a file, for drawing it.
#[derive(Default)]
pub struct Sketch {
    /// (file second, picture), in order.
    pub thumbs: Vec<(f64, egui::TextureHandle)>,
    pub peaks: Vec<u8>,
}

enum Msg {
    /// A file, and whether it goes on the timeline straight away.
    Media(Media, bool),
    /// A file to put into this clip.
    Swap(u64, Result<Media, String>),
    Thumb(PathBuf, f64, Vec<u8>),
    Peaks(PathBuf, Vec<u8>),
    Beats(u64, Vec<f64>),
    /// How loud the clip is that started at this second of its file.
    Loud(u64, f64, Result<Option<f64>, String>),
    /// Where it cuts to something else.
    Scenes(u64, f64, Result<Vec<f64>, String>),
    /// For the clip that started at this second of this file.
    Baked(u64, u64, f64, Result<Media, String>),
    /// A frozen picture, for this clip at this second of the timeline.
    Frozen(u64, f64, Result<Media, String>),
    /// Where what is behind this clip went. The clip started at this second.
    Followed(u64, f64, Result<track::Path, String>),
    /// Lines transcribed from the project's audio, or why it could not be done.
    Captioned(Result<Vec<(f64, f64, String)>, String>),
    Encoders(Vec<(&'static str, &'static str)>),
    Exported(Result<PathBuf, String>),
    /// A CapCut project, and what it had that could not be brought over.
    Brought(Result<(Project, Vec<String>), String>),
    /// Files that were missing, in their new places, and how many were looked for.
    Found(Vec<Media>, usize),
    Trouble(String),
}

enum Job {
    Import(PathBuf, bool),
    Examine(Media),
    Beats(u64, PathBuf),
    Bake(u64, Media, f64, f64, Bake),
    Freeze(u64, f64, Media, f64),
}

struct ExportForm {
    name: String,
    dir: PathBuf,
    /// mp4, mov, gif or mp3.
    kind: &'static str,
    fps: u32,
    /// Length of the short side.
    size: u32,
    encoder: String,
    quality: u32,
    running: Option<(Arc<Progress>, Instant)>,
}

/// What to do once unsaved work is dealt with.
#[derive(Clone)]
enum Then {
    New,
    Home,
    Open(Option<PathBuf>),
    /// A CapCut project.
    Bring(PathBuf),
    Quit,
}

/// What is being dragged on the picture, and how it was before.
#[derive(Clone, Copy)]
enum Grip {
    /// A clip, by its place.
    Move(u64, f64, f64),
    /// By a corner: its size, and how far the pointer was from its middle.
    Size(u64, f64, f32),
    /// By the handle that turns it: its turn, and where around the middle the pointer was.
    Turn(u64, f64, f32),
    /// The same three for its mask.
    MaskMove(u64, Mask),
    MaskSize(u64, Mask, f32),
    MaskTurn(u64, Mask, f32),
}

/// What can be opened from the start screen.
struct Home {
    recent: Vec<PathBuf>,
    /// From CapCut: name, file and cover.
    capcut: Vec<(String, PathBuf, PathBuf)>,
}

pub struct App {
    pub project: Project,
    /// The state before the edit in progress.
    settled: Project,
    changed_at: Option<(Instant, Project)>,
    undo: Vec<Project>,
    redo: Vec<Project>,
    on_disk: Project,
    path: Option<PathBuf>,
    autosaved: Instant,

    pub playhead: f64,
    pub playing: bool,
    player: Player,
    pub selection: Vec<u64>,
    /// The clip whose look was copied.
    pub style: Option<Clip>,
    /// A copied keyframe: the clip it is on, and when.
    pub key: Option<(Clip, f64)>,
    pub view: timeline::View,
    preview_height: u32,
    comp: Compositor,
    gpu: eframe::egui_wgpu::RenderState,
    preview: Option<(egui::TextureId, eframe::wgpu::Texture)>,
    preview_drag: Option<Grip>,

    pub tab: Tab,
    /// Which group on the tab is open.
    pub group: usize,
    /// Which page is open on the right: of the picture, the speed and the look.
    pub pages: [usize; 3],
    pub side: inspector::Side,
    /// Tiles for the library, and for the animations on the right.
    pub gallery: Option<Gallery>,
    pub moves: Option<Gallery>,
    /// Which animations are listed: in, out or loops.
    pub shown_moves: u8,
    pub recorder: Option<Recorder>,

    pub sketches: HashMap<PathBuf, Sketch>,
    jobs: Sender<Job>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    busy: usize,
    /// Where the next file dropped on the timeline goes.
    drop_at: f64,
    pub fonts: Arc<OnceLock<Vec<(String, String)>>>,
    encoders: Vec<(&'static str, &'static str)>,
    export: Option<ExportForm>,
    asking: Option<Then>,
    /// What a CapCut project had that could not be brought over.
    left_out: Vec<String>,
    quitting: bool,
    /// The start screen, while it is open.
    home: Option<Home>,
    canvas: bool,
    shortcuts: bool,
    full: bool,
    note: Option<(String, Instant)>,
    /// Shown until it is fixed.
    alarm: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, open: Option<PathBuf>) -> Self {
        if let Some(t) = data_dir().and_then(|d| std::fs::read_to_string(d.join("theme.txt")).ok()).and_then(|s| s.trim().parse::<u8>().ok()).filter(|&t| (t as usize) < THEMES.len()) {
            THEME.store(t, Ordering::Relaxed);
        }
        style(&cc.egui_ctx);
        let gpu = cc.wgpu_render_state.clone().expect("Offcut draws with wgpu");
        let (tx, rx) = channel();
        let (jobs, todo) = channel();
        let (ctx, out) = (cc.egui_ctx.clone(), tx.clone());
        std::thread::spawn(move || worker(todo, out, ctx));
        let fonts = Arc::new(OnceLock::new());
        let f = fonts.clone();
        std::thread::spawn(move || f.set(text::installed()));
        let (ctx, out) = (cc.egui_ctx.clone(), tx.clone());
        std::thread::spawn(move || {
            out.send(Msg::Encoders(export::working_encoders())).ok();
            ctx.request_repaint();
        });
        let mut app = Self {
            project: Project::default(),
            settled: Project::default(),
            changed_at: None,
            undo: vec![],
            redo: vec![],
            on_disk: Project::default(),
            path: None,
            autosaved: Instant::now(),
            playhead: 0.0,
            playing: false,
            player: Player::new(),
            selection: vec![],
            style: None,
            key: None,
            view: Default::default(),
            preview_height: 540,
            comp: Compositor::new(gpu.device.clone(), gpu.queue.clone()),
            gallery: Some(Gallery::new(gpu.clone())),
            moves: Some(Gallery::new(gpu.clone())),
            tab: Tab::Media,
            group: 0,
            pages: [0; 3],
            side: inspector::Side::Picture,
            shown_moves: 0,
            recorder: None,
            gpu,
            preview: None,
            preview_drag: None,
            sketches: HashMap::new(),
            jobs,
            tx,
            rx,
            busy: 0,
            drop_at: 0.0,
            fonts,
            encoders: vec![export::ENCODERS[0]],
            export: None,
            asking: None,
            left_out: vec![],
            quitting: false,
            home: None,
            canvas: false,
            shortcuts: false,
            full: false,
            note: None,
            alarm: ffmpeg::missing(),
        };
        if let Some(p) = open.as_ref().filter(|p| p.extension().is_some_and(|e| e == "json")) {
            app.bring(p.clone(), &cc.egui_ctx);
        } else if let Some(p) = open {
            app.open(&p);
        } else if let Some(p) = autosave_path().filter(|p| p.exists()).and_then(|p| Project::load(&p).ok()) {
            app.adopt(p, None);
            app.on_disk = Project::default();
            app.say("Brought back the work that was not saved last time.");
        } else {
            app.go_home(&cc.egui_ctx);
        }
        app
    }

    pub fn say(&mut self, s: impl Into<String>) {
        self.note = Some((s.into(), Instant::now()));
    }

    // ---- files ----

    fn adopt(&mut self, p: Project, path: Option<PathBuf>) {
        self.home = None;
        self.player.stop();
        self.playing = false;
        self.comp.reset();
        (self.settled, self.on_disk) = (p.clone(), p.clone());
        self.project = p;
        self.path = path;
        self.playhead = 0.0;
        self.selection.clear();
        self.undo.clear();
        self.redo.clear();
        self.changed_at = None;
        for m in self.project.media.clone() {
            self.examine(m);
        }
    }
    fn open(&mut self, path: &Path) {
        match Project::load(path) {
            Ok(p) => {
                let lost = p.media.iter().filter(|m| !m.path.exists()).count();
                self.adopt(p, Some(path.to_owned()));
                remember(path);
                if lost > 0 {
                    self.say(format!("Files missing: {lost}. Use Find missing files under Media."));
                }
            }
            Err(e) => self.say(format!("Could not open {}: {e}", path.display())),
        }
    }
    fn go_home(&mut self, ctx: &egui::Context) {
        let recent = recent().into_iter().filter(|p| p.exists()).collect();
        let cover = |(name, file): (String, PathBuf)| {
            let cover = file.with_file_name("draft_cover.jpg");
            (name, file, cover)
        };
        let capcut: Vec<_> = capcut::projects().into_iter().map(cover).collect();
        let covers: Vec<PathBuf> = capcut.iter().map(|c| c.2.clone()).filter(|c| c.exists() && !self.sketches.contains_key(c)).collect();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            for path in covers {
                examine(Media { id: 0, path, kind: MediaKind::Image, duration: 0.0, width: 0, height: 0, has_audio: false, assume_bt709: false, alpha: false }, tx.clone(), ctx.clone());
            }
        });
        self.home = Some(Home { recent, capcut });
    }
    /// Opens a CapCut project. Looking at all its files takes a moment.
    fn bring(&mut self, file: PathBuf, ctx: &egui::Context) {
        self.busy += 1;
        self.say("Opening the CapCut project…");
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            tx.send(Msg::Brought(capcut::load(&file))).ok();
            ctx.request_repaint();
        });
    }
    /// Looks for missing files by name, in a folder and everything in it.
    fn find_missing(&mut self, dir: PathBuf, ctx: &egui::Context) {
        let missing: Vec<Media> = self.project.media.iter().filter(|m| !m.path.exists()).cloned().collect();
        self.busy += 1;
        self.say("Looking…");
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let found = ffmpeg::find(&dir, &missing);
            tx.send(Msg::Found(found, missing.len())).ok();
            ctx.request_repaint();
        });
    }
    fn relink(&mut self, new: Media) {
        if let Some(m) = self.project.media.iter_mut().find(|m| m.id == new.id) {
            *m = new.clone();
        }
        self.examine(new);
    }
    fn save(&mut self, elsewhere: bool) -> bool {
        let path = match &self.path {
            Some(p) if !elsewhere => Some(p.clone()),
            _ => rfd::FileDialog::new().add_filter("Offcut project", &["offcut"]).set_file_name("project.offcut").save_file(),
        };
        let Some(path) = path else { return false };
        match self.project.save(&path) {
            Ok(()) => {
                self.on_disk = self.project.clone();
                remember(&path);
                self.path = Some(path);
                forget_autosave();
                self.say("Saved");
                true
            }
            Err(e) => {
                self.say(format!("Could not save: {e}"));
                false
            }
        }
    }
    fn unsaved(&self) -> bool {
        self.project != self.on_disk
    }
    fn ask_then(&mut self, ctx: &egui::Context, then: Then) {
        if self.unsaved() {
            self.asking = Some(then);
        } else {
            self.go(ctx, then);
        }
    }
    fn go(&mut self, ctx: &egui::Context, then: Then) {
        match then {
            Then::New => {
                forget_autosave();
                self.adopt(Project::default(), None);
            }
            Then::Home => {
                forget_autosave();
                self.adopt(Project::default(), None);
                self.go_home(ctx);
            }
            Then::Open(path) => {
                if let Some(p) = path.or_else(|| rfd::FileDialog::new().add_filter("Offcut project", &["offcut"]).pick_file()) {
                    forget_autosave();
                    self.open(&p);
                }
            }
            Then::Bring(file) => self.bring(file, ctx),
            Then::Quit => {
                self.quitting = true;
                forget_autosave();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    // ---- media ----

    /// Adds files to the project, and to the timeline when there is a place for them.
    fn import(&mut self, files: Vec<PathBuf>, at: Option<f64>) {
        self.home = None;
        self.drop_at = at.unwrap_or(0.0);
        for f in files {
            if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("srt")) {
                self.import_captions(&f);
                continue;
            }
            self.busy += 1;
            self.jobs.send(Job::Import(f, at.is_some())).ok();
        }
    }
    fn examine(&mut self, m: Media) {
        if !self.sketches.contains_key(&m.path) {
            self.sketches.insert(m.path.clone(), Sketch::default());
            self.jobs.send(Job::Examine(m)).ok();
        }
    }
    pub fn find_beats(&mut self, clip: u64) {
        if let Some(m) = self.project.clip(clip).and_then(|c| self.project.media_of(c)) {
            self.busy += 1;
            self.jobs.send(Job::Beats(clip, m.path.clone())).ok();
        }
    }
    pub fn bake(&mut self, clip: u64, what: Bake) {
        if let Some(c) = self.project.clip(clip)
            && let Some(m) = self.project.media_of(c)
        {
            self.busy += 1;
            self.jobs.send(Job::Bake(clip, m.clone(), c.src_in, c.speed.travelled(c.dur), what)).ok();
            self.say(match what {
                Bake::Reverse => "Reversing…",
                Bake::Steady => "Stabilizing…",
                Bake::Smooth(_) => "Smoothing the slow motion. This takes a while…",
            });
        }
    }
    /// Asks for a file to show in a clip instead of what is there.
    pub fn swap(&mut self, id: u64, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new().pick_file() else { return };
        self.busy += 1;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            tx.send(Msg::Swap(id, ffmpeg::probe(&path, 0))).ok();
            ctx.request_repaint();
        });
    }
    pub fn quieten(&mut self, id: u64) {
        match self.project.quieten(id) {
            0 => self.say("Nothing on the other tracks can be heard during this one."),
            _ => self.say("Done. Move the diamonds on it to change where it gets quieter."),
        }
    }
    /// Makes a clip as loud as videos usually are.
    pub fn normalize(&mut self, id: u64, ctx: &egui::Context) {
        self.listen_to(id, ctx, move |m, from, len| Msg::Loud(id, from, bake::loudness(m, from, len)));
    }
    /// Cuts a clip wherever the picture changes to something else.
    pub fn split_scenes(&mut self, id: u64, ctx: &egui::Context) {
        self.say("Looking for cuts…");
        self.listen_to(id, ctx, move |m, from, len| Msg::Scenes(id, from, bake::scenes(m, from, len)));
    }
    /// Finds something out about the piece of the file a clip plays.
    fn listen_to(&mut self, id: u64, ctx: &egui::Context, find: impl FnOnce(&Media, f64, f64) -> Msg + Send + 'static) {
        let Some((c, m)) = self.project.clip(id).and_then(|c| Some((c, self.project.media_of(c)?.clone()))) else { return };
        let (from, len) = (c.src_in, c.speed.travelled(c.dur));
        self.busy += 1;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            tx.send(find(&m, from, len)).ok();
            ctx.request_repaint();
        });
    }
    pub fn cut_on_beats(&mut self, id: u64) {
        match self.project.cut_on_beats(id) {
            0 | 1 => self.say("There are no beats to cut on. Select the music and use Auto beat, under Basic, or press M to add markers."),
            n => self.say(format!("Cut into {n} pieces.")),
        }
    }
    /// Gives the selected clips the look that was copied.
    pub fn paste_style(&mut self) {
        let Some(from) = self.style.clone() else { return };
        for id in self.selection.clone() {
            if !self.locked(id)
                && let Some(c) = self.project.clip_mut(id)
            {
                c.dress_like(&from);
            }
        }
    }
    /// Puts the copied keyframe on a clip, where the playhead is.
    pub fn paste_key(&mut self, id: u64) {
        let (t, tol) = (self.playhead, self.project.frame() / 2.0);
        let Some((from, at)) = self.key.clone() else { return };
        match self.project.clip_mut(id).filter(|c| c.start <= t + 1e-6 && c.end() >= t - 1e-6) {
            Some(c) => c.paste_key(&from, at, t - c.start, tol),
            None => self.say("Put the playhead on this clip first."),
        }
    }
    /// Makes a clip move along with what is behind it.
    pub fn follow(&mut self, id: u64) {
        let Some(c) = self.project.clip(id) else { return };
        let (start, from) = (c.start, self.project.snap(self.playhead).clamp(c.start, c.end() - self.project.frame()));
        self.busy += 1;
        self.say("Following what is behind it…");
        let (p, tx, device, queue) = (self.project.clone(), self.tx.clone(), self.gpu.device.clone(), self.gpu.queue.clone());
        std::thread::spawn(move || {
            let path = track::follow(&p, id, from, &mut Compositor::new(device, queue));
            tx.send(Msg::Followed(id, start, path)).ok();
        });
    }
    /// Puts the lines of a caption file on a track of their own.
    pub fn import_captions(&mut self, file: &Path) {
        let lines = std::fs::read(file).map(|b| captions::parse(&String::from_utf8_lossy(&b))).unwrap_or_default();
        if lines.is_empty() {
            return self.say(format!("No captions found in {}", file.display()));
        }
        let n = self.place_captions(lines);
        self.say(format!("Added {n} captions"));
    }
    /// Lays (start, end, text) lines out as texts on a track of their own; returns how many.
    fn place_captions(&mut self, lines: Vec<(f64, f64, String)>) -> usize {
        let mut track = Track::new(TrackKind::Video);
        for (start, end, content) in &lines {
            let (start, end) = (self.project.snap(*start), self.project.snap(*end));
            // Some lines overlap; the next one wins.
            if let Some(last) = track.clips.last_mut()
                && last.end() > start
            {
                last.dur = start - last.start;
            }
            let text = Text { content: content.clone(), font: self.default_font(), size: 56.0, outline: 4.0, ..Default::default() };
            let mut c = Clip::new(self.project.new_id(), Source::Text(text), start, (end - start).max(self.project.frame()));
            c.y.base = 0.38;
            track.clips.push(c);
        }
        track.clips.retain(|c| c.dur > 0.0);
        let n = track.clips.len();
        self.project.tracks.push(track);
        n
    }
    /// Transcribes the project's speech into captions, on a background thread.
    pub fn auto_captions(&mut self, ctx: &egui::Context) {
        if self.project.duration() <= 0.0 {
            return self.say("Add something with sound first.");
        }
        self.busy += 1;
        let (p, tx, ctx) = (self.project.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            tx.send(Msg::Captioned(transcribe::captions(&p))).ok();
            ctx.request_repaint();
        });
        self.say("Listening for speech…");
    }
    fn default_font(&self) -> String {
        self.fonts.get().and_then(|f| f.iter().find(|f| f.0 == "Arial Bold").or(f.first())).map(|f| f.1.clone()).unwrap_or_default()
    }
    /// Puts a clip on the wanted track, or the first one with room, or a new one.
    fn place(&mut self, mut clip: Clip, kind: TrackKind, wanted: Option<usize>) {
        clip.start = self.project.snap(clip.start);
        let fits = |t: &Track| t.kind == kind && !t.locked && t.is_free(clip.start, clip.end(), None);
        let at = wanted.filter(|&i| fits(&self.project.tracks[i])).or_else(|| self.project.tracks.iter().position(fits));
        let at = at.unwrap_or_else(|| {
            self.project.tracks.push(Track::new(kind));
            self.project.tracks.len() - 1
        });
        self.selection = vec![clip.id];
        self.project.tracks[at].insert(clip);
    }
    /// Adds a file to the timeline and says where it ends.
    pub fn place_media(&mut self, id: u64, t: f64, track: Option<usize>) -> f64 {
        let Some(m) = self.project.media(id).cloned() else { return t };
        let dur = if m.kind == MediaKind::Image { 4.0 } else { m.duration };
        // Whole frames only, or neighbours would not line up.
        let dur = (dur * self.project.fps as f64).floor().max(1.0) * self.project.frame();
        let clip = Clip::new(self.project.new_id(), Source::Media(id), t, dur);
        // On the main track, others make room.
        if m.kind != MediaKind::Audio && self.project.is_magnetic(track.unwrap_or(0)) {
            let id = clip.id;
            self.project.slip_in(clip, t);
            self.selection = vec![id];
            return self.project.clip(id).unwrap().end();
        }
        let end = clip.end();
        self.place(clip, if m.kind == MediaKind::Audio { TrackKind::Audio } else { TrackKind::Video }, track);
        end
    }
    /// Adds something in front of everything else, and selects it.
    fn add_on_top(&mut self, what: Source, t: f64, dur: f64) -> u64 {
        let clip = Clip::new(self.project.new_id(), what, self.project.snap(t), dur);
        let id = clip.id;
        // In front of everything else on screen.
        let top = self.project.tracks.iter().rposition(|t| t.kind == TrackKind::Video && !t.clips.is_empty()).unwrap_or(0).max(1);
        let fits = |t: &Track| t.kind == TrackKind::Video && !t.locked && t.is_free(clip.start, clip.end(), None);
        let at = (top..self.project.tracks.len()).find(|&i| fits(&self.project.tracks[i])).unwrap_or_else(|| {
            self.project.tracks.push(Track::new(TrackKind::Video));
            self.project.tracks.len() - 1
        });
        self.place(clip, TrackKind::Video, Some(at));
        id
    }

    // ---- the library ----

    /// Uses something from the library: on a clip it was dropped on, or else on what is selected.
    pub fn apply(&mut self, pick: &Pick, onto: Option<u64>, t: f64) {
        let on: Vec<u64> = onto.map_or(self.selection.clone(), |id| vec![id]);
        let visible = |id: &u64| self.project.find(*id).is_some_and(|(i, _)| self.project.tracks[i].kind == TrackKind::Video && !self.project.tracks[i].locked);
        let on: Vec<u64> = on.into_iter().filter(visible).collect();
        match pick {
            Pick::Text(i) => {
                let (_, font, style) = presets::text_styles().swap_remove(*i);
                let font = library::font_file(self.fonts.get().map_or(&[], |f| f.as_slice()), font);
                let words = on.first().copied().filter(|id| matches!(self.project.clip(*id).map(|c| &c.source), Some(Source::Text(_))));
                let id = words.unwrap_or_else(|| self.add_on_top(Source::Text(Text::default()), t, 3.0));
                if let Some(Clip { source: Source::Text(x), .. }) = self.project.clip_mut(id) {
                    *x = Text { content: x.content.clone(), size: x.size, align: x.align, font, ..style };
                }
                self.side = inspector::Side::Picture;
            }
            Pick::Sticker(s) => _ = self.add_on_top(Source::Sticker(s.to_string()), t, 3.0),
            Pick::Shape(i) => {
                let (_, aspect, round) = presets::SHAPES[*i];
                let id = self.add_on_top(Source::Fill(Fill { top: [255; 4], bottom: [255; 4], aspect: Some(aspect) }), t, 3.0);
                self.project.clip_mut(id).unwrap().look.corner = round;
            }
            Pick::Fill(i) => {
                // Behind everything, on a track of its own if need be.
                let clip = Clip::new(self.project.new_id(), Source::Fill(presets::fills()[*i].1), self.project.snap(t), 4.0);
                if !self.project.tracks[0].is_free(clip.start, clip.end(), None) || self.project.tracks[0].locked || self.project.tracks[0].kind != TrackKind::Video {
                    self.project.tracks.insert(0, Track::new(TrackKind::Video));
                }
                self.place(clip, TrackKind::Video, Some(0));
            }
            Pick::Adjust => {
                self.add_on_top(Source::Adjust, t, 4.0);
                self.side = inspector::Side::Look;
            }
            Pick::Effect(kind) => {
                let adding = on.is_empty();
                for id in self.or_layer(on, t) {
                    let (mut look, at) = self.look_now(id);
                    let list = &mut look.effects;
                    match list.iter().position(|e| e.kind == *kind) {
                        Some(i) if !adding => _ = list.remove(i),
                        _ if list.len() < EFFECTS => list.push(Effect { kind: *kind, amount: 0.6, speed: 1.0 }),
                        _ => self.say(format!("A clip can have {EFFECTS} effects. Take one off first, under Adjustment.")),
                    }
                    self.set_look(id, at, look);
                }
                self.side = inspector::Side::Look;
            }
            Pick::Filter(name) => {
                if name.is_none() && on.is_empty() {
                    return;
                }
                for id in self.or_layer(on, t) {
                    let (look, at) = self.look_now(id);
                    self.set_look(id, at, Look { filter: name.map(|n| Filter { name: n.into(), amount: 0.8 }), ..look });
                }
                self.side = inspector::Side::Look;
            }
            Pick::Transition(kind) => {
                let on = if on.is_empty() { self.nearest_cut(t).into_iter().collect() } else { on };
                if on.is_empty() {
                    self.say("There is no cut to put it on yet. Put two clips next to each other.");
                }
                for id in &on {
                    let dur = self.project.clip(*id).and_then(|c| c.transition).map_or(0.6, |t| t.dur);
                    self.project.set_transition(*id, kind.map(|kind| Transition::new(kind, dur)));
                }
                // Show what it looks like.
                if let ([id], false) = (&on[..], self.playing)
                    && let Some(c) = self.project.clip(*id)
                {
                    self.seek(c.start + c.transition.map_or(0.0, |t| t.dur / 2.0));
                }
                self.selection = on;
                self.side = inspector::Side::Motion;
            }
            Pick::Sound(i) => match sounds::file(*i, &made_dir()) {
                Ok(f) => self.import(vec![f], Some(t)),
                Err(e) => self.say(e),
            },
        }
    }
    /// What a clip looks like at the playhead, and how far into the clip that is.
    fn look_now(&self, id: u64) -> (Look, f64) {
        let c = self.project.clip(id).unwrap();
        let t = (self.playhead - c.start).clamp(0.0, c.dur);
        (c.look_at(t), t)
    }
    fn set_look(&mut self, id: u64, t: f64, look: Look) {
        let tol = self.project.frame() / 2.0;
        self.project.clip_mut(id).unwrap().set_look(t, look, tol);
    }
    /// These clips, or a new layer over everything when there are none.
    fn or_layer(&mut self, on: Vec<u64>, t: f64) -> Vec<u64> {
        if on.is_empty() { vec![self.add_on_top(Source::Adjust, t, 4.0)] } else { on }
    }
    /// Clips that follow straight on from another, on tracks that can be seen.
    fn cuts(&self) -> Vec<(u64, f64)> {
        let tracks = self.project.tracks.iter().filter(|t| t.kind == TrackKind::Video && !t.locked);
        tracks.flat_map(|t| t.clips.windows(2)).filter(|w| (w[0].end() - w[1].start).abs() < 1e-3).map(|w| (w[1].id, w[1].start)).collect()
    }
    fn nearest_cut(&self, t: f64) -> Option<u64> {
        self.cuts().into_iter().min_by(|a, b| (a.1 - t).abs().total_cmp(&(b.1 - t).abs())).map(|c| c.0)
    }
    pub fn transition_everywhere(&mut self, t: Transition) {
        for (id, _) in self.cuts() {
            self.project.set_transition(id, Some(t));
        }
    }
    /// Plays a sound effect without adding it.
    pub fn listen(&mut self, i: usize) {
        let m = match sounds::file(i, &made_dir()).and_then(|f| ffmpeg::probe(&f, 1)) {
            Ok(m) => m,
            Err(e) => return self.say(e),
        };
        self.pause();
        let mut p = Project::default();
        p.tracks[2].insert(Clip::new(2, Source::Media(1), 0.0, m.duration));
        p.media.push(m);
        self.player.play(&p, 0.0);
    }
    /// Starts recording the microphone, or stops and puts what it heard on the timeline.
    pub fn record(&mut self) {
        let Some(r) = self.recorder.take() else {
            match Recorder::start(self.playhead) {
                Ok(r) => {
                    self.recorder = Some(r);
                    if !self.playing && self.playhead < self.project.duration() {
                        self.toggle_play();
                    }
                }
                Err(e) => self.say(format!("Cannot record: {e}")),
            }
            return;
        };
        self.pause();
        let at = r.at;
        match r.finish(&made_dir()) {
            Ok(f) => self.import(vec![f], Some(at)),
            Err(e) => self.say(format!("Nothing was recorded: {e}")),
        }
    }

    // ---- the toolbar ----

    /// The clip to work on: the selected one, or else the front one under the playhead.
    fn focus(&self) -> Option<&Clip> {
        let picked = self.selection.first().and_then(|id| self.project.clip(*id));
        let under = || self.project.layers(self.playhead + 1e-6).last().map(|l| l.clip);
        picked.or_else(under).filter(|c| !self.locked(c.id))
    }
    fn freeze(&mut self) {
        let t = self.project.snap(self.playhead);
        // The selected video, or else the one in front.
        let here: Vec<&Clip> = self.project.layers(t + 1e-6).into_iter().map(|l| l.clip).filter(|c| c.start <= t && c.end() > t && !self.locked(c.id)).collect();
        let mut videos = here.into_iter().rev().filter_map(|c| Some((c, self.project.media_of(c).filter(|m| m.kind == MediaKind::Video)?))).collect::<Vec<_>>();
        videos.sort_by_key(|(c, _)| !self.selection.contains(&c.id));
        let Some((c, m)) = videos.first() else { return self.say("Put the playhead on a video first.") };
        let job = Job::Freeze(c.id, t, (*m).clone(), c.src_at(t - c.start));
        self.busy += 1;
        self.jobs.send(job).ok();
    }
    /// Cuts the clip open and holds the picture for three seconds.
    fn hold(&mut self, clip: u64, t: f64, mut m: Media) {
        const LENGTH: f64 = 3.0;
        let Some((ti, _)) = self.project.find(clip) else { return };
        m.id = self.project.new_id();
        let mut held = self.project.clip(clip).unwrap().clone();
        let local = t - held.start;
        self.project.split(clip, t);
        held.id = self.project.new_id();
        held.source = Source::Media(m.id);
        (held.start, held.dur, held.src_in) = (t, LENGTH, 0.0);
        held.settle_at(local);
        held.speed = Anim::new(1.0);
        (held.transition, held.enter, held.leave) = (None, None, None);
        (held.fade_in, held.fade_out) = (0.0, 0.0);
        held.beats.clear();
        let track = &mut self.project.tracks[ti];
        track.clips.iter_mut().filter(|c| c.start >= t - 1e-6).for_each(|c| c.start += LENGTH);
        self.selection = vec![held.id];
        track.insert(held);
        self.project.media.push(m.clone());
        self.examine(m);
    }
    /// Puts a video's sound on a track of its own.
    fn detach(&mut self) {
        let Some(c) = self.focus().filter(|c| !c.muted && self.project.media_of(c).is_some_and(|m| m.has_audio && m.kind == MediaKind::Video)).cloned() else {
            return self.say("Select a video with sound first.");
        };
        let sound = Clip { id: self.project.new_id(), look: Look::default(), look_keys: vec![], enter: None, leave: None, cycle: None, transition: None, ..c.clone() };
        self.project.clip_mut(c.id).unwrap().muted = true;
        self.place(sound, TrackKind::Audio, None);
    }
    fn toggle_key(&mut self) {
        let (t, tol) = (self.playhead, self.project.frame() / 2.0);
        let Some(id) = self.focus().filter(|c| c.start <= t + 1e-6 && c.end() >= t - 1e-6).map(|c| c.id) else { return self.say("Put the playhead on a clip first.") };
        let sound = self.project.find(id).is_some_and(|(i, _)| self.project.tracks[i].kind == TrackKind::Audio);
        let c = self.project.clip_mut(id).unwrap();
        let what = match self.side {
            _ if sound => Keyed::Sound,
            inspector::Side::Look => Keyed::Look,
            _ if c.source == Source::Adjust => Keyed::Look,
            _ => Keyed::Place,
        };
        c.toggle_key(t - c.start, tol, what);
        self.selection = vec![id];
    }
    /// The keyframe before or after the playhead, on the clip being worked on.
    fn key_beside(&self, back: bool) -> Option<f64> {
        let (c, gap) = (self.focus()?, self.project.frame() / 2.0);
        let mut times = c.key_times().into_iter().map(|t| c.start + t);
        if back { times.rfind(|t| *t < self.playhead - gap) } else { times.find(|t| *t > self.playhead + gap) }
    }
    /// The start or end of a clip before or after the playhead.
    fn edge_beside(&self, back: bool) -> Option<f64> {
        let gap = self.project.frame() / 2.0;
        let edges = self.project.tracks.iter().flat_map(|t| &t.clips).flat_map(|c| [c.start, c.end()]);
        let now = self.playhead;
        if back { edges.filter(|t| *t < now - gap).reduce(f64::max) } else { edges.filter(|t| *t > now + gap).reduce(f64::min) }
    }
    /// Marks a beat where the playhead is, or takes that mark away.
    fn mark_beat(&mut self) {
        let (t, gap) = (self.playhead, self.project.frame() / 2.0);
        let picked = self.selection.first().and_then(|id| self.project.clip_mut(*id));
        let Some(c) = picked.filter(|c| c.start <= t && c.end() >= t) else { return self.say("Select a clip under the playhead first.") };
        let at = c.src_at(t - c.start);
        let before = c.beats.len();
        c.beats.retain(|b| (b - at).abs() > gap);
        if c.beats.len() == before {
            c.beats.push(at);
            c.beats.sort_by(f64::total_cmp);
        }
    }
    fn fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.full = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }
    fn set_theme(&self, idx: u8, ctx: &egui::Context) {
        THEME.store(idx, Ordering::Relaxed);
        style(ctx);
        ctx.request_repaint();
        if let Some(d) = data_dir() {
            std::fs::write(d.join("theme.txt"), idx.to_string()).ok();
        }
    }
    fn start_form(&mut self) {
        if self.project.duration() > 0.0 {
            let size = self.project.height.min(self.project.width);
            let dir = self.path.as_ref().and_then(|p| p.parent()).map(std::path::Path::to_path_buf)
                .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Videos")))
                .unwrap_or_default();
            self.export = Some(ExportForm { name: self.name(), dir, kind: "mp4", fps: self.project.fps, size, encoder: self.encoders[0].0.into(), quality: 18, running: None });
        }
    }
    fn name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_stem()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned())
    }
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let some = !self.selection.is_empty();
            let any = self.project.duration() > 0.0;
            if icons::button(ui, icons::UNDO, "Undo (Ctrl Z)", !self.undo.is_empty() || self.project != self.settled, false) {
                self.step(true);
            }
            if icons::button(ui, icons::REDO, "Redo (Ctrl Shift Z)", !self.redo.is_empty(), false) {
                self.step(false);
            }
            ui.separator();
            if icons::button(ui, icons::SPLIT, "Split (Ctrl B)", any, false) {
                self.split();
            }
            if icons::button(ui, icons::TRIM_LEFT, "Delete left (Q)", any, false) {
                self.trim_to_playhead(true);
            }
            if icons::button(ui, icons::TRIM_RIGHT, "Delete right (W)", any, false) {
                self.trim_to_playhead(false);
            }
            if icons::button(ui, icons::DELETE, "Delete (Del)", some, false) {
                self.delete(false);
            }
            ui.separator();
            let (back, next) = (self.key_beside(true), self.key_beside(false));
            let here = self.focus().is_some_and(|c| c.has_key(self.playhead - c.start, self.project.frame() / 2.0));
            if icons::button(ui, icons::KEY_BACK, "Previous keyframe", back.is_some(), false) {
                self.seek(back.unwrap());
            }
            if icons::button(ui, icons::KEYFRAME, if here { "Remove keyframe (K)" } else { "Add keyframe (K)" }, any, here) {
                self.toggle_key();
            }
            if icons::button(ui, icons::KEY_NEXT, "Next keyframe", next.is_some(), false) {
                self.seek(next.unwrap());
            }
            ui.separator();
            if icons::button(ui, icons::FREEZE, "Freeze", any, false) {
                self.freeze();
            }
            if icons::button(ui, icons::REVERSE, "Reverse", any, false)
                && let Some(id) = self.focus().map(|c| c.id)
            {
                self.bake(id, Bake::Reverse);
            }
            if icons::button(ui, icons::MIRROR, "Mirror", any, false)
                && let Some(id) = self.focus().map(|c| c.id)
            {
                let (look, at) = self.look_now(id);
                self.set_look(id, at, Look { flip_h: !look.flip_h, ..look });
            }
            if icons::button(ui, icons::ROTATE, "Rotate", any, false)
                && let Some(id) = self.focus().map(|c| c.id)
            {
                let a = &mut self.project.clip_mut(id).unwrap().rotation;
                a.base = (a.base + 90.0) % 360.0;
                a.keys.iter_mut().for_each(|k| k.v += 90.0);
            }
            if icons::button(ui, icons::DETACH, "Extract audio (Ctrl Shift S)", any, false) {
                self.detach();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(6.0);
                let zoom = egui::Slider::new(&mut self.view.zoom, 4.0..=600.0).logarithmic(true).show_value(false);
                ui.add(zoom).on_hover_text("Zoom (Ctrl wheel)");
                if icons::button(ui, icons::FIT, "Zoom to fit (Shift Z)", any, false) {
                    self.view.fit(self.project.duration());
                }
                if icons::button(ui, icons::MAIN, "Main track magnet (P)", true, self.project.magnet) {
                    self.project.magnet = !self.project.magnet;
                }
                icons::button(ui, icons::MAGNET, "Auto snapping (N)", true, self.view.snap).then(|| self.view.snap = !self.view.snap);
                let on = self.recorder.is_some();
                if icons::button(ui, icons::MICROPHONE, if on { "Stop recording" } else { "Record" }, true, on) {
                    self.record();
                }
            });
        });
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Media(mut m, to_timeline) => {
                    self.busy -= 1;
                    let known = self.project.media.iter().find(|x| x.path == m.path).map(|x| x.id);
                    let id = known.unwrap_or_else(|| {
                        m.id = self.project.new_id();
                        // The first video decides which way up an empty project is.
                        let p = &mut self.project;
                        let first = p.duration() == 0.0 && !p.media.iter().any(|m| m.kind == MediaKind::Video);
                        if first && m.kind == MediaKind::Video && (m.height > m.width) != (p.height > p.width) {
                            (p.width, p.height) = (p.height, p.width);
                        }
                        p.media.push(m.clone());
                        let id = m.id;
                        self.examine(m);
                        id
                    });
                    if to_timeline {
                        self.drop_at = self.place_media(id, self.drop_at, None);
                    }
                }
                Msg::Swap(id, r) => {
                    self.busy -= 1;
                    match r {
                        Ok(mut m) => {
                            let known = self.project.media.iter().find(|x| x.path == m.path).map(|x| x.id);
                            m.id = known.unwrap_or_else(|| self.project.new_id());
                            if known.is_none() {
                                self.project.media.push(m.clone());
                                self.examine(m.clone());
                            }
                            self.project.replace(id, m.id);
                        }
                        Err(e) => self.say(e),
                    }
                }
                Msg::Thumb(path, t, data) => {
                    let img = egui::ColorImage::from_rgba_unmultiplied([THUMB.0 as usize, THUMB.1 as usize], &data);
                    let tex = ctx.load_texture("thumb", img, Default::default());
                    self.sketches.entry(path).or_default().thumbs.push((t, tex));
                }
                Msg::Peaks(path, p) => self.sketches.entry(path).or_default().peaks = p,
                Msg::Beats(id, beats) => {
                    self.busy -= 1;
                    let n = beats.len();
                    if let Some(c) = self.project.clip_mut(id) {
                        c.beats = beats;
                    }
                    self.say(if n > 0 { format!("Marked {n} beats. Clips snap to them.") } else { "No steady beat found.".into() });
                }
                Msg::Loud(id, src_in, r) => {
                    self.busy -= 1;
                    // What videos online are mostly made to.
                    const WANTED: f64 = -14.0;
                    let c = self.project.clip_mut(id).filter(|c| c.src_in == src_in);
                    match (r, c) {
                        (Err(e), _) => self.say(e),
                        (Ok(None), _) => self.say("There is nothing to hear in it."),
                        (_, None) => {}
                        (Ok(Some(now)), Some(c)) => {
                            let most = c.volume.keys.iter().map(|k| k.v).fold(c.volume.base, f64::max).max(0.01);
                            // As loud as the file is now, so doing it twice changes nothing.
                            let by = (10f64.powf((WANTED - now) / 20.0)).min(4.0) / most;
                            c.volume.base *= by;
                            c.volume.keys.iter_mut().for_each(|k| k.v *= by);
                        }
                    }
                }
                Msg::Scenes(id, src_in, r) => {
                    self.busy -= 1;
                    let same = self.project.clip(id).is_some_and(|c| c.src_in == src_in);
                    match r {
                        Err(e) => self.say(e),
                        Ok(_) if !same => self.say("The clip changed while that was running, so it was left alone."),
                        Ok(times) => match self.project.cut_at(id, &times) {
                            0 | 1 => self.say("There are no cuts in it."),
                            n => self.say(format!("Split into {n} scenes.")),
                        },
                    }
                }
                Msg::Baked(_, _, _, Err(e)) => {
                    self.busy -= 1;
                    self.say(format!("That did not work: {e}"));
                }
                Msg::Baked(clip, from, src_in, Ok(mut m)) => {
                    self.busy -= 1;
                    m.id = self.project.new_id();
                    let id = m.id;
                    // Unless it was cut or swapped meanwhile.
                    match self.project.clip_mut(clip).filter(|c| c.source == Source::Media(from) && c.src_in == src_in) {
                        Some(c) => {
                            c.source = Source::Media(id);
                            c.src_in = 0.0;
                            c.beats.clear();
                            self.project.media.push(m.clone());
                            self.examine(m);
                            self.say("Done");
                        }
                        None => self.say("The clip changed while that was running, so it was left alone."),
                    }
                }
                Msg::Frozen(clip, t, r) => {
                    self.busy -= 1;
                    match r {
                        Ok(m) => self.hold(clip, t, m),
                        Err(e) => self.say(format!("Could not freeze it: {e}")),
                    }
                }
                Msg::Followed(id, start, r) => {
                    self.busy -= 1;
                    let path = match r {
                        Ok(p) => p,
                        Err(e) => {
                            self.say(e);
                            continue;
                        }
                    };
                    let Some(c) = self.project.clip_mut(id).filter(|c| c.start == start) else {
                        self.say("The clip moved while that was running, so it was left alone.");
                        continue;
                    };
                    let points: Vec<_> = path.points.iter().map(|p| (p.0 - start, p.1, p.2)).collect();
                    c.go_along(&track::simpler(&points, 0.0015));
                    self.say(match path.lost {
                        Some(t) => format!("Followed it up to {}, where it got lost.", clock(t, self.project.fps)),
                        None => "Done. It follows along now.".into(),
                    });
                }
                Msg::Captioned(r) => {
                    self.busy -= 1;
                    match r {
                        Ok(lines) => {
                            let n = self.place_captions(lines);
                            self.say(format!("Added {n} captions"));
                        }
                        Err(e) => self.say(e),
                    }
                }
                Msg::Encoders(e) if e.is_empty() => {}
                Msg::Encoders(e) => self.encoders = e,
                Msg::Exported(r) => {
                    self.export = None;
                    self.say(match r {
                        Ok(p) => format!("Exported to {}", p.display()),
                        Err(e) => format!("Export failed: {e}"),
                    });
                }
                Msg::Brought(Err(e)) => {
                    self.busy -= 1;
                    self.say(format!("Could not open it: {e}"));
                }
                Msg::Brought(Ok((p, lost))) => {
                    self.busy -= 1;
                    forget_autosave();
                    let gone = p.media.iter().filter(|m| !m.path.exists()).count();
                    self.adopt(p, None);
                    self.on_disk = Project::default(); // it has not been saved here yet
                    self.tab = Tab::Media;
                    self.left_out = lost;
                    if gone > 0 {
                        self.left_out.insert(0, format!("Files not where CapCut left them: {gone}. Use Find missing files under Media."));
                    }
                    self.view.fit(self.project.duration());
                    self.say("Opened a copy. CapCut's own project stays as it is.");
                }
                Msg::Found(found, of) => {
                    self.busy -= 1;
                    self.say(format!("Found {} of {of} missing files.", found.len()));
                    found.into_iter().for_each(|m| self.relink(m));
                }
                Msg::Trouble(s) => {
                    self.busy -= 1;
                    self.say(s);
                }
            }
        }
    }

    // ---- editing ----

    /// Turns finished edits into undo steps.
    fn settle(&mut self, ctx: &egui::Context) {
        if self.project == self.settled {
            self.changed_at = None;
            return;
        }
        if self.changed_at.as_ref().is_none_or(|(_, p)| *p != self.project) {
            self.changed_at = Some((Instant::now(), self.project.clone()));
        }
        // Typing a word or dragging a slider makes one step, not hundreds.
        let quiet = self.changed_at.as_ref().unwrap().0.elapsed();
        let wait = if ctx.text_edit_focused() { Duration::from_millis(600) } else { Duration::ZERO };
        if ctx.input(|i| i.pointer.any_down()) || quiet < wait {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        if self.project.magnet && self.settled.magnet && self.project.tracks.first() != self.settled.tracks.first() {
            let before = self.settled.clone();
            self.project.close_gaps(&before);
        }
        let sound_changed = sound(&self.project) != sound(&self.settled);
        self.undo.push(std::mem::replace(&mut self.settled, self.project.clone()));
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.after_change(sound_changed);
    }
    fn after_change(&mut self, sound_changed: bool) {
        self.changed_at = None;
        self.selection.retain(|id| self.project.clip(*id).is_some());
        if self.playing && sound_changed {
            self.player.play(&self.project, self.playhead);
        }
    }
    fn step(&mut self, back: bool) {
        // Keep an edit that has not settled yet.
        if self.project != self.settled {
            self.undo.push(std::mem::replace(&mut self.settled, self.project.clone()));
            self.redo.clear();
        }
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(p) = from.pop() {
            to.push(std::mem::replace(&mut self.project, p.clone()));
            self.settled = p;
            self.after_change(true);
        }
    }
    fn autosave(&mut self) {
        if self.autosaved.elapsed() > Duration::from_secs(10) && self.unsaved() && !self.quitting {
            self.autosaved = Instant::now();
            if let Some(p) = autosave_path() {
                self.settled.save(&p).ok();
            }
        }
    }

    pub fn seek(&mut self, t: f64) {
        self.playhead = self.project.snap(t.max(0.0));
        if self.playing {
            self.player.play(&self.project, self.playhead);
        }
    }
    fn pause(&mut self) {
        self.player.stop();
        self.playing = false;
        self.playhead = self.project.snap(self.playhead);
    }
    fn toggle_play(&mut self) {
        if self.playing {
            self.pause();
        } else if self.project.duration() > 0.0 {
            if self.playhead >= self.project.duration() - self.project.frame() {
                self.playhead = 0.0;
            }
            self.player.play(&self.project, self.playhead);
            self.playing = true;
        }
    }
    pub fn locked(&self, id: u64) -> bool {
        self.project.find(id).is_some_and(|(t, _)| self.project.tracks[t].locked)
    }
    /// The selection, or everything under the playhead when nothing is selected.
    fn targets(&self) -> Vec<u64> {
        let t = self.playhead;
        let all: Vec<u64> = if self.selection.is_empty() {
            let under = self.project.tracks.iter().flat_map(|tr| &tr.clips).filter(|c| c.start < t && c.end() > t);
            under.map(|c| c.id).collect()
        } else {
            self.selection.clone()
        };
        all.into_iter().filter(|id| !self.locked(*id)).collect()
    }
    pub fn split(&mut self) {
        let t = self.project.snap(self.playhead);
        let new: Vec<u64> = self.targets().into_iter().filter_map(|id| self.project.split(id, t)).collect();
        if !self.selection.is_empty() && !new.is_empty() {
            self.selection = new;
        }
    }
    /// Cuts off everything before (or after) the playhead.
    fn trim_to_playhead(&mut self, left: bool) {
        let t = self.project.snap(self.playhead);
        for id in self.targets() {
            if let Some(c) = self.project.clip_mut(id).filter(|c| c.start + 1e-6 < t && c.end() - 1e-6 > t) {
                if left {
                    c.trim_left(t);
                } else {
                    c.dur = t - c.start;
                }
            }
        }
    }
    pub fn delete(&mut self, ripple: bool) {
        for id in std::mem::take(&mut self.selection) {
            if !self.locked(id) {
                self.project.delete(id, ripple);
            }
        }
    }
    fn copied(&self) -> Vec<(TrackKind, Clip)> {
        let tracks = self.project.tracks.iter();
        tracks.flat_map(|t| t.clips.iter().filter(|c| self.selection.contains(&c.id)).map(|c| (t.kind, c.clone()))).collect()
    }
    fn paste(&mut self, clips: Vec<(TrackKind, Clip)>, at: f64) {
        let first = clips.iter().map(|c| c.1.start).fold(f64::INFINITY, f64::min);
        let before = self.project.clone();
        let mut ids = vec![];
        // Copies make a group of their own.
        let mut groups = HashMap::new();
        for (kind, mut c) in clips {
            c.id = self.project.new_id();
            if c.group > 0 {
                c.group = *groups.entry(c.group).or_insert_with(|| self.project.new_id());
            }
            c.start = at + c.start - first;
            ids.push(c.id);
            self.place(c, kind, None);
        }
        // The clipboard can hold anything.
        if self.project.validate().is_err() {
            self.project = before;
            return;
        }
        self.selection = ids;
    }

    fn keys(&mut self, ctx: &egui::Context) {
        // Files dropped from outside go on the timeline when that is where they land.
        let (dropped, pos) = ctx.input(|i| (i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect::<Vec<_>>(), i.pointer.latest_pos()));
        if let Some(p) = dropped.iter().find(|p| p.extension().is_some_and(|e| e == "offcut")) {
            self.ask_then(ctx, Then::Open(Some(p.clone())));
        } else if !dropped.is_empty() {
            let on_timeline = pos.is_some_and(|p| self.view.lanes.contains(p));
            self.import(dropped, on_timeline.then_some(self.playhead));
        }
        if self.full && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, K::Escape)) {
            self.fullscreen(ctx, false);
        }
        if self.home.is_some() || self.canvas || self.shortcuts || ctx.egui_wants_keyboard_input() || self.export.is_some() || self.asking.is_some() || !self.left_out.is_empty() {
            return;
        }
        let hit = |m: Modifiers, k: K| ctx.input_mut(|i| i.consume_key(m, k));
        let (cmd, shift, none) = (Modifiers::COMMAND, Modifiers::SHIFT, Modifiers::NONE);
        if hit(cmd | shift, K::Z) || hit(cmd, K::Y) {
            self.step(false);
        }
        if hit(cmd, K::Z) {
            self.step(true);
        }
        if hit(cmd | shift, K::S) {
            self.detach();
        }
        if hit(cmd | shift, K::B) {
            self.selection.clear();
            self.split();
        }
        if hit(cmd, K::B) {
            self.split();
        }
        if hit(cmd, K::E) {
            self.start_form();
        }
        if hit(cmd, K::F) {
            self.fullscreen(ctx, !self.full);
        }
        if hit(cmd | shift, K::G) {
            self.project.group(&self.selection, false);
        }
        if hit(cmd, K::G) && self.selection.len() > 1 {
            self.project.group(&self.selection, true);
        }
        if hit(none, K::M) {
            self.project.toggle_mark(self.playhead);
        }
        if hit(cmd, K::J) {
            self.mark_beat();
        }
        if hit(cmd, K::R) {
            self.side = inspector::Side::Speed;
        }
        if hit(cmd, K::Equals) || hit(cmd, K::Plus) {
            self.view.zoom = (self.view.zoom * 1.25).min(1500.0);
        }
        if hit(cmd, K::Minus) {
            self.view.zoom = (self.view.zoom / 1.25).max(1.0);
        }
        if hit(shift, K::Z) {
            self.view.fit(self.project.duration());
        }
        if hit(shift | Modifiers::ALT, K::K) {
            self.toggle_key();
        }
        if hit(none, K::P) {
            self.project.magnet = !self.project.magnet;
        }
        if hit(none, K::N) {
            self.view.snap = !self.view.snap;
        }
        for (k, back) in [(K::ArrowUp, true), (K::ArrowDown, false)] {
            if hit(none, k)
                && let Some(t) = self.edge_beside(back)
            {
                self.seek(t);
            }
        }
        if hit(cmd, K::S) {
            self.save(false);
        }
        if hit(cmd, K::O) {
            self.ask_then(ctx, Then::Open(None));
        }
        if hit(cmd, K::N) {
            self.ask_then(ctx, Then::New);
        }
        if hit(cmd, K::I) {
            self.pick_files();
        }
        if hit(cmd, K::A) {
            self.selection = self.project.tracks.iter().flat_map(|t| &t.clips).map(|c| c.id).collect();
        }
        if hit(cmd, K::D) {
            let c = self.copied();
            let end = c.iter().map(|c| c.1.end()).fold(0.0, f64::max);
            self.paste(c, end);
        }
        let with_shift = ctx.input(|i| i.modifiers.shift);
        for e in ctx.input(|i| i.events.clone()) {
            match e {
                egui::Event::Copy if with_shift => self.style = self.selection.first().and_then(|id| self.project.clip(*id)).cloned(),
                egui::Event::Paste(_) if with_shift => self.paste_style(),
                egui::Event::Copy | egui::Event::Cut if !self.selection.is_empty() => {
                    if let Ok(s) = serde_json::to_string(&self.copied()) {
                        ctx.copy_text(s);
                    }
                    if e == egui::Event::Cut {
                        self.delete(false);
                    }
                }
                egui::Event::Paste(s) => {
                    if let Ok(c) = serde_json::from_str(&s) {
                        self.paste(c, self.playhead);
                    }
                }
                _ => {}
            }
        }
        if hit(none, K::Space) {
            self.toggle_play();
        }
        if hit(none, K::S) {
            self.split();
        }
        if hit(none, K::K) {
            self.toggle_key();
        }
        if hit(none, K::Q) {
            self.trim_to_playhead(true);
        }
        if hit(none, K::W) {
            self.trim_to_playhead(false);
        }
        if hit(shift, K::Delete) || hit(shift, K::Backspace) {
            self.delete(true);
        }
        if hit(none, K::Delete) || hit(none, K::Backspace) {
            self.delete(false);
        }
        let f = self.project.frame();
        for (k, by) in [(K::ArrowLeft, -f), (K::ArrowRight, f)] {
            if hit(shift, k) {
                self.seek(self.playhead + by * 10.0);
            }
            if hit(none, k) {
                self.seek(self.playhead + by);
            }
        }
        if hit(none, K::Home) {
            self.seek(0.0);
        }
        if hit(none, K::End) {
            self.seek(self.project.duration());
        }
    }

    fn pick_files(&mut self) {
        if let Some(f) = rfd::FileDialog::new().pick_files() {
            self.import(f, None);
        }
    }

    // ---- panels ----

    fn top(&mut self, ui: &mut egui::Ui) {
        let whole = ui.max_rect();
        ui.horizontal_centered(|ui| {
            let ctx = ui.ctx().clone();
            ui.label(egui::RichText::new("Offcut").strong().size(15.0).color(TEXT()));
            ui.add_space(6.0);
            ui.menu_button("Menu", |ui| {
                if ui.button("Back to home page").clicked() {
                    self.ask_then(&ctx, Then::Home);
                }
                if ui.button("New project").clicked() {
                    self.ask_then(&ctx, Then::New);
                }
                if ui.button("Open project…").clicked() {
                    self.ask_then(&ctx, Then::Open(None));
                }
                ui.menu_button("Open from CapCut", |ui| {
                    let all = capcut::projects();
                    if all.is_empty() {
                        ui.weak("No CapCut projects on this computer.");
                    }
                    egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                        for (name, file) in all {
                            if ui.button(name).clicked() {
                                self.ask_then(&ctx, Then::Bring(file));
                                ui.close();
                            }
                        }
                    });
                });
                if ui.button("Save").clicked() {
                    self.save(false);
                }
                if ui.button("Save as…").clicked() {
                    self.save(true);
                }
                ui.menu_button("Theme", |ui| {
                    let now = THEME.load(Ordering::Relaxed);
                    for (i, name) in THEMES.iter().enumerate() {
                        if ui.radio(now as usize == i, *name).clicked() {
                            self.set_theme(i as u8, &ctx);
                            ui.close();
                        }
                    }
                });
                ui.separator();
                if ui.button("Import…").clicked() {
                    self.pick_files();
                }
                if ui.button("Export captions…").on_hover_text("All texts, as an SRT file").clicked() {
                    let srt = captions::write(&self.project);
                    if srt.is_empty() {
                        self.say("There is no text on the timeline.");
                    } else if let Some(path) = rfd::FileDialog::new().add_filter("Captions", &["srt"]).set_file_name(format!("{}.srt", self.name())).save_file() {
                        self.say(match std::fs::write(path.with_extension("srt"), srt) {
                            Ok(()) => "Captions exported.".into(),
                            Err(e) => format!("Could not write it: {e}"),
                        });
                    }
                }
                if ui.add_enabled(self.project.duration() > 0.0, egui::Button::new("Export still frame…")).clicked()
                    && let Some(path) = rfd::FileDialog::new().add_filter("Picture", &["png"]).set_file_name("frame.png").save_file()
                {
                    let (p, t, tx, device, queue) = (self.project.clone(), self.playhead, self.tx.clone(), self.gpu.device.clone(), self.gpu.queue.clone());
                    std::thread::spawn(move || {
                        let path = path.with_extension("png");
                        let done = export::still(&p, t, &path, &mut Compositor::new(device, queue));
                        tx.send(Msg::Exported(done.map(|()| path))).ok();
                    });
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = egui::Button::new(egui::RichText::new("Export").color(INK())).fill(ACCENT());
                if ui.add_enabled(self.project.duration() > 0.0, go).on_hover_text("Export (Ctrl E)").clicked() {
                    self.start_form();
                }
                if icons::button(ui, icons::KEYBOARD, "Shortcuts", true, false) {
                    self.shortcuts = true;
                }
                if self.busy > 0 {
                    ui.spinner();
                }
            });
        });
        let name = if self.unsaved() { format!("{} (not saved)", self.name()) } else { self.name() };
        ui.painter().text(whole.center(), Align2::CENTER_CENTER, name, FontId::proportional(13.0), TEXT());
    }

    /// The start screen.
    fn home(&mut self, ui: &mut egui::Ui, home: &Home) {
        let ctx = ui.ctx().clone();
        let room = ui.available_rect_before_wrap();
        let wide = (room.width() - 80.0).clamp(300.0, 1100.0);
        let page = Rect::from_min_max(pos2(room.center().x - wide / 2.0, room.top() + 24.0), pos2(room.center().x + wide / 2.0, room.bottom() - 10.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
            let (rect, r) = ui.allocate_exact_size(vec2(wide, 110.0), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "New project"));
            ui.painter().rect_filled(rect, 8.0, if r.hovered() { ACCENT().gamma_multiply(0.45) } else { ACCENT().gamma_multiply(0.28) });
            icons::paint(ui.painter(), icons::PLUS, rect.center() - vec2(0.0, 14.0), 24.0, Color32::WHITE);
            ui.painter().text(rect.center() + vec2(0.0, 20.0), Align2::CENTER_CENTER, "New project", FontId::proportional(15.0), Color32::WHITE);
            if r.clicked() {
                self.home = None;
            }
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Projects").strong().size(16.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Open project…").clicked() {
                        self.go(&ctx, Then::Open(None));
                    }
                });
            });
            ui.add_space(6.0);
            if home.recent.is_empty() && home.capcut.is_empty() {
                ui.weak("Projects you save show up here, and so do the ones from CapCut.");
            }
            let of = |p: &PathBuf| p.file_stem().map_or(String::new(), |n| n.to_string_lossy().into_owned());
            let mine = home.recent.iter().map(|p| (of(p), "Offcut", p, None, Then::Open(Some(p.clone()))));
            let theirs = home.capcut.iter().map(|(name, file, cover)| (name.clone(), "CapCut", file, Some(cover), Then::Bring(file.clone())));
            let cards: Vec<_> = mine.chain(theirs).collect();
            let n = ((wide + 12.0) / 172.0).floor().max(2.0);
            let w = (wide - 14.0 - 12.0 * (n - 1.0)) / n;
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for line in cards.chunks(n as usize) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        for (name, from, file, cover, then) in line {
                            let (rect, r) = ui.allocate_exact_size(vec2(w, w * 9.0 / 16.0 + 46.0), Sense::click());
                            let r = r.on_hover_text(file.display().to_string());
                            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                            let p = ui.painter_at(rect);
                            let pic = Rect::from_min_size(rect.min, vec2(w, w * 9.0 / 16.0));
                            p.rect_filled(pic, 6.0, RAISED());
                            match cover.and_then(|c| self.sketches.get(c)).and_then(|s| s.thumbs.first()) {
                                Some((_, t)) => _ = p.image(t.id(), pic, WHOLE, Color32::WHITE),
                                None => icons::paint(&p, icons::MEDIA, pic.center(), 26.0, DIM()),
                            }
                            if r.hovered() {
                                p.rect_stroke(pic, 6.0, Stroke::new(1.5, ACCENT()), StrokeKind::Inside);
                            }
                            p.text(pic.left_bottom() + vec2(2.0, 5.0), Align2::LEFT_TOP, name, FontId::proportional(13.0), Color32::from_gray(225));
                            p.text(pic.left_bottom() + vec2(2.0, 23.0), Align2::LEFT_TOP, from, FontId::proportional(11.0), DIM());
                            if r.clicked() {
                                self.go(&ctx, then.clone());
                            }
                        }
                    });
                }
            });
        });
    }

    /// What the video is like: its shape, size and speed.
    fn canvas(&mut self, ui: &mut egui::Ui) {
        let p = &mut self.project;
        let sizes = [("Landscape", 1920, 1080), ("Portrait", 1080, 1920), ("Square", 1080, 1080), ("Feed", 1080, 1350), ("Classic", 1440, 1080), ("Cinema", 2560, 1080), ("4K", 3840, 2160)];
        for (name, w, h) in sizes {
            if ui.radio((p.width, p.height) == (w, h), format!("{name}, {w} × {h}")).clicked() {
                (p.width, p.height) = (w, h);
            }
        }
        ui.separator();
        for fps in [24, 25, 30, 50, 60] {
            ui.radio_value(&mut p.fps, fps, format!("{fps} frames per second"));
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Background");
            ui.color_edit_button_srgb(&mut p.background);
            ui.checkbox(&mut p.background_blur, "Blurred picture");
        });
    }

    /// The look of everything, shown while nothing is selected.
    pub fn details(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Details").color(ACCENT()));
        ui.separator();
        let p = &self.project;
        let shape = match (p.width, p.height) {
            (w, h) if w * 9 == h * 16 => "16:9".into(),
            (w, h) if w * 16 == h * 9 => "9:16".into(),
            (w, h) if w == h => "1:1".into(),
            (w, h) if w * 3 == h * 4 => "4:3".into(),
            (w, h) if w * 4 == h * 3 => "3:4".into(),
            (w, h) => format!("{:.2}:1", w as f64 / h as f64),
        };
        let rows = [
            ("Name:", self.name()),
            ("Path:", self.path.as_ref().map_or("Not saved yet".into(), |p| p.display().to_string())),
            ("Aspect ratio:", shape),
            ("Resolution:", format!("{} × {}", p.width, p.height)),
            ("Frame rate:", format!("{}.00fps", p.fps)),
            ("Imported media:", "Stays in its original location".into()),
        ];
        egui::Grid::new("details").num_columns(2).spacing([18.0, 12.0]).show(ui, |ui| {
            for (name, value) in rows {
                ui.label(egui::RichText::new(name).color(DIM()));
                ui.add(egui::Label::new(value).wrap());
                ui.end_row();
            }
        });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
            if ui.button("Modify").clicked() {
                self.canvas = true;
            }
        });
    }

    pub fn media_list(&mut self, ui: &mut egui::Ui) {
        if self.project.media.is_empty() {
            let (rect, r) = ui.allocate_exact_size(ui.available_size() - vec2(0.0, 4.0), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Import"));
            let p = ui.painter();
            p.rect_filled(rect, 6.0, if r.hovered() { RAISED() } else { Color32::from_rgb(34, 34, 38) });
            let at = rect.center();
            p.circle_filled(at - vec2(0.0, 16.0), 13.0, ACCENT());
            icons::paint(p, icons::PLUS, at - vec2(0.0, 16.0), 12.0, Color32::BLACK);
            p.text(at + vec2(0.0, 12.0), Align2::CENTER_CENTER, "Import", FontId::proportional(14.0), Color32::from_gray(225));
            p.text(at + vec2(0.0, 31.0), Align2::CENTER_CENTER, "Videos, photos and audio. You can also drop them here.", FontId::proportional(11.5), DIM());
            if r.clicked() {
                self.pick_files();
            }
            return;
        }
        let (mut place, mut remove, mut relink) = (None, None, None);
        ui.horizontal(|ui| {
            if ui.button("Import").clicked() {
                self.pick_files();
            }
            if self.project.media.iter().any(|m| !m.path.exists())
                && ui.button("Find missing files…").clicked()
                && let Some(dir) = rfd::FileDialog::new().pick_folder()
            {
                self.find_missing(dir, &ui.ctx().clone());
            }
        });
        ui.add_space(2.0);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let room = ui.available_width() - 4.0;
            let n = ((room + 8.0) / 116.0).floor().max(1.0);
            let w = (room - 8.0 * (n - 1.0)) / n;
            for line in self.project.media.chunks(n as usize) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for m in line {
                        let gone = !m.path.exists();
                        let used = self.project.tracks.iter().flat_map(|t| &t.clips).any(|c| c.source == Source::Media(m.id));
                        let high = w * 9.0 / 16.0;
                        let (rect, r) = ui.allocate_exact_size(vec2(w, high + 22.0), Sense::click_and_drag());
                        let r = r.on_hover_text(m.path.display().to_string());
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, m.name()));
                        r.dnd_set_drag_payload(m.id);
                        let p = ui.painter_at(rect);
                        let pic = Rect::from_min_size(rect.min, vec2(w, high));
                        p.rect_filled(pic, 4.0, RAISED());
                        if let Some((_, t)) = self.sketches.get(&m.path).and_then(|l| l.thumbs.first()) {
                            p.image(t.id(), pic, WHOLE, Color32::WHITE);
                        } else if m.kind == MediaKind::Audio {
                            icons::paint(&p, icons::AUDIO, pic.center(), 24.0, ACCENT());
                        }
                        let badge = |at: egui::Pos2, left: bool, s: &str, color| {
                            let g = p.layout_no_wrap(s.into(), FontId::proportional(10.5), color);
                            let size = g.size() + vec2(8.0, 3.0);
                            let b = Rect::from_min_size(if left { at } else { at - vec2(size.x, 0.0) }, size);
                            p.rect_filled(b, 3.0, Color32::from_black_alpha(170));
                            p.galley(b.min + vec2(4.0, 1.5), g, color);
                        };
                        if gone {
                            badge(pic.min + vec2(4.0, 4.0), true, "Missing", Color32::from_rgb(255, 110, 100));
                        } else if used {
                            badge(pic.min + vec2(4.0, 4.0), true, "Added", Color32::WHITE);
                        }
                        if m.kind != MediaKind::Image {
                            badge(pic.right_top() + vec2(-4.0, 4.0), false, &clock(m.duration, 0), Color32::WHITE);
                        }
                        let plus = Rect::from_center_size(pic.right_bottom() - vec2(14.0, 14.0), vec2(20.0, 20.0));
                        if r.hovered() {
                            p.rect_stroke(pic, 4.0, Stroke::new(1.0, ACCENT()), StrokeKind::Inside);
                            p.circle_filled(plus.center(), 9.0, ACCENT());
                            icons::paint(&p, icons::PLUS, plus.center(), 9.0, Color32::BLACK);
                        }
                        p.text(pic.left_bottom() + vec2(1.0, 4.0), Align2::LEFT_TOP, m.name(), FontId::proportional(11.5), Color32::from_gray(200));
                        let on_plus = r.clicked() && r.interact_pointer_pos().is_some_and(|at| plus.contains(at));
                        if on_plus || r.double_clicked() {
                            place = Some(m.id);
                        }
                        r.context_menu(|ui| {
                            if ui.button("Add to track").clicked() {
                                place = Some(m.id);
                            }
                            if ui.button("Link media…").clicked() {
                                relink = Some(m.id);
                            }
                            if ui.button("Delete").clicked() {
                                remove = Some(m.id);
                            }
                        });
                    }
                });
            }
        });
        if let Some(id) = place {
            self.place_media(id, self.playhead, None);
        }
        if let Some(id) = remove {
            if self.project.tracks.iter().flat_map(|t| &t.clips).any(|c| c.source == Source::Media(id)) {
                self.say("That file is used on the timeline.");
            } else {
                self.project.media.retain(|m| m.id != id);
            }
        }
        if let Some(id) = relink
            && let Some(path) = rfd::FileDialog::new().pick_file()
        {
            match ffmpeg::probe(&path, id) {
                Ok(new) => self.relink(new),
                Err(e) => self.say(e),
            }
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let transport = 34.0;
        let area = ui.available_rect_before_wrap();
        let head = if self.full { 0.0 } else { 24.0 };
        if !self.full {
            ui.painter().text(area.min + vec2(2.0, 2.0), Align2::LEFT_TOP, "Player", FontId::proportional(13.0), DIM());
        }
        let stage = Rect::from_min_max(area.min + vec2(0.0, head), area.max - vec2(0.0, transport));
        let (pw, ph) = (self.project.width as f32, self.project.height as f32);
        let fit = ((stage.width() - 16.0) / pw).min((stage.height() - 16.0) / ph).max(0.01);
        let canvas = Rect::from_center_size(stage.center(), vec2(pw * fit, ph * fit));

        // The short side sets the preview size, so portrait is not needlessly large.
        let k = (self.preview_height as f32 / pw.min(ph)).min(1.0);
        let (w, h) = (((pw * k) as u32 & !1).max(2), ((ph * k) as u32 & !1).max(2));
        // The last frame stays up at the very end, instead of black.
        let t = self.playhead.min((self.project.duration() - self.project.frame()).max(0.0));
        if self.export.as_ref().is_none_or(|e| e.running.is_none()) {
            let (tex, loading) = self.comp.render(&self.project, t, w, h, false);
            library::show_texture(&self.gpu, &mut self.preview, tex);
            #[cfg(debug_assertions)]
            if self.playing {
                crate::robot::frame(loading);
            }
            if loading && !self.playing {
                ui.ctx().request_repaint_after(Duration::from_millis(10));
            }
        }
        let p = ui.painter_at(stage);
        p.rect_filled(stage, 0.0, Color32::from_rgb(20, 20, 23));
        if let Some((id, _)) = &self.preview {
            p.image(*id, canvas, WHOLE, Color32::WHITE);
        }
        self.direct(ui, stage, canvas, t);

        let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - transport), area.max);
        let play = Rect::from_center_size(bar.center(), vec2(34.0, 28.0));
        let r = ui.interact(play, ui.scope_id().with("play"), Sense::click());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, if self.playing { "Pause" } else { "Play" }));
        let color = if r.hovered() { ACCENT() } else { Color32::WHITE };
        let c = play.center();
        if self.playing {
            for x in [-4.0, 4.0] {
                ui.painter().rect_filled(Rect::from_center_size(c + vec2(x, 0.0), vec2(4.0, 14.0)), 1.0, color);
            }
        } else {
            ui.painter().add(egui::Shape::convex_polygon(vec![c + vec2(-5.0, -8.0), c + vec2(8.0, 0.0), c + vec2(-5.0, 8.0)], color, Stroke::NONE));
        }
        if r.clicked() {
            self.toggle_play();
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(4.0, 4.0))), |ui| {
            ui.horizontal_centered(|ui| {
                let fps = self.project.fps;
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(egui::RichText::new(timecode(self.playhead, fps)).color(ACCENT()).size(12.0));
                ui.label(egui::RichText::new(timecode(self.project.duration(), fps)).color(DIM()).size(12.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::button(ui, icons::FULL, "Full screen (Ctrl F)", true, self.full) {
                        let ctx = ui.ctx().clone();
                        self.fullscreen(&ctx, !self.full);
                    }
                    ui.menu_button("Ratio", |ui| {
                        let p = &mut self.project;
                        for (name, w, h) in RATIOS {
                            if ui.radio(p.width * h == p.height * w, name).clicked() {
                                (p.width, p.height) = (w, h);
                            }
                        }
                    });
                    ui.menu_button(format!("{}p", self.preview_height), |ui| {
                        for h in [360, 540, 720, 1080] {
                            ui.radio_value(&mut self.preview_height, h, format!("{h}p"));
                        }
                    });
                });
            });
        });
        ui.advance_cursor_after_rect(area);
    }

    /// Selecting, moving and resizing right on the picture.
    fn direct(&mut self, ui: &mut egui::Ui, stage: Rect, canvas: Rect, t: f64) {
        let r = ui.interact(stage, ui.scope_id().with("stage"), Sense::click_and_drag());
        let (cw, ch) = (canvas.width() as f64, canvas.height() as f64);
        // Where each layer is on screen: centre, size and turn.
        let boxes: Vec<(u64, egui::Pos2, egui::Vec2, f32)> = self
            .project
            .layers(t + 1e-6)
            .iter()
            // Covers everything, so clicking the picture would never hit anything else.
            .filter(|l| l.clip.source != Source::Adjust)
            .map(|l| {
                let pic = self.comp.picture_size(l.clip.id, ch);
                let (w, h) = layer_size(l, self.project.media_of(l.clip), pic, cw, ch);
                let c = canvas.center() + vec2((l.x * cw) as f32, (l.y * ch) as f32);
                (l.clip.id, c, vec2((w * l.stretch) as f32, h as f32), l.rotation.to_radians() as f32)
            })
            .collect();
        let inside = |b: &&(u64, egui::Pos2, egui::Vec2, f32), pos: egui::Pos2| {
            let d = egui::emath::Rot2::from_angle(-b.3) * (pos - b.1);
            d.x.abs() <= b.2.x / 2.0 && d.y.abs() <= b.2.y / 2.0
        };
        let under = |pos: egui::Pos2| boxes.iter().rev().find(|b| inside(b, pos));
        if r.clicked()
            && let Some(pos) = r.interact_pointer_pos()
        {
            self.selection = under(pos).map_or(vec![], |b| self.project.together(b.0));
        }
        // The corners of what is selected, and the handle that turns it.
        let corners = |b: &(u64, egui::Pos2, egui::Vec2, f32)| {
            let rot = egui::emath::Rot2::from_angle(b.3);
            [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| b.1 + rot * vec2(x * b.2.x, y * b.2.y))
        };
        let knob = |b: &(u64, egui::Pos2, egui::Vec2, f32)| {
            let at = |gap: f32| b.1 + egui::emath::Rot2::from_angle(b.3) * vec2(0.0, b.2.y / 2.0 + gap);
            if stage.shrink(6.0).contains(at(22.0)) { at(22.0) } else { at(-22.0) }
        };
        let picked = boxes.iter().find(|b| self.selection.first() == Some(&b.0) && !self.locked(b.0)).copied();
        // While its mask is being worked on, that is what moves.
        let masking = self.side == inspector::Side::Picture;
        let shape = picked.and_then(|b| {
            let c = self.project.clip(b.0)?;
            let page = if self.project.media_of(c).is_some() { 2 } else { 1 };
            let m = c.look_at(t - c.start).mask.filter(|_| masking && self.pages[0] >= page)?;
            let at = b.1 + egui::emath::Rot2::from_angle(b.3) * vec2(m.x * b.2.x, m.y * b.2.y);
            let (w, h) = match m.shape {
                MaskShape::Half => (1.0, 0.0),
                MaskShape::Strip => (1.0, m.h),
                _ => (m.w, m.h),
            };
            Some(((b.0, at, vec2(w * b.2.x, h * b.2.y), b.3 + m.turn.to_radians()), m))
        });
        let grab = |pos: egui::Pos2| {
            let b = picked?;
            if let Some((b, m)) = shape {
                let d = pos - b.1;
                return Some(match () {
                    _ if knob(&b).distance(pos) <= 10.0 => Grip::MaskTurn(b.0, m, d.angle()),
                    _ if corners(&b).iter().any(|at| at.distance(pos) <= 9.0) => Grip::MaskSize(b.0, m, d.length().max(1.0)),
                    _ => Grip::MaskMove(b.0, m),
                });
            }
            let c = self.project.clip(b.0)?;
            let (l, d) = (t - c.start, pos - b.1);
            if corners(&b).iter().any(|at| at.distance(pos) <= 9.0) {
                return Some(Grip::Size(b.0, c.scale.at(l), d.length().max(1.0)));
            }
            (knob(&b).distance(pos) <= 10.0).then(|| Grip::Turn(b.0, c.rotation.at(l), d.angle()))
        };
        match r.hover_pos().filter(|_| !r.dragged()).and_then(grab) {
            Some(Grip::Turn(..) | Grip::MaskTurn(..)) => ui.ctx().set_cursor_icon(egui::CursorIcon::Grab),
            Some(Grip::Size(..) | Grip::MaskSize(..)) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe),
            _ => {}
        }
        if r.drag_started()
            && let Some(pos) = ui.input(|i| i.pointer.press_origin())
            && let Some(g) = grab(pos)
        {
            self.preview_drag = Some(g);
        } else if r.drag_started()
            && let Some(pos) = ui.input(|i| i.pointer.press_origin())
        {
            // What is selected moves, even when something else is in front of it.
            let hit = boxes.iter().find(|b| self.selection.first() == Some(&b.0) && inside(b, pos)).or_else(|| under(pos));
            self.preview_drag = None;
            if let Some(c) = hit.and_then(|b| self.project.clip(b.0)).filter(|c| !self.locked(c.id)) {
                let l = t - c.start;
                self.preview_drag = Some(Grip::Move(c.id, c.x.at(l), c.y.at(l)));
                self.selection = vec![c.id];
            }
        }
        let tol = self.project.frame() / 2.0;
        // Lines it sticks to, as shares of the canvas.
        let (mut line_x, mut line_y) = (None, None);
        if r.dragged()
            && let Some(grip) = self.preview_drag
            && let Grip::Move(id, ..) | Grip::Size(id, ..) | Grip::Turn(id, ..) | Grip::MaskMove(id, ..) | Grip::MaskSize(id, ..) | Grip::MaskTurn(id, ..) = grip
            && let Some(b) = boxes.iter().find(|b| b.0 == id)
            && let Some(pos) = r.interact_pointer_pos()
            && let Some(c) = self.project.clip_mut(id)
        {
            let l = t - c.start;
            let remask = |c: &mut Clip, m: Mask| c.set_look(l, Look { mask: Some(m), ..c.look_at(l) }, tol);
            let middle = shape.map_or(b.1, |s| s.0.1);
            match grip {
                Grip::MaskMove(_, m) => {
                    let d = egui::emath::Rot2::from_angle(-b.3) * r.total_drag_delta().unwrap_or_default();
                    remask(c, Mask { x: (m.x + d.x / b.2.x).clamp(-1.0, 1.0), y: (m.y + d.y / b.2.y).clamp(-1.0, 1.0), ..m });
                }
                Grip::MaskSize(_, m, far) => {
                    let k = (pos - middle).length() / far;
                    remask(c, Mask { w: (m.w * k).clamp(0.01, 3.0), h: (m.h * k).clamp(0.01, 3.0), ..m });
                }
                Grip::MaskTurn(_, m, angle) => remask(c, Mask { turn: m.turn + ((pos - middle).angle() - angle).to_degrees(), ..m }),
                Grip::Move(_, x, y) => {
                    let d = r.total_drag_delta().unwrap_or_default();
                    // The middle and the edges.
                    let pull = |v: f64, half: f64| [(0.0, 0.5), (half - 0.5, 0.0), (0.5 - half, 1.0)].into_iter().find(|to| (to.0 - v).abs() < 0.01).map_or((v, None), |to| (to.0, Some(to.1)));
                    let (x, at_x) = pull(x + d.x as f64 / cw, b.2.x as f64 / cw / 2.0);
                    let (y, at_y) = pull(y + d.y as f64 / ch, b.2.y as f64 / ch / 2.0);
                    (line_x, line_y) = (at_x, at_y);
                    c.x.set(l, x, tol);
                    c.y.set(l, y, tol);
                }
                Grip::Size(_, size, far) => {
                    let to = (size * ((pos - b.1).length() / far) as f64).clamp(0.01, 20.0);
                    c.scale.set(l, if (to - 1.0).abs() < 0.015 { 1.0 } else { to }, tol);
                }
                Grip::Turn(_, turn, angle) => {
                    let by = ((pos - b.1).angle() - angle).to_degrees() as f64;
                    let to = turn + (by + 540.0).rem_euclid(360.0) - 180.0;
                    let straight = (to / 45.0).round() * 45.0;
                    c.rotation.set(l, if (to - straight).abs() < 3.0 { straight } else { to }, tol);
                }
            }
        }
        let wheel = ui.input(|i| i.smooth_scroll_delta.y);
        if r.hovered()
            && wheel != 0.0
            && let Some(&id) = self.selection.first()
            && !self.locked(id)
            && let Some(c) = self.project.clip_mut(id)
        {
            let l = t - c.start;
            c.scale.set(l, (c.scale.at(l) * (wheel as f64 * 0.002).exp()).clamp(0.01, 20.0), tol);
        }
        let p = ui.painter_at(stage);
        p.rect_stroke(canvas, 0.0, Stroke::new(1.0, Color32::from_gray(50)), StrokeKind::Outside);
        for b in boxes.iter().filter(|b| self.selection.contains(&b.0)) {
            p.add(egui::Shape::closed_line(corners(b).to_vec(), Stroke::new(1.5, ACCENT())));
        }
        if let Some((b, _)) = shape {
            p.add(egui::Shape::closed_line(corners(&b).to_vec(), Stroke::new(1.5, Color32::WHITE)));
        }
        if let Some(b) = shape.map(|s| s.0).or(picked).filter(|_| !self.playing) {
            for at in corners(&b) {
                p.circle(at, 4.5, Color32::WHITE, Stroke::new(1.0, Color32::from_black_alpha(160)));
            }
            p.circle(knob(&b), 8.0, Color32::WHITE, Stroke::new(1.0, Color32::from_black_alpha(160)));
            icons::paint(&p, icons::ROTATE, knob(&b), 11.0, Color32::BLACK);
        }
        let guide = Stroke::new(1.0, Color32::from_rgb(255, 90, 160));
        if let Some(x) = line_x {
            p.vline(canvas.left() + canvas.width() * x, canvas.y_range(), guide);
        }
        if let Some(y) = line_y {
            p.hline(canvas.x_range(), canvas.top() + canvas.height() * y, guide);
        }
    }

    fn windows(&mut self, ctx: &egui::Context) {
        if let Some(then) = self.asking.clone() {
            egui::Modal::new(egui::Id::unique("unsaved")).show(ctx, |ui| {
                ui.heading("Save your changes first?");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let saved = ui.button("Save").clicked() && self.save(false);
                    if saved || ui.button("Don't save").clicked() {
                        self.asking = None;
                        self.go(ctx, then);
                    }
                    if ui.button("Cancel").clicked() {
                        self.asking = None;
                    }
                });
            });
        }
        if !self.left_out.is_empty() {
            egui::Modal::new(egui::Id::unique("left out")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading("Not everything came along");
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for s in &self.left_out {
                        ui.label(s);
                    }
                });
                ui.add_space(8.0);
                if ui.button("OK").clicked() {
                    self.left_out.clear();
                }
            });
        }
        if self.canvas {
            let closed = egui::Modal::new(egui::Id::unique("canvas")).show(ctx, |ui| {
                ui.set_width(300.0);
                ui.heading("Project settings");
                ui.add_space(6.0);
                self.canvas(ui);
                ui.add_space(8.0);
                ui.button("OK").clicked()
            });
            self.canvas = !(closed.inner || closed.should_close());
        }
        if self.shortcuts {
            let closed = egui::Modal::new(egui::Id::unique("shortcuts")).show(ctx, |ui| {
                ui.heading("Shortcuts");
                ui.add_space(6.0);
                inspector::help(ui);
                ui.add_space(8.0);
                ui.button("OK").clicked()
            });
            self.shortcuts = !(closed.inner || closed.should_close());
        }
        if let Some((s, at)) = &self.note
            && at.elapsed().as_secs() < 8
        {
            egui::Area::new(egui::Id::unique("note")).anchor(Align2::CENTER_TOP, vec2(0.0, 48.0)).interactable(false).show(ctx, |ui| {
                egui::Frame::new().fill(Color32::from_rgb(58, 58, 64)).corner_radius(6).inner_margin(10).show(ui, |ui| ui.label(s));
            });
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        let Some(mut form) = self.export.take() else { return };
        let mut keep = true;
        let running = form.running.is_some();
        let shown = egui::Modal::new(egui::Id::unique("export")).show(ctx, |ui| {
            ui.set_width(if running { 340.0 } else { 700.0 });
            ui.heading(format!("Export-{}", form.name));
            ui.add_space(8.0);
            match &form.running {
                Some((progress, since)) => export_progress(ui, progress, *since),
                None => keep = self.export_form(ui, &mut form),
            }
        });
        keep &= form.running.is_some() || !shown.should_close();
        if keep {
            self.export = Some(form);
        }
    }

    /// False when it was cancelled.
    fn export_form(&mut self, ui: &mut egui::Ui, form: &mut ExportForm) -> bool {
        const QUALITY: [(u32, &str); 4] = [(14, "Highest"), (18, "Higher"), (23, "Recommended"), (28, "Lower")];
        const KINDS: [(&str, &str); 4] = [("mp4", "Video (MP4)"), ("mov", "Video (MOV)"), ("gif", "Moving picture (GIF)"), ("mp3", "Sound only (MP3)")];
        let (pw, ph) = (self.project.width as f64, self.project.height as f64);
        let size = |short: u32| {
            let k = short as f64 / pw.min(ph);
            ((pw * k).round() as u32 & !1, (ph * k).round() as u32 & !1)
        };
        let label = |short: u32| format!("{} × {}", size(short).0, size(short).1);
        let before = form.kind;
        let mut go = false;
        ui.horizontal_top(|ui| {
            // Left: the mini player, with its cover button, that plays as the project does.
            let (rect, hit) = ui.allocate_exact_size(vec2(320.0, 180.0), Sense::click());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 6.0, Color32::from_rgb(20, 20, 23));
            let fit = (rect.width() / pw as f32).min(rect.height() / ph as f32);
            let canvas = Rect::from_center_size(rect.center(), vec2(pw as f32 * fit, ph as f32 * fit));
            match &self.preview {
                Some((id, _)) => { p.image(*id, canvas, WHOLE, Color32::WHITE); }
                None => { p.text(rect.center(), Align2::CENTER_CENTER, "Media Not Found", FontId::proportional(13.0), DIM()); }
            }
            let c = rect.center();
            let col = if hit.hovered() { ACCENT() } else { Color32::from_white_alpha(235) };
            if self.playing {
                for x in [-5.0, 5.0] {
                    p.rect_filled(Rect::from_center_size(c + vec2(x, 0.0), vec2(5.0, 18.0)), 1.0, col);
                }
            } else {
                p.add(egui::Shape::convex_polygon(vec![c + vec2(-7.0, -11.0), c + vec2(11.0, 0.0), c + vec2(-7.0, 11.0)], col, Stroke::NONE));
            }
            let chip = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(104.0, 26.0));
            let cover = ui.interact(chip, ui.scope_id().with("cover"), Sense::click());
            p.rect_filled(chip, 5.0, Color32::from_black_alpha(if cover.hovered() { 200 } else { 140 }));
            p.text(chip.center(), Align2::CENTER_CENTER, "Edit cover", FontId::proportional(13.0), Color32::from_gray(230));
            if cover.clicked() {
                let path = form.dir.join(format!("{}.png", form.name));
                let (proj, t) = (self.project.clone(), self.playhead);
                let (device, queue) = (self.gpu.device.clone(), self.gpu.queue.clone());
                match export::still(&proj, t, &path, &mut Compositor::new(device, queue)) {
                    Ok(()) => self.say(format!("Cover saved to {}", path.display())),
                    Err(e) => self.say(e),
                }
            }
            if hit.clicked() && !cover.hovered() {
                self.toggle_play();
            }

            ui.add_space(16.0);
            // Right: timeline name, destination, then the video settings.
            ui.vertical(|ui| {
                ui.set_width(330.0);
                egui::Grid::new("export head").num_columns(2).spacing([12.0, 9.0]).show(ui, |ui| {
                    ui.label("Export timeline");
                    ui.colored_label(ACCENT(), "Timeline 01");
                    ui.end_row();
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(230.0));
                    ui.end_row();
                    ui.label("Export to");
                    ui.horizontal(|ui| {
                        let shown = form.dir.join(format!("{}.{}", form.name, form.kind));
                        ui.add(egui::Label::new(shown.to_string_lossy().into_owned()).truncate());
                        if ui.button("Browse").on_hover_text("Choose folder").clicked()
                            && let Some(dir) = rfd::FileDialog::new().pick_folder()
                        {
                            form.dir = dir;
                        }
                    });
                    ui.end_row();
                });
                ui.add_space(6.0);
                let video = form.kind == "mp4" || form.kind == "mov";
                egui::Grid::new("export form").num_columns(2).spacing([12.0, 9.0]).show(ui, |ui| {
                    if video || form.kind == "gif" {
                        ui.label("Resolution");
                        egui::ComboBox::from_id_salt("size").width(200.0).selected_text(label(form.size)).show_ui(ui, |ui| {
                            for s in [240, 360, 480, 720, 1080, 1440, 2160] {
                                ui.selectable_value(&mut form.size, s, label(s));
                            }
                        });
                        ui.end_row();
                    }
                    if video {
                        ui.label("Bit rate");
                        let name = QUALITY.iter().find(|q| q.0 == form.quality).map_or("", |q| q.1);
                        egui::ComboBox::from_id_salt("quality").width(200.0).selected_text(name).show_ui(ui, |ui| {
                            for (q, name) in QUALITY {
                                ui.selectable_value(&mut form.quality, q, name);
                            }
                        });
                        ui.end_row();
                        ui.label("Codec");
                        let name = self.encoders.iter().find(|e| e.0 == form.encoder).map_or("", |e| e.1);
                        egui::ComboBox::from_id_salt("encoder").width(200.0).selected_text(name).show_ui(ui, |ui| {
                            for (id, name) in &self.encoders {
                                ui.selectable_value(&mut form.encoder, id.to_string(), *name);
                            }
                        });
                        ui.end_row();
                    }
                    ui.label("Format");
                    let name = KINDS.iter().find(|k| k.0 == form.kind).map_or("", |k| k.1);
                    egui::ComboBox::from_id_salt("kind").width(200.0).selected_text(name).show_ui(ui, |ui| {
                        for (kind, name) in KINDS {
                            ui.selectable_value(&mut form.kind, kind, name);
                        }
                    });
                    ui.end_row();
                    if video {
                        ui.label("Frame rate");
                        egui::ComboBox::from_id_salt("rate").width(200.0).selected_text(format!("{}fps", form.fps)).show_ui(ui, |ui| {
                            let mut all = vec![24, 25, 30, 50, 60, self.project.fps];
                            all.sort();
                            all.dedup();
                            for fps in all {
                                ui.selectable_value(&mut form.fps, fps, format!("{fps}fps"));
                            }
                        });
                        ui.end_row();
                    }
                });
            });
        });
        if form.kind != before {
            form.size = if form.kind == "gif" { 360 } else { self.project.height.min(self.project.width) };
        }
        ui.add_space(8.0);
        ui.separator();
        let mut keep = true;
        ui.horizontal(|ui| {
            let dur = self.project.duration();
            // Rough: an approximate bitrate per quality, scaled by the short side.
            let mbps = (form.size as f64 / 1080.0) * match form.quality { 14 => 16.0, 18 => 10.0, 23 => 6.0, _ => 3.5 };
            let mb = if form.kind == "mp3" { dur * 0.032 } else { dur * mbps / 8.0 };
            ui.weak(format!("Duration: {dur:.0}s | Size: about {mb:.0} MB"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let export = egui::Button::new(egui::RichText::new("Export").color(INK())).fill(ACCENT());
                go = ui.add(export).clicked();
                keep = !ui.button("Cancel").clicked();
            });
        });
        if go {
            self.pause();
            let (width, height) = size(form.size);
            let name = if form.name.trim().is_empty() { "video".into() } else { form.name.clone() };
            let path = form.dir.join(format!("{name}.{}", form.kind));
            let s = Settings { path, width, height, encoder: form.encoder.clone(), quality: form.quality };
            form.running = Some((self.start_export(s, form.fps, ui.ctx()), Instant::now()));
        }
        keep
    }

    fn start_export(&self, s: Settings, fps: u32, ctx: &egui::Context) -> Arc<Progress> {
        let progress = Arc::new(Progress::default());
        let (mut p, prog, tx, ctx) = (self.project.clone(), progress.clone(), self.tx.clone(), ctx.clone());
        let (device, queue) = (self.gpu.device.clone(), self.gpu.queue.clone());
        std::thread::spawn(move || {
            let mut comp = Compositor::new(device, queue);
            p.fps = fps;
            tx.send(Msg::Exported(export::run(&p, &s, &mut comp, &prog).map(|()| s.path))).ok();
            ctx.request_repaint();
        });
        progress
    }
}

impl eframe::App for App {
    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let Some(path) = crate::robot::step(ctx, input) {
            let s = Settings { path: path.into(), width: 1280, height: 720, encoder: self.encoders.last().unwrap().0.into(), quality: 18 };
            self.start_export(s, self.project.fps, ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive(&ctx);
        if self.playing {
            self.playhead = self.player.position();
            if self.playhead >= self.project.duration() {
                self.playhead = self.project.duration();
                self.pause();
            }
            ctx.request_repaint();
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_then(&ctx, Then::Quit);
        }
        self.keys(&ctx);
        let back = egui::Frame::new().fill(BACK());
        if let Some(home) = self.home.take() {
            self.home = Some(Home { recent: vec![], capcut: vec![] });
            egui::CentralPanel::default().frame(back).show(ui, |ui| self.home(ui, &home));
            // Unless something was opened meanwhile.
            self.home = self.home.take().map(|_| home);
            return self.windows(&ctx);
        }
        if self.full {
            egui::CentralPanel::default().frame(back).show(ui, |ui| self.preview(ui));
            self.settle(&ctx);
            return;
        }
        let card = || egui::Frame::new().fill(PANEL()).corner_radius(6).inner_margin(8).outer_margin(2);
        ui.painter().rect_filled(ui.max_rect(), 0.0, BACK());
        egui::Panel::top("top").exact_size(38.0).frame(back.inner_margin(egui::Margin::symmetric(10, 0))).show_separator_line(false).show(ui, |ui| self.top(ui));
        if let Some(a) = &self.alarm {
            egui::Panel::top("alarm").show(ui, |ui| ui.colored_label(Color32::from_rgb(255, 110, 90), a));
        }
        egui::Panel::bottom("timeline").frame(card()).show_separator_line(false).resizable(true).default_size(310.0).size_range(140.0..=600.0).show(ui, |ui| {
            self.toolbar(ui);
            timeline::show(self, ui);
        });
        egui::Panel::left("media").frame(card()).show_separator_line(false).resizable(true).default_size(462.0).size_range(240.0..=640.0).show(ui, |ui| library::show(self, ui));
        egui::Panel::right("inspector").frame(card()).show_separator_line(false).resizable(true).default_size(340.0).size_range(280.0..=480.0).show(ui, |ui| inspector::show(self, ui));
        egui::CentralPanel::default().frame(card()).show(ui, |ui| self.preview(ui));
        self.windows(&ctx);
        if egui::DragAndDrop::has_any_payload(&ctx) {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        self.settle(&ctx);
        self.autosave();
    }
}

fn export_progress(ui: &mut egui::Ui, progress: &Progress, since: Instant) {
    let (done, total) = (progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed).max(1));
    ui.add(egui::ProgressBar::new(done as f32 / total as f32).show_percentage());
    let speed = done as f64 / since.elapsed().as_secs_f64().max(0.1);
    if done > 10 {
        ui.weak(format!("{speed:.0} frames per second, {} left", clock((total - done) as f64 / speed, 0)));
    }
    if ui.button("Cancel").clicked() {
        progress.cancel.store(true, Ordering::Relaxed);
    }
    ui.ctx().request_repaint_after(Duration::from_millis(100));
}

/// Everything about a project that can be heard.
fn sound(p: &Project) -> impl PartialEq + use<> {
    let heard = |c: &Clip| {
        let source = match &c.source {
            Source::Media(id) => Some(*id),
            _ => None, // makes no sound
        };
        (source, [c.start, c.dur, c.src_in, c.fade_in, c.fade_out], c.speed.clone(), c.volume.clone(), c.muted, c.transition, (c.voice, c.pitch, c.denoise))
    };
    p.tracks.iter().map(|t| (t.muted, t.clips.iter().map(heard).collect::<Vec<_>>())).collect::<Vec<_>>()
}

fn worker(todo: Receiver<Job>, out: Sender<Msg>, ctx: egui::Context) {
    for job in todo {
        match job {
            Job::Import(path, to_timeline) => {
                let found = ffmpeg::probe(&path, 0);
                let trouble = |e| Msg::Trouble(format!("{}: {e}", path.display()));
                out.send(found.map_or_else(trouble, |m| Msg::Media(m, to_timeline))).ok();
            }
            Job::Beats(id, path) => {
                let beats = ffmpeg::read_mono(&path).map(|p| audio::beats(&p)).unwrap_or_default();
                out.send(Msg::Beats(id, beats)).ok();
            }
            Job::Bake(clip, m, from, len, what) => {
                let (out, ctx) = (out.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let made = bake::run(&m, from, len, what, &made_dir()).and_then(|f| ffmpeg::probe(&f, 0));
                    out.send(Msg::Baked(clip, m.id, from, made)).ok();
                    ctx.request_repaint();
                });
            }
            Job::Freeze(clip, t, m, at) => {
                let still = bake::still(&m, at, &made_dir()).and_then(|f| ffmpeg::probe(&f, 0));
                out.send(Msg::Frozen(clip, t, still)).ok();
            }
            // Slow, so it must not hold up the next import.
            Job::Examine(m) => {
                let (out, ctx) = (out.clone(), ctx.clone());
                std::thread::spawn(move || examine(m, out, ctx));
            }
        }
        ctx.request_repaint();
    }
}

fn examine(m: Media, out: Sender<Msg>, ctx: egui::Context) {
    if m.kind != MediaKind::Audio {
        let n = if m.kind == MediaKind::Image { 1 } else { (m.duration as usize).clamp(1, 12) };
        for i in 0..n {
            let t = m.duration * (i as f64 + 0.5) / n as f64;
            if let Some(d) = ffmpeg::thumbnail(&m, t, THUMB.0, THUMB.1) {
                out.send(Msg::Thumb(m.path.clone(), t, d)).ok();
                ctx.request_repaint();
            }
        }
    }
    if m.has_audio
        && let Some(pcm) = ffmpeg::read_mono(&m.path)
    {
        out.send(Msg::Peaks(m.path, audio::peaks(&pcm))).ok();
        ctx.request_repaint();
    }
}

fn data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("XDG_DATA_HOME")).map(PathBuf::from);
    let dir = base.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?.join("Offcut");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}
/// Where files the editor makes itself go.
fn made_dir() -> PathBuf {
    data_dir().unwrap_or_else(std::env::temp_dir).join("made")
}
fn autosave_path() -> Option<PathBuf> {
    Some(data_dir()?.join("autosave.offcut"))
}
fn forget_autosave() {
    if let Some(p) = autosave_path() {
        std::fs::remove_file(p).ok();
    }
}

/// 1:02.15, where the last part is frames. Without a frame rate, just 1:02.
pub fn clock(t: f64, fps: u32) -> String {
    let frames = (t * fps.max(1) as f64 + 1e-6).floor() as u64;
    let s = frames / fps.max(1) as u64;
    let hms = if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) };
    if fps == 0 { hms } else { format!("{hms}.{:02}", frames % fps as u64) }
}

/// Hours, minutes, seconds and frames.
fn timecode(t: f64, fps: u32) -> String {
    let frames = (t * fps.max(1) as f64 + 1e-6).floor() as u64;
    let (s, fps) = (frames / fps.max(1) as u64, fps.max(1) as u64);
    format!("{:02}:{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60, frames % fps)
}

const RATIOS: [(&str, u32, u32); 8] =
    [("16:9", 1920, 1080), ("4:3", 1440, 1080), ("2.35:1", 2538, 1080), ("2:1", 2160, 1080), ("9:16", 1080, 1920), ("3:4", 1080, 1440), ("4:5", 1080, 1350), ("1:1", 1080, 1080)];

/// Projects opened lately, newest first.
fn recent() -> Vec<PathBuf> {
    let list = data_dir().and_then(|d| std::fs::read_to_string(d.join("recent.txt")).ok()).unwrap_or_default();
    list.lines().map(PathBuf::from).collect()
}
fn remember(path: &Path) {
    let Some(dir) = data_dir() else { return };
    let path = std::path::absolute(path).unwrap_or(path.to_owned());
    let list = std::iter::once(path.clone()).chain(recent().into_iter().filter(|p| *p != path)).take(20);
    std::fs::write(dir.join("recent.txt"), list.map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n")).ok();
}

fn style(ctx: &egui::Context) {
    let p = pal();
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.set_theme(if p.light { egui::Theme::Light } else { egui::Theme::Dark });
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        *v = if p.light { egui::Visuals::light() } else { egui::Visuals::dark() };
        v.panel_fill = p.panel;
        v.window_fill = p.panel;
        v.extreme_bg_color = p.field;
        v.selection.bg_fill = p.accent.gamma_multiply(if p.light { 0.35 } else { 0.55 });
        v.selection.stroke = Stroke::new(1.0, p.accent);
        v.slider_trailing_fill = true;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, if p.light { Color32::from_gray(206) } else { Color32::from_gray(46) });
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        // Control fills: a touch off the panel, lighter on hover in light mode and brighter in dark.
        let base: i32 = if p.light { 230 } else { p.panel.r() as i32 + 14 };
        for (w, d) in [(&mut v.widgets.inactive, 0i32), (&mut v.widgets.hovered, 12), (&mut v.widgets.active, 22), (&mut v.widgets.open, 8)] {
            let g = (if p.light { base - d } else { base + d }).clamp(0, 255) as u8;
            let g2 = (if p.light { base - d - 8 } else { base + d + 8 }).clamp(0, 255) as u8;
            (w.weak_bg_fill, w.bg_fill) = (Color32::from_gray(g), Color32::from_gray(g2));
            (w.bg_stroke, w.expansion, w.fg_stroke) = (Stroke::NONE, 0.0, Stroke::new(1.0, p.text));
        }
        v.override_text_color = Some(p.text);
        s.spacing.item_spacing = vec2(6.0, 5.0);
        s.spacing.button_padding = vec2(8.0, 4.0);
    });
}

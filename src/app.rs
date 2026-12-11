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
use crate::{inspector, text, timeline, track};
use eframe::egui::{self, Align2, Color32, FontId, Key as K, Modifiers, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub const ACCENT: Color32 = Color32::from_rgb(0xF2, 0x8C, 0x38);
pub const THUMB: (u32, u32) = (96, 54);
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
    /// For the clip that started at this second of this file.
    Baked(u64, u64, f64, Result<Media, String>),
    /// A frozen picture, for this clip at this second of the timeline.
    Frozen(u64, f64, Result<Media, String>),
    /// Where what is behind this clip went. The clip started at this second.
    Followed(u64, f64, Result<track::Path, String>),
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
    /// mp4, gif or mp3.
    kind: &'static str,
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
    Open(Option<PathBuf>),
    /// A CapCut project.
    Bring(PathBuf),
    Quit,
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
    /// The clip being moved on the picture, and where it was.
    preview_drag: Option<(u64, f64, f64)>,

    pub tab: Tab,
    pub shapes: bool,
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
    note: Option<(String, Instant)>,
    /// Shown until it is fixed.
    alarm: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, open: Option<PathBuf>) -> Self {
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
            shapes: false,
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
        }
        app
    }

    pub fn say(&mut self, s: impl Into<String>) {
        self.note = Some((s.into(), Instant::now()));
    }

    // ---- files ----

    fn adopt(&mut self, p: Project, path: Option<PathBuf>) {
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
                if lost > 0 {
                    self.say(format!("Files missing: {lost}. Right-click them in the media list to find them."));
                }
            }
            Err(e) => self.say(format!("Could not open {}: {e}", path.display())),
        }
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
    pub fn cut_on_beats(&mut self, id: u64) {
        match self.project.cut_on_beats(id) {
            0 | 1 => self.say("There are no beats to cut on. Select the music and use Mark beats, in its Sound tab."),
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
        let mut track = Track::new(TrackKind::Video);
        for (start, end, content) in &lines {
            let (start, end) = (self.project.snap(*start), self.project.snap(*end));
            // Some files have lines that overlap; the next one wins.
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
        self.project.tracks.push(track);
        self.say(format!("Added {} captions", lines.len()));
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
        let end = clip.end();
        self.place(clip, if m.kind == MediaKind::Audio { TrackKind::Audio } else { TrackKind::Video }, track);
        end
    }
    /// Adds something in front of everything else, and selects it.
    fn add_on_top(&mut self, what: Source, t: f64, dur: f64) -> u64 {
        let clip = Clip::new(self.project.new_id(), what, self.project.snap(t), dur);
        let id = clip.id;
        // In front of everything else on screen.
        let top = self.project.tracks.iter().rposition(|t| t.kind == TrackKind::Video && !t.clips.is_empty()).unwrap_or(0);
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
                        _ => self.say(format!("A clip can have {EFFECTS} effects. Take one off first, in the Look tab.")),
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
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let some = !self.selection.is_empty();
            let any = self.project.duration() > 0.0;
            if icons::button(ui, icons::UNDO, "Undo (Ctrl Z)", !self.undo.is_empty() || self.project != self.settled, false) {
                self.step(true);
            }
            if icons::button(ui, icons::REDO, "Redo (Ctrl Y)", !self.redo.is_empty(), false) {
                self.step(false);
            }
            ui.separator();
            if icons::button(ui, icons::SPLIT, "Split (S)", any, false) {
                self.split();
            }
            if icons::button(ui, icons::TRIM_LEFT, "Cut off everything before the playhead (Q)", any, false) {
                self.trim_to_playhead(true);
            }
            if icons::button(ui, icons::TRIM_RIGHT, "Cut off everything after the playhead (W)", any, false) {
                self.trim_to_playhead(false);
            }
            if icons::button(ui, icons::DELETE, "Delete", some, false) {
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
            if icons::button(ui, icons::FREEZE, "Freeze the picture here", any, false) {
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
            if icons::button(ui, icons::ROTATE, "Turn a quarter", any, false)
                && let Some(id) = self.focus().map(|c| c.id)
            {
                let a = &mut self.project.clip_mut(id).unwrap().rotation;
                a.base = (a.base + 90.0) % 360.0;
                a.keys.iter_mut().for_each(|k| k.v += 90.0);
            }
            if icons::button(ui, icons::DETACH, "Put the sound on its own track", any, false) {
                self.detach();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(6.0);
                let zoom = egui::Slider::new(&mut self.view.zoom, 4.0..=600.0).logarithmic(true).show_value(false);
                ui.add(zoom).on_hover_text("Zoom (Ctrl wheel)");
                if icons::button(ui, icons::FIT, "Show the whole timeline", any, false) {
                    self.view.fit(self.project.duration());
                }
                icons::button(ui, icons::MAGNET, "Snap to edges and beats", true, self.view.snap).then(|| self.view.snap = !self.view.snap);
                let on = self.recorder.is_some();
                if icons::button(ui, icons::MICROPHONE, if on { "Stop recording" } else { "Record your voice" }, true, on) {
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
                        self.left_out.insert(0, format!("Files not where CapCut left them: {gone}. Use Find missing files in the media list."));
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
        for (kind, mut c) in clips {
            c.id = self.project.new_id();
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
        if ctx.egui_wants_keyboard_input() || self.export.is_some() || self.asking.is_some() || !self.left_out.is_empty() {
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
            self.save(true);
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
        for e in ctx.input(|i| i.events.clone()) {
            match e {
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
        ui.horizontal_centered(|ui| {
            let ctx = ui.ctx().clone();
            ui.menu_button("File", |ui| {
                if ui.button("New").clicked() {
                    self.ask_then(&ctx, Then::New);
                }
                if ui.button("Open…").clicked() {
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
                ui.separator();
                if ui.button("Import media…").clicked() {
                    self.pick_files();
                }
                if ui.add_enabled(self.project.duration() > 0.0, egui::Button::new("Save this frame…")).clicked()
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
            ui.menu_button("Canvas", |ui| {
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
            });
            ui.menu_button("Preview", |ui| {
                for h in [360, 540, 720, 1080] {
                    ui.radio_value(&mut self.preview_height, h, format!("{h}p"));
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let go = egui::Button::new(egui::RichText::new("Export").color(Color32::BLACK)).fill(ACCENT);
                if ui.add_enabled(self.project.duration() > 0.0, go).clicked() {
                    let size = self.project.height.min(self.project.width);
                    self.export = Some(ExportForm { kind: "mp4", size, encoder: self.encoders[0].0.into(), quality: 18, running: None });
                }
                let name = self.path.as_ref().and_then(|p| p.file_stem()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned());
                ui.weak(if self.unsaved() { format!("{name} (not saved)") } else { name });
                if self.busy > 0 {
                    ui.spinner();
                }
                if let Some((s, at)) = &self.note
                    && at.elapsed().as_secs() < 8
                {
                    ui.add(egui::Label::new(egui::RichText::new(s).color(ACCENT)).truncate());
                    ui.ctx().request_repaint_after(Duration::from_secs(1));
                }
            });
        });
    }

    pub fn media_list(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong("Media");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Import").clicked() {
                    self.pick_files();
                }
            });
        });
        ui.add_space(4.0);
        if self.project.media.is_empty() {
            ui.weak("Drop videos, pictures and music here.");
            ui.allocate_space(ui.available_size());
            return;
        }
        let (mut place, mut remove, mut relink) = (None, None, None);
        if self.project.media.iter().any(|m| !m.path.exists())
            && ui.button("Find missing files…").clicked()
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            self.find_missing(dir, &ui.ctx().clone());
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for m in &self.project.media {
                let gone = !m.path.exists();
                let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click_and_drag());
                let r = r.on_hover_text(format!("{}\nDouble-click to add at the playhead, or drag to the timeline", m.path.display()));
                r.dnd_set_drag_payload(m.id);
                let p = ui.painter_at(rect);
                if r.hovered() {
                    p.rect_filled(rect, 4.0, Color32::from_gray(44));
                }
                let pic = Rect::from_min_size(rect.min + vec2(3.0, 3.0), vec2(71.0, 40.0));
                p.rect_filled(pic, 3.0, Color32::from_gray(18));
                if let Some((_, t)) = self.sketches.get(&m.path).and_then(|l| l.thumbs.first()) {
                    p.image(t.id(), pic, WHOLE, Color32::WHITE);
                } else if m.kind == MediaKind::Audio {
                    p.text(pic.center(), Align2::CENTER_CENTER, "audio", FontId::proportional(12.0), Color32::from_gray(150));
                }
                let x = pic.right() + 8.0;
                let col = if gone { Color32::from_rgb(230, 90, 80) } else { Color32::from_gray(220) };
                p.text(pos2(x, rect.top() + 7.0), Align2::LEFT_TOP, m.name(), FontId::proportional(13.0), col);
                let info = match m.kind {
                    _ if gone => "missing".to_string(),
                    MediaKind::Image => format!("{} × {}", m.width, m.height),
                    _ => clock(m.duration, 0),
                };
                p.text(pos2(x, rect.top() + 25.0), Align2::LEFT_TOP, info, FontId::proportional(11.5), Color32::from_gray(140));
                if r.double_clicked() {
                    place = Some(m.id);
                }
                r.context_menu(|ui| {
                    if ui.button("Add at playhead").clicked() {
                        place = Some(m.id);
                    }
                    if ui.button("Find file…").clicked() {
                        relink = Some(m.id);
                    }
                    if ui.button("Remove").clicked() {
                        remove = Some(m.id);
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
        let stage = Rect::from_min_max(area.min, area.max - vec2(0.0, transport));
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
        ui.painter().rect_filled(area, 0.0, Color32::from_gray(15));
        let p = ui.painter_at(stage);
        if let Some((id, _)) = &self.preview {
            p.image(*id, canvas, WHOLE, Color32::WHITE);
        }
        self.direct(ui, stage, canvas, t);

        let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - transport), area.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(8.0, 4.0))), |ui| {
            ui.horizontal_centered(|ui| {
                if ui.add_sized([64.0, 24.0], egui::Button::new(if self.playing { "Pause" } else { "Play" })).clicked() {
                    self.toggle_play();
                }
                let fps = self.project.fps;
                ui.monospace(format!("{}  /  {}", clock(self.playhead, fps), clock(self.project.duration(), fps)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!("{} × {}, {fps} fps", self.project.width, self.project.height));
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
            self.selection = under(pos).map(|b| b.0).into_iter().collect();
        }
        if r.drag_started()
            && let Some(pos) = ui.input(|i| i.pointer.press_origin())
        {
            // What is selected moves, even when something else is in front of it.
            let hit = boxes.iter().find(|b| self.selection.first() == Some(&b.0) && inside(b, pos)).or_else(|| under(pos));
            self.preview_drag = None;
            if let Some(c) = hit.and_then(|b| self.project.clip(b.0)).filter(|c| !self.locked(c.id)) {
                let l = t - c.start;
                self.preview_drag = Some((c.id, c.x.at(l), c.y.at(l)));
                self.selection = vec![c.id];
            }
        }
        let tol = self.project.frame() / 2.0;
        if r.dragged()
            && let Some((id, x, y)) = self.preview_drag
            && let Some(c) = self.project.clip_mut(id)
        {
            let d = r.total_drag_delta().unwrap_or_default();
            let pull = |v: f64| if v.abs() < 0.01 { 0.0 } else { v }; // sticks to the middle
            let l = t - c.start;
            c.x.set(l, pull(x + d.x as f64 / cw), tol);
            c.y.set(l, pull(y + d.y as f64 / ch), tol);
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
        for (_, c, s, a) in boxes.iter().filter(|b| self.selection.contains(&b.0)) {
            let rot = egui::emath::Rot2::from_angle(*a);
            let pts = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| *c + rot * vec2(x * s.x, y * s.y));
            p.add(egui::Shape::closed_line(pts.to_vec(), Stroke::new(1.5, ACCENT)));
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
        let Some(mut form) = self.export.take() else { return };
        let mut keep = true;
        egui::Modal::new(egui::Id::unique("export")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading("Export");
            ui.add_space(8.0);
            match &form.running {
                Some((progress, since)) => export_progress(ui, progress, *since),
                None => keep = self.export_form(ui, &mut form),
            }
        });
        if keep {
            self.export = Some(form);
        }
    }

    /// False when it was cancelled.
    fn export_form(&mut self, ui: &mut egui::Ui, form: &mut ExportForm) -> bool {
        const QUALITY: [(u32, &str); 4] = [(14, "Best"), (18, "High"), (23, "Medium"), (28, "Small file")];
        let (pw, ph) = (self.project.width as f64, self.project.height as f64);
        let size = |short: u32| {
            let k = short as f64 / pw.min(ph);
            ((pw * k).round() as u32 & !1, (ph * k).round() as u32 & !1)
        };
        let label = |short: u32| format!("{} × {}", size(short).0, size(short).1);
        const KINDS: [(&str, &str); 3] = [("mp4", "Video (MP4)"), ("gif", "Moving picture (GIF)"), ("mp3", "Sound only (MP3)")];
        let before = form.kind;
        egui::Grid::new("export form").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Kind");
            let name = KINDS.iter().find(|k| k.0 == form.kind).map_or("", |k| k.1);
            egui::ComboBox::from_id_salt("kind").width(200.0).selected_text(name).show_ui(ui, |ui| {
                for (kind, name) in KINDS {
                    ui.selectable_value(&mut form.kind, kind, name);
                }
            });
            ui.end_row();
            if form.kind == "mp3" {
                return;
            }
            ui.label("Size");
            egui::ComboBox::from_id_salt("size").width(200.0).selected_text(label(form.size)).show_ui(ui, |ui| {
                for s in [240, 360, 480, 720, 1080, 1440, 2160] {
                    ui.selectable_value(&mut form.size, s, label(s));
                }
            });
            ui.end_row();
            if form.kind == "gif" {
                return;
            }
            ui.label("Encoder");
            let name = self.encoders.iter().find(|e| e.0 == form.encoder).map_or("", |e| e.1);
            egui::ComboBox::from_id_salt("encoder").width(200.0).selected_text(name).show_ui(ui, |ui| {
                for (id, name) in &self.encoders {
                    ui.selectable_value(&mut form.encoder, id.to_string(), *name);
                }
            });
            ui.end_row();
            ui.label("Quality");
            let name = QUALITY.iter().find(|q| q.0 == form.quality).map_or("", |q| q.1);
            egui::ComboBox::from_id_salt("quality").width(200.0).selected_text(name).show_ui(ui, |ui| {
                for (q, name) in QUALITY {
                    ui.selectable_value(&mut form.quality, q, name);
                }
            });
            ui.end_row();
        });
        if form.kind != before {
            form.size = if form.kind == "gif" { 360 } else { self.project.height.min(self.project.width) };
        }
        ui.add_space(8.0);
        let mut keep = true;
        ui.horizontal(|ui| {
            if ui.button("Export…").clicked() {
                let name = self.path.as_ref().and_then(|p| p.file_stem()).map_or("video".into(), |n| n.to_string_lossy().into_owned());
                let pick = rfd::FileDialog::new().add_filter(form.kind.to_uppercase(), &[form.kind]).set_file_name(format!("{name}.{}", form.kind)).save_file();
                if let Some(path) = pick {
                    self.pause();
                    let (width, height) = size(form.size);
                    let s = Settings { path: path.with_extension(form.kind), width, height, encoder: form.encoder.clone(), quality: form.quality };
                    form.running = Some((self.start_export(s, ui.ctx()), Instant::now()));
                }
            }
            keep = !ui.button("Cancel").clicked();
        });
        keep
    }

    fn start_export(&self, s: Settings, ctx: &egui::Context) -> Arc<Progress> {
        let progress = Arc::new(Progress::default());
        let (p, prog, tx, ctx) = (self.project.clone(), progress.clone(), self.tx.clone(), ctx.clone());
        let (device, queue) = (self.gpu.device.clone(), self.gpu.queue.clone());
        std::thread::spawn(move || {
            let mut comp = Compositor::new(device, queue);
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
            self.start_export(s, ctx);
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
        egui::Panel::top("top").exact_size(38.0).show(ui, |ui| self.top(ui));
        if let Some(a) = &self.alarm {
            egui::Panel::top("alarm").show(ui, |ui| ui.colored_label(Color32::from_rgb(255, 110, 90), a));
        }
        egui::Panel::bottom("timeline").resizable(true).default_size(290.0).size_range(140.0..=600.0).show(ui, |ui| {
            self.toolbar(ui);
            timeline::show(self, ui);
        });
        egui::Panel::left("media").resizable(true).default_size(310.0).size_range(200.0..=520.0).show(ui, |ui| library::show(self, ui));
        egui::Panel::right("inspector").resizable(true).default_size(310.0).size_range(260.0..=460.0).show(ui, |ui| inspector::show(self, ui));
        egui::CentralPanel::no_frame().show(ui, |ui| self.preview(ui));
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

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = Color32::from_gray(27);
        v.window_fill = Color32::from_gray(33);
        v.extreme_bg_color = Color32::from_gray(17);
        v.selection.bg_fill = Color32::from_rgb(0x7A, 0x4A, 0x22);
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.override_text_color = Some(Color32::from_gray(222));
        s.spacing.item_spacing = vec2(6.0, 5.0);
        s.spacing.button_padding = vec2(8.0, 4.0);
    });
}

//! The project: what is on the timeline, and what is visible at a given time.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Ease {
    Linear,
    Smooth,
    In,
    Out,
    Hold,
}
impl Ease {
    pub const ALL: [Ease; 5] = [Ease::Linear, Ease::Smooth, Ease::In, Ease::Out, Ease::Hold];
    pub fn apply(self, u: f64) -> f64 {
        match self {
            Ease::Linear => u,
            Ease::Smooth => u * u * (3.0 - 2.0 * u),
            Ease::In => u * u * u,
            Ease::Out => 1.0 - (1.0 - u).powi(3),
            Ease::Hold => 0.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Key {
    /// Seconds from the start of the clip on the timeline.
    pub t: f64,
    pub v: f64,
    /// Shape of the move from this key to the next.
    pub ease: Ease,
}

/// A value that can be animated. Without keys it is just `base`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Anim {
    pub base: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Key>,
}
impl Anim {
    pub fn new(base: f64) -> Self {
        Self { base, keys: vec![] }
    }
    pub fn at(&self, t: f64) -> f64 {
        let k = &self.keys;
        let (Some(first), Some(last)) = (k.first(), k.last()) else { return self.base };
        if t <= first.t {
            return first.v;
        }
        if t >= last.t {
            return last.v;
        }
        let i = k.partition_point(|k| k.t <= t) - 1;
        let (a, b) = (k[i], k[i + 1]);
        a.v + (b.v - a.v) * a.ease.apply((t - a.t) / (b.t - a.t))
    }
    pub fn key_near(&self, t: f64, tol: f64) -> Option<usize> {
        self.keys.iter().position(|k| (k.t - t).abs() < tol)
    }
    /// Sets the value at `t`: moves the base, or writes a key once the value is animated.
    pub fn set(&mut self, t: f64, v: f64, tol: f64) {
        if self.keys.is_empty() {
            self.base = v;
        } else {
            self.put_key(t, v, tol);
        }
    }
    pub fn put_key(&mut self, t: f64, v: f64, tol: f64) {
        if let Some(i) = self.key_near(t, tol) {
            self.keys[i].v = v;
        } else {
            let i = self.keys.partition_point(|k| k.t < t);
            self.keys.insert(i, Key { t, v, ease: Ease::Smooth });
        }
    }
    /// The same animation seen from a clip that starts `by` seconds later.
    fn shifted(&self, by: f64) -> Self {
        let mut a = self.clone();
        a.keys.iter_mut().for_each(|k| k.t -= by);
        a
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum MediaKind {
    Video,
    Image,
    Audio,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Media {
    pub id: u64,
    pub path: PathBuf,
    pub kind: MediaKind,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    /// The file does not say how its colours are encoded, and it is HD.
    #[serde(default)]
    pub assume_bt709: bool,
    /// The picture has see-through parts.
    #[serde(default)]
    pub alpha: bool,
}
impl Media {
    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Text {
    pub content: String,
    /// Path of the font file.
    pub font: String,
    /// Pixels, on a canvas 1080 high.
    pub size: f32,
    pub color: [u8; 4],
    pub outline: f32,
    pub outline_color: [u8; 4],
    pub shadow: bool,
}
impl Default for Text {
    fn default() -> Self {
        Self {
            content: "Text".into(),
            font: String::new(),
            size: 96.0,
            color: [255; 4],
            outline: 0.0,
            outline_color: [0, 0, 0, 255],
            shadow: true,
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Source {
    Media(u64),
    Text(Text),
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Blend {
    Normal,
    Add,
    Screen,
    Multiply,
}
impl Blend {
    pub const ALL: [Blend; 4] = [Blend::Normal, Blend::Add, Blend::Screen, Blend::Multiply];
}

/// Colour and shape. Zero means "untouched" for every number.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub temperature: f32,
    pub vignette: f32,
    pub blur: f32,
    pub rgb_split: f32,
    pub grain: f32,
    pub corner: f32,
    /// Left, top, right, bottom, as a share of the picture.
    pub crop: [f32; 4],
    pub flip_h: bool,
    pub flip_v: bool,
    pub blend: Blend,
    pub key_on: bool,
    pub key_color: [f32; 3],
    pub key_tolerance: f32,
    pub key_softness: f32,
}
impl Default for Look {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            temperature: 0.0,
            vignette: 0.0,
            blur: 0.0,
            rgb_split: 0.0,
            grain: 0.0,
            corner: 0.0,
            crop: [0.0; 4],
            flip_h: false,
            flip_v: false,
            blend: Blend::Normal,
            key_on: false,
            key_color: [0.0, 1.0, 0.0],
            key_tolerance: 0.2,
            key_softness: 0.1,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum TransitionKind {
    Crossfade,
    DipToBlack,
    Wipe,
    Slide,
    Zoom,
}
impl TransitionKind {
    pub const ALL: [(TransitionKind, &'static str); 5] = [
        (TransitionKind::Crossfade, "Crossfade"),
        (TransitionKind::DipToBlack, "Dip to black"),
        (TransitionKind::Wipe, "Wipe"),
        (TransitionKind::Slide, "Slide"),
        (TransitionKind::Zoom, "Zoom"),
    ];
}

/// How a clip takes over from the one before it on the same track.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Transition {
    pub kind: TransitionKind,
    pub dur: f64,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub source: Source,
    /// Timeline position and length, in seconds.
    pub start: f64,
    pub dur: f64,
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum MaskShape {
    Circle,
    Box,
    Half,
}

/// Shows only part of a picture. Places and sizes are shares of the picture.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Mask {
    pub shape: MaskShape,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Degrees.
    pub turn: f32,
    pub feather: f32,
    pub invert: bool,
}

    /// Where in the file the clip begins, in file seconds.
    pub src_in: f64,
    pub speed: f64,
    /// Offset from the centre, as a share of the canvas.
    pub x: Anim,
    pub y: Anim,
    /// 1 fits the picture inside the canvas.
    pub scale: Anim,
    pub rotation: Anim,
    pub opacity: Anim,
    pub volume: Anim,
    pub fade_in: f64,
    pub fade_out: f64,
    pub transition: Option<Transition>,
    pub look: Look,
    pub muted: bool,
    /// Beat marks, in file seconds.
    pub mask: Option<Mask>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beats: Vec<f64>,
}
impl Clip {
    pub fn new(id: u64, source: Source, start: f64, dur: f64) -> Self {
        Self {
            id,
            source,
            start,
            dur,
            src_in: 0.0,
            speed: 1.0,
            x: Anim::new(0.0),
            y: Anim::new(0.0),
            scale: Anim::new(1.0),
            rotation: Anim::new(0.0),
            opacity: Anim::new(1.0),
            volume: Anim::new(1.0),
            fade_in: 0.0,
            fade_out: 0.0,
            transition: None,
            mask: None,
            look: Look::default(),
            muted: false,
            beats: vec![],
        }
    }
    pub fn end(&self) -> f64 {
        self.start + self.dur
    }
    pub fn anims_mut(&mut self) -> [&mut Anim; 6] {
        [&mut self.x, &mut self.y, &mut self.scale, &mut self.rotation, &mut self.opacity, &mut self.volume]
    }
    /// Moves the left edge to `start` and keeps everything else where it is on screen.
    pub fn trim_left(&mut self, start: f64) {
        let by = start - self.start;
        self.start = start;
        self.dur -= by;
        self.src_in = (self.src_in + by * self.speed).max(0.0);
        for a in self.anims_mut() {
            *a = a.shifted(by);
        }
    }
    /// Beat marks that fall inside the clip, as timeline seconds.
    pub fn beat_times(&self) -> impl Iterator<Item = f64> + '_ {
        self.beats
            .iter()
            .map(|b| self.start + (b - self.src_in) / self.speed)
            .filter(|t| *t >= self.start && *t <= self.end())
    }
    fn fade(&self, local: f64) -> f64 {
        let mut f = 1.0;
        if self.fade_in > 0.0 {
            f *= (local / self.fade_in).clamp(0.0, 1.0);
        }
        if self.fade_out > 0.0 {
            f *= ((self.dur - local) / self.fade_out).clamp(0.0, 1.0);
        }
        f
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum TrackKind {
    Video,
    Audio,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Track {
    pub kind: TrackKind,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub locked: bool,
    /// Sorted by start, never overlapping.
    pub clips: Vec<Clip>,
}
impl Track {
    pub fn new(kind: TrackKind) -> Self {
        Self { kind, muted: false, hidden: false, locked: false, clips: vec![] }
    }
    pub fn is_free(&self, start: f64, end: f64, ignore: Option<u64>) -> bool {
        !self.clips.iter().any(|c| Some(c.id) != ignore && c.start < end - 1e-6 && c.end() > start + 1e-6)
    }
    pub fn insert(&mut self, clip: Clip) {
        let i = self.clips.partition_point(|c| c.start < clip.start);
        self.clips.insert(i, clip);
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Project {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub media: Vec<Media>,
    /// Video tracks draw in order, so later ones are in front.
    pub tracks: Vec<Track>,
    pub next_id: u64,
}
impl Default for Project {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 30,
            media: vec![],
            tracks: vec![Track::new(TrackKind::Video), Track::new(TrackKind::Video), Track::new(TrackKind::Audio)],
            next_id: 1,
        }
    }
}

/// One picture to draw, with everything that changes over time worked out.
pub struct Layer<'a> {
    pub clip: &'a Clip,
    /// Seconds since the clip started. Past the end while a transition holds the old clip.
    pub local: f64,
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub rotation: f64,
    pub opacity: f64,
    /// How much of the canvas a wipe has uncovered, from the left.
    pub reveal: f64,
}

impl Project {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let s = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let p: Project = serde_json::from_str(&s).map_err(|e| format!("not an Offcut project: {e}"))?;
        p.validate()?;
        Ok(p)
    }
    /// Writes next to the target first, so a crash never leaves half a project behind.
    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        let tmp = path.with_extension("offcut.tmp");
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| e.to_string())
    }
    /// Project files come from anywhere, so reject numbers that would break the renderer.
    pub fn validate(&self) -> Result<(), String> {
        let size = |n: u32| (16..=8192).contains(&n);
        if !size(self.width) || !size(self.height) || !(1..=240).contains(&self.fps) {
            return Err("the canvas size or frame rate is out of range".into());
        }
        for c in self.tracks.iter().flat_map(|t| &t.clips) {
            let ok = c.start.is_finite() && c.start >= 0.0 && c.dur > 0.0 && c.dur.is_finite();
            if !ok || !(0.05..=100.0).contains(&c.speed) || !c.src_in.is_finite() || c.src_in < 0.0 {
                return Err(format!("clip {} has an impossible time or speed", c.id));
            }
        }
        Ok(())
    }
    pub fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
    pub fn duration(&self) -> f64 {
        self.tracks.iter().flat_map(|t| &t.clips).map(Clip::end).fold(0.0, f64::max)
    }
    pub fn snap(&self, t: f64) -> f64 {
        (t * self.fps as f64).round() / self.fps as f64
    }
    pub fn frame(&self) -> f64 {
        1.0 / self.fps as f64
    }
    pub fn media(&self, id: u64) -> Option<&Media> {
        self.media.iter().find(|m| m.id == id)
    }
    pub fn media_of(&self, clip: &Clip) -> Option<&Media> {
        match clip.source {
            Source::Media(id) => self.media(id),
            Source::Text(_) => None,
        }
    }
    pub fn find(&self, id: u64) -> Option<(usize, usize)> {
        self.tracks.iter().enumerate().find_map(|(t, tr)| Some((t, tr.clips.iter().position(|c| c.id == id)?)))
    }
    pub fn clip(&self, id: u64) -> Option<&Clip> {
        self.find(id).map(|(t, c)| &self.tracks[t].clips[c])
    }
    pub fn clip_mut(&mut self, id: u64) -> Option<&mut Clip> {
        self.find(id).map(|(t, c)| &mut self.tracks[t].clips[c])
    }
    /// How long a clip may get before it runs out of file. Pictures and text never do.
    pub fn max_dur(&self, clip: &Clip) -> f64 {
        match self.media_of(clip) {
            Some(m) if m.kind != MediaKind::Image => (m.duration - clip.src_in) / clip.speed,
            _ => f64::INFINITY,
        }
    }
    /// Cuts a clip in two at `t`. Returns the id of the right half.
    pub fn split(&mut self, id: u64, t: f64) -> Option<u64> {
        let (ti, ci) = self.find(id)?;
        let c = &self.tracks[ti].clips[ci];
        if t <= c.start + 1e-6 || t >= c.end() - 1e-6 {
            return None;
        }
        let new = self.new_id();
        let left = &mut self.tracks[ti].clips[ci];
        let mut right = left.clone();
        right.id = new;
        right.trim_left(t);
        right.fade_in = 0.0;
        right.transition = None;
        left.dur = t - left.start;
        left.fade_out = 0.0;
        self.tracks[ti].insert(right);
        Some(new)
    }
    /// Removes a clip. `ripple` pulls everything after it on the track to the left.
    pub fn delete(&mut self, id: u64, ripple: bool) {
        if let Some((t, c)) = self.find(id) {
            let gone = self.tracks[t].clips.remove(c);
            if ripple {
                self.tracks[t].clips[c..].iter_mut().for_each(|c| c.start -= gone.dur);
            }
        }
    }

    /// Everything on screen at `t`, back to front.
    pub fn layers(&self, t: f64) -> Vec<Layer<'_>> {
        let mut out = vec![];
        for track in self.tracks.iter().filter(|t| t.kind == TrackKind::Video && !t.hidden) {
            let Some(i) = track.clips.iter().position(|c| t >= c.start && t < c.end()) else { continue };
            let clip = &track.clips[i];
            let mut new = layer(clip, t);
            if let Some(tr) = clip.transition.filter(|tr| tr.dur > 0.0 && t - clip.start < tr.dur) {
                let p = (t - clip.start) / tr.dur;
                let before = i.checked_sub(1).map(|j| &track.clips[j]).filter(|c| (c.end() - clip.start).abs() < 1e-3);
                let mut old = before.map(|c| {
                    let mut l = layer(c, t);
                    // Its own fade out would already have hidden it.
                    l.opacity = c.opacity.at(l.local);
                    l
                });
                match tr.kind {
                    TransitionKind::Crossfade => new.opacity *= p,
                    TransitionKind::DipToBlack => {
                        new.opacity *= (p * 2.0 - 1.0).max(0.0);
                        if let Some(o) = &mut old {
                            o.opacity *= (1.0 - p * 2.0).max(0.0);
                        }
                    }
                    TransitionKind::Wipe => new.reveal = Ease::Smooth.apply(p),
                    TransitionKind::Slide => {
                        let e = Ease::Smooth.apply(p);
                        new.x += 1.0 - e;
                        if let Some(o) = &mut old {
                            o.x -= e;
                        }
                    }
                    TransitionKind::Zoom => {
                        new.opacity *= p;
                        new.scale *= 0.7 + 0.3 * Ease::Out.apply(p);
                        if let Some(o) = &mut old {
                            o.scale *= 1.0 + 0.4 * p;
                        }
                    }
                }
                out.extend(old);
            }
            out.push(new);
        }
        out
    }
}

fn layer(clip: &Clip, t: f64) -> Layer<'_> {
    let local = t - clip.start;
    Layer {
        clip,
        local,
        x: clip.x.at(local),
        y: clip.y.at(local),
        scale: clip.scale.at(local),
        rotation: clip.rotation.at(local),
        opacity: clip.opacity.at(local) * clip.fade(local),
        reveal: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        let mut p = Project::default();
        p.media.push(Media {
            id: 1,
            path: "a.mp4".into(),
            kind: MediaKind::Video,
            duration: 10.0,
            width: 1920,
            height: 1080,
            has_audio: true,
            assume_bt709: false,
            alpha: false,
        });
        p.tracks[0].insert(Clip::new(2, Source::Media(1), 1.0, 4.0));
        p.next_id = 2;
        p
    }

    #[test]
    fn anim_interpolates_and_clamps() {
        let mut a = Anim::new(5.0);
        assert_eq!(a.at(3.0), 5.0);
        a.put_key(1.0, 0.0, 0.01);
        a.put_key(3.0, 10.0, 0.01);
        a.keys[0].ease = Ease::Linear;
        assert_eq!((a.at(0.0), a.at(2.0), a.at(9.0)), (0.0, 5.0, 10.0));
    }

    #[test]
    fn split_keeps_the_source_and_keys_lined_up() {
        let mut p = project();
        let c = p.clip_mut(2).unwrap();
        c.speed = 2.0;
        c.x.put_key(0.0, 0.0, 0.01);
        c.x.put_key(4.0, 4.0, 0.01);
        c.x.keys[0].ease = Ease::Linear;
        let r = p.split(2, 2.5).unwrap();
        let (l, r) = (p.clip(2).unwrap().clone(), p.clip(r).unwrap().clone());
        assert_eq!((l.start, l.dur, r.start, r.dur), (1.0, 1.5, 2.5, 2.5));
        assert_eq!(r.src_in, 3.0, "1.5 s at double speed is 3 s of file");
        assert_eq!(l.x.at(1.5), r.x.at(0.0), "the animation does not jump at the cut");
        assert!(p.split(2, 1.0).is_none(), "nothing to split at the edge");
    }

    #[test]
    fn ripple_delete_closes_the_gap() {
        let mut p = project();
        let r = p.split(2, 2.0).unwrap();
        p.delete(2, true);
        assert_eq!(p.clip(r).unwrap().start, 1.0);
    }

    #[test]
    fn crossfade_draws_both_clips() {
        let mut p = project();
        let r = p.split(2, 3.0).unwrap();
        assert_eq!(p.layers(3.1).len(), 1);
        p.clip_mut(r).unwrap().transition = Some(Transition { kind: TransitionKind::Crossfade, dur: 1.0 });
        let l = p.layers(3.5);
        assert_eq!((l.len(), l[0].clip.id, l[1].clip.id), (2, 2, r));
        assert!((l[1].opacity - 0.5).abs() < 1e-9);
        assert_eq!(p.layers(4.5).len(), 1);
    }

    #[test]
    fn bad_projects_are_refused() {
        let mut p = project();
        assert!(p.validate().is_ok());
        p.clip_mut(2).unwrap().speed = 0.0;
        assert!(p.validate().is_err());
    }
}

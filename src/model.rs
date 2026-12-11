//! The project: what is on the timeline, and what is visible at a given time.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// An enum whose values have names to show.
macro_rules! named {
    ($(#[$doc:meta])* $name:ident { $($v:ident = $label:literal),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
        pub enum $name { $($v),* }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),*];
            pub fn label(self) -> &'static str {
                match self { $($name::$v => $label),* }
            }
        }
    };
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Ease {
    Linear,
    Smooth,
    In,
    Out,
    Hold,
    Back,
    Bounce,
    Spring,
    /// A drawn curve: two handles, each across and up, both from 0 to 1 across.
    Curve([f32; 4]),
}
impl Ease {
    /// The ready-made ones.
    pub const ALL: [Ease; 8] = [Ease::Linear, Ease::Smooth, Ease::In, Ease::Out, Ease::Back, Ease::Bounce, Ease::Spring, Ease::Hold];
    pub fn apply(self, u: f64) -> f64 {
        match self {
            Ease::Linear => u,
            Ease::Smooth => u * u * (3.0 - 2.0 * u),
            Ease::In => u * u * u,
            Ease::Out => 1.0 - (1.0 - u).powi(3),
            Ease::Hold => 0.0,
            Ease::Back => 1.0 + 2.7 * (u - 1.0).powi(3) + 1.7 * (u - 1.0).powi(2),
            Ease::Bounce => bounce(u),
            Ease::Curve(_) if u <= 0.0 || u >= 1.0 => u.clamp(0.0, 1.0),
            Ease::Curve([x1, y1, x2, y2]) => {
                let along = |a: f32, b: f32, s: f64| 3.0 * (1.0 - s).powi(2) * s * a as f64 + 3.0 * (1.0 - s) * s * s * b as f64 + s.powi(3);
                // Going across never turns back, so halving finds the spot.
                let (x1, x2) = (x1.clamp(0.0, 1.0), x2.clamp(0.0, 1.0));
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..40 {
                    let mid = (lo + hi) / 2.0;
                    if along(x1, x2, mid) < u { lo = mid } else { hi = mid }
                }
                along(y1, y2, hi)
            }
            Ease::Spring => 1.0 - (1.0 - u).powi(2) * (u * 14.0).cos(),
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
    pub fn remove_key(&mut self, t: f64, tol: f64) {
        if let Some(i) = self.key_near(t, tol) {
            let gone = self.keys.remove(i);
            // Taking the last key away must not make the picture jump.
            if self.keys.is_empty() {
                self.base = gone.v;
            }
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

    // The rest treats the value as a speed.

    /// Stretches of steady speed as (start, speed). The first one reaches back forever, the last one on forever.
    fn knots(&self) -> Vec<(f64, f64)> {
        let (Some(first), Some(last)) = (self.keys.first(), self.keys.last()) else { return vec![(f64::NEG_INFINITY, self.base)] };
        let mut out = vec![(f64::NEG_INFINITY, first.v)];
        // Fine enough to look smooth, few enough for FFmpeg.
        let step = ((last.t - first.t) / 48.0).max(0.1);
        let mut t = first.t;
        while t < last.t - 1e-9 {
            let end = (t + step).min(last.t);
            // Some ways to move overshoot, and time cannot stand still.
            out.push((t, self.at((t + end) / 2.0).max(*SPEEDS.start())));
            t = end;
        }
        out.push((last.t, last.v));
        out
    }
    /// The stretches of steady speed between two moments.
    pub fn pieces(&self, from: f64, to: f64) -> Vec<Piece> {
        let knots = self.knots();
        let mut src = self.travelled(from);
        let mut out = vec![];
        for (i, &(start, speed)) in knots.iter().enumerate() {
            let end = knots.get(i + 1).map_or(f64::INFINITY, |k| k.0);
            let (a, b) = (start.max(from), end.min(to));
            if b > a {
                out.push(Piece { at: a, len: b - a, src, speed });
                src += (b - a) * speed;
            }
        }
        out
    }
    /// How far into the file `t` seconds of playing gets.
    pub fn travelled(&self, t: f64) -> f64 {
        let knots = self.knots();
        let (lo, hi) = (t.min(0.0), t.max(0.0));
        let far: f64 = knots
            .iter()
            .enumerate()
            .map(|(i, &(start, speed))| {
                let end = knots.get(i + 1).map_or(f64::INFINITY, |k| k.0);
                (end.min(hi) - start.max(lo)).max(0.0) * speed
            })
            .sum();
        if t < 0.0 { -far } else { far }
    }
    /// How long playing takes to get `src` seconds into the file.
    pub fn time_for(&self, src: f64) -> f64 {
        let pieces = self.pieces(0.0, f64::INFINITY);
        let p = pieces.iter().rev().find(|p| p.src <= src).unwrap_or(&pieces[0]);
        p.at + (src - p.src) / p.speed
    }
    /// The same animation seen from a clip that starts `by` seconds later.
    fn shifted(&self, by: f64) -> Self {
        let mut a = self.clone();
        a.keys.iter_mut().for_each(|k| k.t -= by);
        a
    }
}

/// Speed was a plain number before it could change over time.
fn number_or_anim<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Anim, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Number(f64),
        Anim(Anim),
    }
    Ok(match Either::deserialize(d)? {
        Either::Number(v) => Anim::new(v),
        Either::Anim(a) => a,
    })
}

/// A stretch of steady speed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Piece {
    /// Seconds since the clip started.
    pub at: f64,
    pub len: f64,
    /// File seconds since the clip started.
    pub src: f64,
    pub speed: f64,
}
pub const SPEEDS: std::ops::RangeInclusive<f64> = 0.05..=100.0;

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
    /// -1 left, 0 middle, 1 right.
    pub align: i8,
    /// Extra room between letters, in pixels like the size, and between lines, as a share.
    pub spacing: f32,
    pub leading: f32,
    /// The colour the letters end in at the bottom.
    pub color2: Option<[u8; 4]>,
    pub back: Option<[u8; 4]>,
    pub back_round: f32,
    pub glow: f32,
    pub glow_color: [u8; 4],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// How far around a circle it goes: 1 for nearly all the way, less than 0 for upside down.
    pub bend: f32,
    /// What words turn into as they are sung.
    pub lit_color: [u8; 4],
}
/// Where the words of a text start and end, counted in letters.
pub fn words(s: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = vec![];
    let mut inside = false;
    for (i, ch) in s.chars().enumerate() {
        match (ch.is_whitespace(), inside) {
            (true, _) => inside = false,
            (false, true) => out.last_mut().unwrap().1 = i + 1,
            (false, false) => {
                out.push((i, i + 1));
                inside = true;
            }
        }
    }
    out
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
            align: 0,
            spacing: 0.0,
            leading: 0.0,
            color2: None,
            back: None,
            back_round: 0.2,
            glow: 0.0,
            glow_color: [255, 80, 200, 255],
            bold: false,
            italic: false,
            underline: false,
            bend: 0.0,
            lit_color: [255, 222, 40, 255],
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Source {
    Media(u64),
    Text(Text),
    /// An emoji.
    Sticker(String),
    Fill(Fill),
    /// Puts its look on everything behind it.
    Adjust,
    /// A made-up picture for the library's tiles.
    #[serde(skip)]
    Sample(u8),
}

/// A plain or shaded patch of colour.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Fill {
    pub top: [u8; 4],
    pub bottom: [u8; 4],
    /// Width over height for a shape, or the whole canvas.
    pub aspect: Option<f32>,
}

named! {
    /// The graphics card does the first few by itself. The shader does the rest, and knows them by their order.
    Blend {
        Normal = "Normal", Add = "Add", Screen = "Screen", Multiply = "Multiply", Lighten = "Lighten", Darken = "Darken", Subtract = "Subtract",
        Overlay = "Overlay", SoftLight = "Soft light", HardLight = "Hard light", ColorDodge = "Color dodge", ColorBurn = "Color burn",
        LinearBurn = "Linear burn", Difference = "Difference",
    }
}
impl Blend {
    /// How many of them need no help from the shader.
    pub const SIMPLE: usize = 7;
}

named! {
    /// In the same order as in the shader.
    EffectKind {
        Shake = "Camera shake", Pulse = "Zoom pulse", Wave = "Wave", Ripple = "Ripple", Swirl = "Swirl",
        Fisheye = "Fisheye", Mirror = "Mirror", Kaleidoscope = "Kaleidoscope", Tiles = "Four up", Mosaic = "Mosaic",
        Glitch = "Glitch", Tape = "VHS", Roll = "Film roll", Split = "RGB split", ZoomBlur = "Zoom blur",
        Glow = "Glow", Neon = "Neon edges", Sketch = "Pencil", Invert = "Negative", Poster = "Poster",
        Comic = "Comic dots", Screen = "Old screen", Film = "Old film", Leak = "Light leak", Flash = "Flash",
        Rainbow = "Color cycle", Night = "Night vision", Heat = "Heat camera", Snow = "Snow", Rain = "Rain",
        Sparkle = "Sparkle", Bars = "Cinema bars", Spotlight = "Spotlight",
        Tilt = "Tilt shift", Edge = "Edge blur", Focus = "Focus pull", Rock = "Rocking", Triple = "Three up", Strobe = "Strobe",
        Duotone = "Two colors", Dream = "Dreamy", Fog = "Fog", Embers = "Embers", Bokeh = "Bokeh", Confetti = "Confetti",
        Hearts = "Hearts", Camcorder = "Camcorder",
    }
}
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Effect {
    pub kind: EffectKind,
    pub amount: f32,
    pub speed: f32,
}
/// How many effects one clip can have.
pub const EFFECTS: usize = 4;

/// A colour table from a file.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Lut {
    pub path: PathBuf,
    pub amount: f32,
}

/// One of the ready-made gradings, by name.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Filter {
    pub name: String,
    pub amount: f32,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum MaskShape {
    Circle,
    Box,
    Half,
    Strip,
    Heart,
    Star,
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

/// Colour and shape. Zero means "untouched" for every number.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub temperature: f32,
    pub tint: f32,
    pub hue: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub sharpen: f32,
    pub fade: f32,
    /// Hue, saturation and brightness of one range of colours each, in the order of `HUES`.
    pub hsl: [[f32; 3]; 8],
    /// How far the curves for everything, red, green and blue are lifted, at five brightnesses each.
    pub curves: [[f32; 5]; 4],
    /// For the dark, middle and bright parts: which way on the colour wheel, across and up, and how much brighter.
    pub wheels: [[f32; 3]; 3],
    pub lut: Option<Lut>,
    pub filter: Option<Filter>,
    pub effects: Vec<Effect>,
    pub vignette: f32,
    pub blur: f32,
    pub rgb_split: f32,
    pub grain: f32,
    pub corner: f32,
    /// Left, top, right, bottom, as a share of the picture.
    pub crop: [f32; 4],
    pub flip_h: bool,
    pub flip_v: bool,
    pub mask: Option<Mask>,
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
            tint: 0.0,
            hue: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            sharpen: 0.0,
            fade: 0.0,
            hsl: [[0.0; 3]; 8],
            curves: [[0.0; 5]; 4],
            wheels: [[0.0; 3]; 3],
            lut: None,
            filter: None,
            effects: vec![],
            vignette: 0.0,
            blur: 0.0,
            rgb_split: 0.0,
            grain: 0.0,
            corner: 0.0,
            crop: [0.0; 4],
            flip_h: false,
            flip_v: false,
            mask: None,
            blend: Blend::Normal,
            key_on: false,
            key_color: [0.0, 1.0, 0.0],
            key_tolerance: 0.2,
            key_softness: 0.1,
        }
    }
}

/// The colours that can be changed by themselves. In the same order as in the shader.
pub const HUES: [&str; 8] = ["Red", "Orange", "Yellow", "Green", "Teal", "Blue", "Purple", "Pink"];

impl Look {
    /// Every number that can be animated.
    fn numbers(&mut self) -> Vec<&mut f32> {
        let mut out = vec![
            &mut self.brightness,
            &mut self.contrast,
            &mut self.saturation,
            &mut self.temperature,
            &mut self.tint,
            &mut self.hue,
            &mut self.highlights,
            &mut self.shadows,
            &mut self.sharpen,
            &mut self.fade,
            &mut self.vignette,
            &mut self.blur,
            &mut self.rgb_split,
            &mut self.grain,
            &mut self.corner,
            &mut self.key_tolerance,
            &mut self.key_softness,
        ];
        out.extend(&mut self.crop);
        out.extend(self.hsl.iter_mut().flatten());
        out.extend(self.curves.iter_mut().flatten());
        out.extend(self.wheels.iter_mut().flatten());
        out.extend(self.lut.as_mut().map(|l| &mut l.amount));
        out.extend(self.filter.as_mut().map(|f| &mut f.amount));
        out.extend(self.effects.iter_mut().map(|e| &mut e.amount));
        if let Some(m) = &mut self.mask {
            out.extend([&mut m.x, &mut m.y, &mut m.w, &mut m.h, &mut m.turn, &mut m.feather]);
        }
        out
    }
    /// Somewhere between this and a look of the same makeup.
    fn towards(&self, other: &Look, u: f64) -> Look {
        let (mut out, mut other) = (self.clone(), other.clone());
        for (a, b) in out.numbers().into_iter().zip(other.numbers()) {
            *a += (*b - *a) * u as f32;
        }
        // Overshooting must not turn a crop or a blur inside out.
        for v in [&mut out.sharpen, &mut out.fade, &mut out.vignette, &mut out.blur, &mut out.rgb_split, &mut out.grain, &mut out.corner] {
            *v = v.max(0.0);
        }
        out.crop.iter_mut().for_each(|v| *v = v.clamp(0.0, 0.95));
        out
    }
    /// The same makeup as `new`, with the numbers this one has.
    fn remade(&self, new: &Look) -> Look {
        let mut out = new.clone();
        out.filter.iter_mut().for_each(|f| f.amount = self.filter.as_ref().filter(|old| old.name == f.name).map_or(f.amount, |old| old.amount));
        out.lut.iter_mut().for_each(|l| l.amount = self.lut.as_ref().filter(|old| old.path == l.path).map_or(l.amount, |old| old.amount));
        for e in &mut out.effects {
            e.amount = self.effects.iter().find(|old| old.kind == e.kind).map_or(e.amount, |old| old.amount);
        }
        if let (Some(m), Some(old)) = (&mut out.mask, self.mask) {
            *m = Mask { shape: m.shape, invert: m.invert, ..old };
        }
        // The plain numbers come last, over a copy that lines up with them.
        let mut plain = Look { lut: out.lut.clone(), filter: out.filter.clone(), effects: out.effects.clone(), mask: out.mask, ..self.clone() };
        for (to, from) in out.numbers().into_iter().zip(plain.numbers()) {
            *to = *from;
        }
        out
    }
}

/// The whole look of a clip at one moment.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct LookKey {
    pub t: f64,
    pub look: Look,
    pub ease: Ease,
}

/// What a keyframe holds on to.
#[derive(Clone, Copy, PartialEq)]
pub enum Keyed {
    Place,
    Sound,
    Look,
}

named! {
    TransitionKind {
        Crossfade = "Crossfade", DipToBlack = "Dip to black", DipToWhite = "Flash", Blur = "Blur", Wipe = "Wipe",
        WipeUp = "Wipe up", Diagonal = "Diagonal", Circle = "Circle", Clock = "Clock", Blinds = "Blinds", Doors = "Doors",
        Slide = "Slide", SlideUp = "Slide up", Cover = "Cover", Drop = "Drop in", Whip = "Whip pan", Squeeze = "Squeeze",
        Zoom = "Zoom", Punch = "Punch in", Spin = "Spin", Flip = "Flip", Glitch = "Glitch", Mosaic = "Mosaic", Strobe = "Strobe",
        WipeLeft = "Wipe left", WipeDown = "Wipe down", Diamond = "Diamond", Shutters = "Shutters", Checkers = "Checkers",
        SlideRight = "Slide right", SlideDown = "Slide down", WhipUp = "Whip up", PullOut = "Pull out", Shake = "Shake",
        Swing = "Swing", Stretch = "Stretch", Glow = "Glow", Pop = "Pop",
        Dissolve = "Dissolve", Heart = "Heart", Star = "Star", Fan = "Fan", Zigzag = "Zigzag", Roll = "Roll", Bounce = "Bounce in",
        WhipRight = "Whip right", WhipDown = "Whip down",
    }
}
named! {
    /// How a clip comes on screen. Backwards, how it leaves.
    MotionKind {
        Fade = "Fade", Up = "Slide up", Down = "Slide down", Left = "Slide left", Right = "Slide right",
        Zoom = "Zoom in", Shrink = "Zoom out", Pop = "Pop", Drop = "Drop", Spin = "Spin", Flip = "Flip", Blur = "Blur",
        Swing = "Swing", Glitch = "Glitch", Wipe = "Wipe", Circle = "Circle", Mosaic = "Mosaic", Type = "Typewriter",
        Words = "Word by word",
    }
}
impl MotionKind {
    /// Only means something for words.
    pub fn wordy(self) -> bool {
        matches!(self, MotionKind::Type | MotionKind::Words)
    }
}
named! {
    /// What a clip keeps doing while it is on screen.
    CycleKind {
        Pulse = "Pulse", Shake = "Shake", Float = "Float", Swing = "Swing", Spin = "Spin", Flicker = "Flicker",
        Bounce = "Bounce", Wobble = "Wobble", DriftIn = "Slow zoom in", DriftOut = "Slow zoom out", Pan = "Slow pan",
        Karaoke = "Karaoke", Spoken = "Word highlight",
    }
}
impl CycleKind {
    /// Only means something for words.
    pub fn wordy(self) -> bool {
        matches!(self, CycleKind::Karaoke | CycleKind::Spoken)
    }
}
named! {
    Voice {
        Chipmunk = "Chipmunk", High = "High", Low = "Low", Monster = "Monster", Robot = "Robot", Echo = "Echo", Hall = "Hall",
        Phone = "Phone", Megaphone = "Megaphone", Underwater = "Underwater", Alien = "Alien",
    }
}
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Motion {
    pub kind: MotionKind,
    pub dur: f64,
}
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Cycle {
    pub kind: CycleKind,
    pub speed: f64,
}

/// How a clip takes over from the one before it on the same track.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Transition {
    pub kind: TransitionKind,
    pub dur: f64,
    /// How much the two clips were pushed together for it.
    #[serde(default)]
    pub overlap: f64,
}
impl Transition {
    pub fn new(kind: TransitionKind, dur: f64) -> Self {
        Self { kind, dur, overlap: 0.0 }
    }
}

fn plain() -> Anim {
    Anim::new(1.0)
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub source: Source,
    /// Timeline position and length, in seconds.
    pub start: f64,
    pub dur: f64,
    /// Where in the file the clip begins, in file seconds.
    pub src_in: f64,
    /// File seconds per timeline second.
    #[serde(deserialize_with = "number_or_anim")]
    pub speed: Anim,
    /// Offset from the centre, as a share of the canvas.
    pub x: Anim,
    pub y: Anim,
    /// 1 fits the picture inside the canvas.
    pub scale: Anim,
    /// How many times wider than it should be.
    #[serde(default = "plain")]
    pub wide: Anim,
    pub rotation: Anim,
    pub opacity: Anim,
    pub volume: Anim,
    pub fade_in: f64,
    pub fade_out: f64,
    pub transition: Option<Transition>,
    /// How it looks while the look has no keyframes.
    pub look: Look,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub look_keys: Vec<LookKey>,
    pub muted: bool,
    #[serde(default)]
    pub enter: Option<Motion>,
    #[serde(default)]
    pub leave: Option<Motion>,
    #[serde(default)]
    pub cycle: Option<Cycle>,
    #[serde(default)]
    pub voice: Option<Voice>,
    /// Semitones.
    #[serde(default)]
    pub pitch: f64,
    /// Takes out steady background noise.
    #[serde(default)]
    pub denoise: bool,
    /// Beat marks, in file seconds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beats: Vec<f64>,
    /// How far it smears along the way it moves, in frames either way.
    #[serde(default)]
    pub motion_blur: f32,
    /// Clips with the same number are selected and moved together. 0 is for none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub group: u64,
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}
impl Clip {
    pub fn new(id: u64, source: Source, start: f64, dur: f64) -> Self {
        Self {
            id,
            source,
            start,
            dur,
            src_in: 0.0,
            speed: Anim::new(1.0),
            x: Anim::new(0.0),
            y: Anim::new(0.0),
            scale: Anim::new(1.0),
            wide: plain(),
            rotation: Anim::new(0.0),
            opacity: Anim::new(1.0),
            volume: Anim::new(1.0),
            fade_in: 0.0,
            fade_out: 0.0,
            transition: None,
            look: Look::default(),
            look_keys: vec![],
            muted: false,
            enter: None,
            leave: None,
            cycle: None,
            voice: None,
            pitch: 0.0,
            denoise: false,
            beats: vec![],
            motion_blur: 0.0,
            group: 0,
        }
    }
    pub fn end(&self) -> f64 {
        self.start + self.dur
    }
    pub fn anims_mut(&mut self) -> [&mut Anim; 8] {
        [&mut self.speed, &mut self.x, &mut self.y, &mut self.scale, &mut self.rotation, &mut self.opacity, &mut self.volume, &mut self.wide]
    }
    /// The transition it starts with, which is over when the clip is.
    pub fn crossing(&self) -> Option<Transition> {
        self.transition.filter(|t| t.dur > 0.0).map(|t| Transition { dur: t.dur.min(self.dur), ..t })
    }
    /// What it looks like at `t` seconds in.
    pub fn look_at(&self, t: f64) -> Look {
        let k = &self.look_keys;
        let i = k.partition_point(|k| k.t <= t);
        match (i.checked_sub(1).map(|i| &k[i]), k.get(i)) {
            (Some(a), Some(b)) => a.look.towards(&b.look, a.ease.apply((t - a.t) / (b.t - a.t))),
            (Some(only), None) | (None, Some(only)) => only.look.clone(),
            (None, None) => self.look.clone(),
        }
    }
    /// Changes the look, or the look at this moment once it is animated.
    pub fn set_look(&mut self, t: f64, new: Look, tol: f64) {
        // Filters and effects come and go everywhere. Only how strong they are changes over time.
        for k in &mut self.look_keys {
            k.look = k.look.remade(&new);
        }
        if !self.look_keys.is_empty() && self.look_at(t) != new {
            self.put_look_key(t, new.clone(), tol);
        }
        self.look = new;
    }
    pub fn put_look_key(&mut self, t: f64, look: Look, tol: f64) {
        match self.look_keys.iter().position(|k| (k.t - t).abs() < tol) {
            Some(i) => self.look_keys[i].look = look,
            None => {
                let i = self.look_keys.partition_point(|k| k.t < t);
                self.look_keys.insert(i, LookKey { t, look, ease: Ease::Smooth });
            }
        }
    }
    pub fn remove_look_key(&mut self, t: f64, tol: f64) {
        if let Some(i) = self.look_keys.iter().position(|k| (k.t - t).abs() < tol) {
            self.look = self.look_keys.remove(i).look;
        }
    }
    /// The moments that have keyframes, in order.
    pub fn key_times(&self) -> Vec<f64> {
        let all = [&self.speed, &self.x, &self.y, &self.scale, &self.rotation, &self.opacity, &self.volume, &self.wide];
        let looks = self.look_keys.iter().map(|k| k.t);
        let mut t: Vec<f64> = all.into_iter().flat_map(|a| &a.keys).map(|k| k.t).chain(looks).filter(|t| *t >= -1e-6 && *t <= self.dur + 1e-6).collect();
        t.sort_by(f64::total_cmp);
        t.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
        t
    }
    pub fn has_key(&self, t: f64, tol: f64) -> bool {
        self.key_times().iter().any(|k| (k - t).abs() < tol)
    }
    /// Holds on to how the clip is at `t`, or lets go when it already does.
    pub fn toggle_key(&mut self, t: f64, tol: f64, what: Keyed) {
        if self.has_key(t, tol) {
            self.remove_keys(t, tol);
            return;
        }
        match what {
            Keyed::Look => self.put_look_key(t, self.look_at(t), tol),
            Keyed::Sound => self.volume.put_key(t, self.volume.at(t), tol),
            Keyed::Place => [&mut self.x, &mut self.y, &mut self.scale, &mut self.wide, &mut self.rotation, &mut self.opacity].into_iter().for_each(|a| a.put_key(t, a.at(t), tol)),
        }
    }
    pub fn remove_keys(&mut self, t: f64, tol: f64) {
        self.anims_mut().into_iter().for_each(|a| a.remove_key(t, tol));
        self.remove_look_key(t, tol);
    }
    /// How the clip moves on from the keyframe at `t`.
    pub fn set_ease(&mut self, t: f64, ease: Ease, tol: f64) {
        for a in self.anims_mut() {
            a.keys.iter_mut().filter(|k| (k.t - t).abs() < tol).for_each(|k| k.ease = ease);
        }
        self.look_keys.iter_mut().filter(|k| (k.t - t).abs() < tol).for_each(|k| k.ease = ease);
    }
    /// How the clip moves on from the keyframe at `t`, if there is one.
    pub fn ease_at(&self, t: f64, tol: f64) -> Option<Ease> {
        let all = [&self.x, &self.y, &self.scale, &self.rotation, &self.opacity, &self.volume, &self.speed, &self.wide];
        let looks = self.look_keys.iter().map(|k| (k.t, k.ease));
        all.into_iter().flat_map(|a| &a.keys).map(|k| (k.t, k.ease)).chain(looks).find(|k| (k.0 - t).abs() < tol).map(|k| k.1)
    }
    /// Takes over the keyframe another clip has at `from`, and puts it at `to`. Speed stays, or the clip would change length.
    pub fn paste_key(&mut self, other: &Clip, from: f64, to: f64, tol: f64) {
        for (a, b) in self.anims_mut().into_iter().zip(other.clone().anims_mut()).skip(1) {
            if let Some(i) = b.key_near(from, tol) {
                a.put_key(to, b.keys[i].v, tol);
                let new = a.key_near(to, tol).unwrap();
                a.keys[new].ease = b.keys[i].ease;
            }
        }
        if let Some(k) = other.look_keys.iter().find(|k| (k.t - from).abs() < tol) {
            self.look_keys.iter_mut().for_each(|old| old.look = old.look.remade(&k.look));
            self.put_look_key(to, k.look.clone(), tol);
            self.look_keys.iter_mut().filter(|k| (k.t - to).abs() < tol).for_each(|new| new.ease = k.ease);
            self.look = k.look.clone();
        }
    }
    /// Moves every keyframe at `from` to `to`.
    pub fn move_keys(&mut self, from: f64, to: f64, tol: f64) {
        for a in self.anims_mut() {
            if let Some(i) = a.key_near(from, tol) {
                let k = a.keys.remove(i);
                a.keys.retain(|other| (other.t - to).abs() >= tol);
                let i = a.keys.partition_point(|other| other.t < to);
                a.keys.insert(i, Key { t: to, ..k });
            }
        }
        if let Some(i) = self.look_keys.iter().position(|k| (k.t - from).abs() < tol) {
            let k = self.look_keys.remove(i);
            self.look_keys.retain(|other| (other.t - to).abs() >= tol);
            let i = self.look_keys.partition_point(|other| other.t < to);
            self.look_keys.insert(i, LookKey { t: to, ..k });
        }
    }
    /// Keeps keyframes on the same pictures when a clip gets `k` times as long.
    pub fn stretch_keys(&mut self, k: f64) {
        self.anims_mut().into_iter().skip(1).flat_map(|a| &mut a.keys).for_each(|key| key.t *= k);
        self.look_keys.iter_mut().for_each(|key| key.t *= k);
    }
    /// Goes along a path of (second in the clip, x, y), from where it is when the path starts.
    pub fn go_along(&mut self, path: &[(f64, f64, f64)]) {
        let (Some(first), Some(last)) = (path.first(), path.last()) else { return };
        for (a, at) in [(&mut self.x, 1), (&mut self.y, 2)] {
            let pick = |p: &(f64, f64, f64)| if at == 1 { p.1 } else { p.2 };
            let from = a.at(first.0);
            a.keys.retain(|k| k.t < first.0 - 1e-6 || k.t > last.0 + 1e-6);
            let i = a.keys.partition_point(|k| k.t < first.0);
            a.keys.splice(i..i, path.iter().map(|p| Key { t: p.0, v: from + pick(p) - pick(first), ease: Ease::Linear }));
        }
    }
    /// Takes over how another clip looks and moves, but not what it shows or how long.
    pub fn dress_like(&mut self, other: &Clip) {
        self.look = other.look.clone();
        self.look_keys = other.look_keys.clone();
        (self.enter, self.leave, self.cycle, self.motion_blur) = (other.enter, other.leave, other.cycle, other.motion_blur);
        for (to, from) in self.anims_mut().into_iter().zip(other.clone().anims_mut()).skip(1) {
            *to = from.clone();
        }
        if let (Source::Text(to), Source::Text(from)) = (&mut self.source, &other.source) {
            *to = Text { content: std::mem::take(&mut to.content), ..from.clone() };
        }
    }
    /// Stops moving, and stays as it is at `t`.
    pub fn settle_at(&mut self, t: f64) {
        self.look = self.look_at(t);
        self.look_keys.clear();
        self.anims_mut().into_iter().for_each(|a| *a = Anim::new(a.at(t)));
    }
    /// Moves the left edge to `start` and keeps everything else where it is on screen.
    pub fn trim_left(&mut self, start: f64) {
        let by = start - self.start;
        self.start = start;
        self.dur -= by;
        self.src_in = self.src_at(by).max(0.0);
        for a in self.anims_mut() {
            *a = a.shifted(by);
        }
        self.look_keys.iter_mut().for_each(|k| k.t -= by);
    }
    /// The speed curve as (share of the clip, speed), from its start to its end.
    pub fn speed_points(&self) -> Vec<(f64, f64)> {
        let inner = self.speed.keys.iter().filter(|k| k.t > 0.005 * self.dur && k.t < 0.995 * self.dur).map(|k| (k.t / self.dur, k.v));
        std::iter::once((0.0, self.speed.at(0.0))).chain(inner).chain([(1.0, self.speed.at(self.dur))]).collect()
    }
    /// The file second that plays `local` seconds into the clip.
    pub fn src_at(&self, local: f64) -> f64 {
        self.src_in + self.speed.travelled(local)
    }
    /// Beat marks that fall inside the clip, as timeline seconds.
    pub fn beat_times(&self) -> impl Iterator<Item = f64> + '_ {
        let pieces = if self.beats.is_empty() { vec![] } else { self.speed.pieces(0.0, self.dur) };
        pieces.into_iter().flat_map(move |p| {
            let inside = self.beats.iter().map(move |b| (b - self.src_in - p.src) / p.speed).filter(move |t| *t >= 0.0 && *t < p.len);
            inside.map(move |t| self.start + p.at + t)
        })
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
    /// What shows where no picture is: a colour, or a blurred copy of the picture.
    #[serde(default)]
    pub background: [u8; 3],
    #[serde(default)]
    pub background_blur: bool,
    /// The clips of the main track, the first one, stay end to end.
    #[serde(default)]
    pub magnet: bool,
    /// Markers, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<f64>,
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
            background: [0; 3],
            background_blur: false,
            magnet: true,
            marks: vec![],
        }
    }
}

/// The shape something is uncovered in. Same order as in the shader.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Reveal {
    Right,
    Up,
    Diagonal,
    Circle,
    Clock,
    Blinds,
    Doors,
    Left,
    Down,
    Diamond,
    Shutters,
    Checkers,
    Dissolve,
    Heart,
    Star,
    Fan,
    Zigzag,
}

/// One picture to draw, with everything that changes over time worked out.
#[derive(Clone)]
pub struct Layer<'a> {
    pub clip: &'a Clip,
    pub look: Look,
    /// Seconds since the clip started. Past the end while a transition holds the old clip.
    pub local: f64,
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    /// Makes it narrower, for things that flip over.
    pub stretch: f64,
    pub rotation: f64,
    pub opacity: f64,
    /// How much of the canvas has been uncovered, and in what shape.
    pub reveal: (f64, Reveal),
    pub blur: f64,
    pub mosaic: f64,
    pub glitch: f64,
    /// How white it is.
    pub flash: f64,
    /// How much of a text has been typed.
    pub typed: f64,
    /// Which of its letters are lit up.
    pub lit: (usize, usize),
}

impl Project {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let s = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut p: Project = serde_json::from_str(&s).map_err(|e| format!("not an Offcut project: {e}"))?;
        // Nobody should lose a project to a rounding error.
        p.tracks.iter_mut().flat_map(|t| &mut t.clips).filter(|c| c.start < 0.0 && c.start > -1e-3).for_each(|c| c.start = 0.0);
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
            let paces = c.speed.keys.iter().map(|k| k.v).chain([c.speed.base]);
            if !ok || !paces.into_iter().all(|s| SPEEDS.contains(&s)) || !c.src_in.is_finite() || c.src_in < 0.0 {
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
            _ => None,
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
    /// A clip and everything it is grouped with, the clip itself first.
    pub fn together(&self, id: u64) -> Vec<u64> {
        let group = self.clip(id).map_or(0, |c| c.group);
        let rest = self.tracks.iter().flat_map(|t| &t.clips).filter(|c| group > 0 && c.group == group && c.id != id);
        std::iter::once(id).chain(rest.map(|c| c.id)).collect()
    }
    /// Ties clips together, or takes them apart.
    pub fn group(&mut self, ids: &[u64], on: bool) {
        let group = if on { self.new_id() } else { 0 };
        self.tracks.iter_mut().flat_map(|t| &mut t.clips).filter(|c| ids.contains(&c.id)).for_each(|c| c.group = group);
    }
    /// Puts a marker at `t`, or takes the one there away.
    pub fn toggle_mark(&mut self, t: f64) {
        let gap = self.frame() / 2.0;
        let before = self.marks.len();
        self.marks.retain(|m| (m - t).abs() >= gap);
        if self.marks.len() == before {
            self.marks.push(t);
            self.marks.sort_by(f64::total_cmp);
        }
    }
    /// How long a clip may get before it runs out of file. Pictures and text never do.
    pub fn max_dur(&self, clip: &Clip) -> f64 {
        match self.media_of(clip) {
            Some(m) if m.kind != MediaKind::Image => clip.speed.time_for(m.duration - clip.src_in),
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
        right.enter = None;
        left.dur = t - left.start;
        left.fade_out = 0.0;
        left.leave = None;
        self.tracks[ti].insert(right);
        Some(new)
    }
    /// Cuts a clip wherever its file gets to one of these seconds. Says into how many pieces.
    pub fn cut_at(&mut self, id: u64, times: &[f64]) -> usize {
        let Some(c) = self.clip(id) else { return 0 };
        let on = |s: &f64| self.snap(c.start + c.speed.time_for(s - c.src_in));
        let mut at: Vec<f64> = times.iter().map(on).collect();
        at.sort_by(f64::total_cmp);
        at.dedup();
        at.iter().rev().filter(|t| self.split(id, **t).is_some()).count() + 1
    }
    /// Makes a sound quieter wherever something on another track can be heard.
    pub fn quieten(&mut self, id: u64) -> usize {
        const RAMP: f64 = 0.3;
        const LOW: f64 = 0.25;
        let Some((ti, ci)) = self.find(id) else { return 0 };
        let c = &self.tracks[ti].clips[ci];
        let (start, dur) = (c.start, c.dur);
        let heard = |c: &&Clip| !c.muted && c.volume.at(0.0) > 0.0 && self.media_of(c).is_some_and(|m| m.has_audio);
        let others = self.tracks.iter().enumerate().filter(|(i, t)| *i != ti && !t.muted).flat_map(|(_, t)| &t.clips).filter(heard);
        let mut spans: Vec<(f64, f64)> = others.map(|c| (c.start - start, c.end() - start)).filter(|s| s.1 > 0.0 && s.0 < dur).collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Short pauses stay quiet, or it would pump up and down.
        spans.dedup_by(|b, a| {
            let close = b.0 - a.1 < RAMP * 3.0;
            if close {
                a.1 = a.1.max(b.1);
            }
            close
        });
        if spans.is_empty() {
            return 0;
        }
        let full = c.volume.at(0.0);
        let mut v = Anim::new(full);
        for &(a, b) in &spans {
            for (t, to) in [(a - RAMP, full), (a, full * LOW), (b, full * LOW), (b + RAMP, full)] {
                if (0.0..=dur).contains(&t) {
                    v.put_key(t, to, 1e-3);
                }
            }
        }
        // It may start or end in the middle of one.
        if let Some(i) = v.keys.first().filter(|k| k.t > 0.0).map(|k| k.v)
            && spans.first().is_some_and(|s| s.0 < 0.0)
        {
            v.put_key(0.0, i, 1e-3);
        }
        if v.keys.is_empty() {
            v.base = full * LOW;
        }
        let n = spans.len();
        self.tracks[ti].clips[ci].volume = v;
        n
    }
    /// Lays the clips of the main track end to end. What is over one of them goes along. `before` is how things were.
    pub fn close_gaps(&mut self, before: &Project) {
        let Some(old) = before.tracks.first() else { return };
        let Some(main) = self.tracks.first_mut().filter(|t| t.kind == TrackKind::Video && !t.locked) else { return };
        // A clip that became the first has nothing to come from.
        if let Some(c) = main.clips.first_mut().filter(|c| old.clips.first().is_some_and(|o| o.id != c.id)) {
            c.transition = None;
        }
        let mut at = 0.0;
        let mut moved = vec![];
        for c in &mut main.clips {
            c.start = at;
            at += c.dur;
            moved.extend(old.clips.iter().find(|o| o.id == c.id).map(|o| (o.start, o.end(), c.start - o.start)));
        }
        for tr in self.tracks.iter_mut().skip(1).filter(|t| t.kind == TrackKind::Video && !t.locked) {
            let mut clips = tr.clips.clone();
            for c in &mut clips {
                let still = before.clip(c.id).is_some_and(|o| o.start == c.start);
                if let Some(m) = moved.iter().find(|m| still && c.start >= m.0 - 1e-6 && c.start < m.1 - 1e-6) {
                    c.start = (c.start + m.2).max(0.0);
                }
            }
            clips.sort_by(|a, b| a.start.total_cmp(&b.start));
            if clips.windows(2).all(|w| w[0].end() <= w[1].start + 1e-6) {
                tr.clips = clips;
            }
        }
    }
    /// Puts a clip on the main track, at the cut closest to `t`.
    pub fn slip_in(&mut self, mut clip: Clip, t: f64) {
        let before = self.clone();
        let main = &mut self.tracks[0].clips;
        let i = main.iter().filter(|c| (c.start + c.end()) / 2.0 < t).count();
        clip.start = t;
        main.insert(i, clip);
        self.close_gaps(&before);
    }
    /// Whether a track is the one that keeps its clips together.
    pub fn is_magnetic(&self, track: usize) -> bool {
        self.magnet && track == 0 && self.tracks.first().is_some_and(|t| t.kind == TrackKind::Video && !t.locked)
    }
    /// Takes empty tracks away, but leaves one of each kind.
    pub fn tidy(&mut self) {
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let first = self.tracks.iter().position(|t| t.kind == kind);
            let mut i = 0;
            self.tracks.retain(|t| {
                i += 1;
                t.kind != kind || !t.clips.is_empty() || Some(i - 1) == first
            });
        }
    }
    /// Cuts a clip on every beat and marker. Says into how many pieces.
    pub fn cut_on_beats(&mut self, id: u64) -> usize {
        let Some(c) = self.clip(id) else { return 0 };
        let (start, end, frame) = (c.start, c.end(), self.frame());
        let mut beats: Vec<f64> = self.tracks.iter().flat_map(|t| &t.clips).flat_map(Clip::beat_times).chain(self.marks.iter().copied()).map(|t| self.snap(t)).collect();
        beats.retain(|t| *t > start + frame / 2.0 && *t < end - frame / 2.0);
        beats.sort_by(f64::total_cmp);
        beats.dedup_by(|a, b| *a - *b < frame * 2.0);
        // From the back, so that the clip in front keeps its name.
        beats.iter().rev().filter(|t| self.split(id, **t).is_some()).count() + 1
    }
    /// Starts a clip with a transition, or with none.
    ///
    /// Both clips have to be seen at once. Where the first has nothing more to show, or would go on to show
    /// exactly what the second one does because they were one clip before, they are pushed together.
    pub fn set_transition(&mut self, id: u64, new: Option<Transition>) {
        let Some((ti, ci)) = self.find(id) else { return };
        let frame = self.frame();
        let touching = ci > 0 && (self.tracks[ti].clips[ci - 1].end() - self.tracks[ti].clips[ci].start).abs() < 1e-3;
        let push = |clips: &mut [Clip], by: f64| {
            if touching {
                clips[ci - 1].dur -= by;
                clips[ci..].iter_mut().for_each(|c| c.start -= by);
            }
        };
        if let Some(old) = self.tracks[ti].clips[ci].transition.take() {
            // The clip before may have changed since, and have less left to show.
            let room = ci.checked_sub(1).map_or(0.0, |i| self.max_dur(&self.tracks[ti].clips[i]) - self.tracks[ti].clips[i].dur);
            let by = (old.overlap.min(room).max(0.0) / frame + 1e-6).floor() * frame;
            push(&mut self.tracks[ti].clips, -by);
        }
        let Some(mut t) = new else { return };
        t.dur = self.snap(t.dur).clamp(frame, self.snap(self.tracks[ti].clips[ci].dur).max(frame));
        t.overlap = 0.0;
        if touching {
            let (a, b) = (&self.tracks[ti].clips[ci - 1], &self.tracks[ti].clips[ci]);
            let same = matches!(a.source, Source::Media(_)) && a.source == b.source && (a.src_at(a.dur) - b.src_in).abs() < frame * 2.0;
            if same || self.max_dur(a) - a.dur < t.dur {
                // Something has to be left of the first one.
                t.dur = t.dur.min(a.dur - frame);
                if t.dur < frame {
                    return;
                }
                t.overlap = t.dur;
                push(&mut self.tracks[ti].clips, t.overlap);
            }
        }
        self.tracks[ti].clips[ci].transition = Some(t);
    }
    /// Shows another file in a clip, and keeps everything that was done to it.
    pub fn replace(&mut self, id: u64, media: u64) {
        let Some(mut c) = self.clip(id).cloned() else { return };
        c.source = Source::Media(media);
        c.src_in = 0.0;
        c.beats.clear();
        // A shorter file makes a shorter clip.
        let most = (self.max_dur(&c) / self.frame() + 1e-6).floor() * self.frame();
        c.dur = c.dur.min(most).max(self.frame());
        *self.clip_mut(id).unwrap() = c;
    }
    /// Removes a clip. `ripple` pulls everything after it on the track to the left.
    pub fn delete(&mut self, id: u64, ripple: bool) {
        if let Some((t, c)) = self.find(id) {
            let gone = self.tracks[t].clips.remove(c);
            if ripple {
                // Adding up fractions can land a hair before the start.
                self.tracks[t].clips[c..].iter_mut().for_each(|c| c.start = (c.start - gone.dur).max(0.0));
            }
        }
    }

    /// Everything on screen at `t`, back to front.
    pub fn layers(&self, t: f64) -> Vec<Layer<'_>> {
        let mut out = vec![];
        for track in self.tracks.iter().filter(|t| t.kind == TrackKind::Video && !t.hidden) {
            let Some(i) = track.clips.iter().position(|c| t >= c.start && t < c.end()) else { continue };
            let clip = &track.clips[i];
            let mut new = layer(clip, t, false);
            if let Some(tr) = clip.crossing().filter(|tr| t - clip.start < tr.dur) {
                let p = (t - clip.start) / tr.dur;
                let before = i.checked_sub(1).map(|j| &track.clips[j]).filter(|c| (c.end() - clip.start).abs() < 1e-3);
                let mut old = before.map(|c| layer(c, t, true));
                cross(tr.kind, p, old.as_mut(), &mut new);
                out.extend(old);
            }
            out.push(new);
        }
        out
    }
}

/// `held` is for the clip a transition is leaving: it must not have left by itself already.
fn layer(clip: &Clip, t: f64, held: bool) -> Layer<'_> {
    let local = t - clip.start;
    let mut l = Layer {
        clip,
        look: clip.look_at(local),
        local,
        x: clip.x.at(local),
        y: clip.y.at(local),
        scale: clip.scale.at(local).max(0.001),
        stretch: clip.wide.at(local).max(0.001),
        rotation: clip.rotation.at(local),
        opacity: clip.opacity.at(local) * if held { 1.0 } else { clip.fade(local) },
        reveal: (1.0, Reveal::Right),
        blur: 0.0,
        mosaic: 0.0,
        glitch: 0.0,
        flash: 0.0,
        typed: 1.0,
        lit: (0, 0),
    };
    if let Some(c) = clip.cycle {
        cycle(c, clip.dur, &mut l);
    }
    if let Some(m) = clip.enter.filter(|m| local < m.dur) {
        motion(m.kind, (local / m.dur).clamp(0.0, 1.0), &mut l);
    }
    if let Some(m) = clip.leave.filter(|m| !held && clip.dur - local < m.dur) {
        motion(m.kind, ((clip.dur - local) / m.dur).clamp(0.0, 1.0), &mut l);
    }
    l
}

/// Falls and bounces to rest, from 0 to 1.
fn bounce(u: f64) -> f64 {
    let (n, d) = (7.5625, 2.75);
    match u * d {
        x if x < 1.0 => n * u * u,
        x if x < 2.0 => n * (u - 1.5 / d).powi(2) + 0.75,
        x if x < 2.5 => n * (u - 2.25 / d).powi(2) + 0.9375,
        _ => n * (u - 2.625 / d).powi(2) + 0.984375,
    }
}

/// `k` goes from 0, not there yet, to 1, at rest.
fn motion(kind: MotionKind, k: f64, l: &mut Layer) {
    use MotionKind as M;
    let e = Ease::Out.apply(k);
    let left = 1.0 - e;
    // Everything that moves also fades, or it would pop into view.
    if !matches!(kind, M::Wipe | M::Circle | M::Type | M::Words | M::Drop) {
        l.opacity *= (k * 2.5).min(1.0);
    }
    match kind {
        M::Fade => l.opacity *= k,
        M::Up => l.y += 0.4 * left,
        M::Down => l.y -= 0.4 * left,
        M::Left => l.x += 0.4 * left,
        M::Right => l.x -= 0.4 * left,
        M::Zoom => l.scale *= 0.3 + 0.7 * e,
        M::Shrink => l.scale *= 1.0 + 1.2 * left,
        // Overshoots a little before it settles.
        M::Pop => l.scale *= (1.0 + 2.7 * (k - 1.0).powi(3) + 1.7 * (k - 1.0).powi(2)).max(0.01),
        M::Drop => l.y -= 1.2 * (1.0 - bounce(k)),
        M::Spin => {
            l.rotation -= 360.0 * left;
            l.scale *= 0.2 + 0.8 * e;
        }
        M::Flip => l.stretch *= e.max(0.01),
        M::Blur => l.blur += 1.5 * left,
        M::Swing => l.rotation += 35.0 * (1.0 - k) * (k * 14.0).cos(),
        M::Glitch => l.glitch += 1.0 - k,
        M::Wipe => l.reveal = (e, Reveal::Right),
        M::Circle => l.reveal = (e, Reveal::Circle),
        M::Mosaic => l.mosaic += 1.0 - k,
        M::Type => l.typed = k,
        M::Words => {
            if let Source::Text(t) = &l.clip.source {
                let all = words(&t.content);
                let shown = (all.len() as f64 * k).ceil().max(1.0) as usize;
                // A hair more, so that rounding down does not lose a letter.
                l.typed = all.get(shown - 1).map_or(1.0, |w| ((w.1 as f64 + 0.01) / t.content.chars().count() as f64).min(1.0));
            }
        }
    }
}

fn cycle(c: Cycle, dur: f64, l: &mut Layer) {
    use CycleKind as C;
    let t = l.local * c.speed;
    let turn = t * std::f64::consts::TAU;
    let way = (l.local / dur).clamp(0.0, 1.0);
    match c.kind {
        C::Pulse => l.scale *= 1.0 + 0.06 * turn.sin(),
        C::Shake => {
            l.x += 0.008 * ((turn * 5.3).sin() + (turn * 7.9).sin() * 0.6);
            l.y += 0.008 * ((turn * 6.1).sin() + (turn * 8.7).sin() * 0.6);
        }
        C::Float => l.y += 0.025 * (turn * 0.5).sin(),
        C::Swing => l.rotation += 8.0 * (turn * 0.7).sin(),
        C::Spin => l.rotation += 120.0 * t,
        C::Flicker => l.opacity *= if (turn * 3.1).sin() * (turn * 1.7).sin() > 0.55 { 0.25 } else { 1.0 },
        C::Bounce => l.y -= 0.05 * (turn * 0.5).sin().abs(),
        C::Wobble => {
            l.stretch *= 1.0 + 0.08 * turn.sin();
            l.rotation += 2.0 * (turn * 0.5).sin();
        }
        C::DriftIn => l.scale *= 1.0 + 0.2 * way * c.speed,
        C::DriftOut => l.scale *= 1.0 + 0.2 * (1.0 - way) * c.speed,
        C::Pan => {
            l.scale *= 1.2;
            l.x += 0.1 * (1.0 - 2.0 * way);
        }
        C::Karaoke | C::Spoken => {
            if let Source::Text(x) = &l.clip.source {
                let all = words(&x.content);
                let length = |w: &(usize, usize)| (w.1 - w.0) as f64 + 1.0;
                // Long words take longer.
                let mut left = (way * c.speed).min(0.9999) * all.iter().map(length).sum::<f64>();
                let now = all.iter().find(|w| {
                    left -= length(w);
                    left < 0.0
                });
                if let Some(w) = now {
                    l.lit = if c.kind == C::Karaoke { (0, w.1) } else { *w };
                }
            }
        }
    }
}

/// A transition that is `p` of the way from `old` to `new`.
fn cross(kind: TransitionKind, p: f64, old: Option<&mut Layer>, new: &mut Layer) {
    use TransitionKind as T;
    let e = Ease::Smooth.apply(p);
    // Most there in the middle.
    let mid = (p * std::f64::consts::PI).sin();
    let half = if p < 0.5 { 0.0 } else { 1.0 };
    let shake = |l: &mut Layer| {
        l.x += 0.05 * mid * (p * 61.0).sin();
        l.y += 0.05 * mid * (p * 47.0).cos();
        l.rotation += 4.0 * mid * (p * 53.0).sin();
        // Or its edges would show.
        l.scale *= 1.0 + 0.3 * mid;
    };
    match kind {
        T::Crossfade => new.opacity *= p,
        T::DipToBlack => new.opacity *= (p * 2.0 - 1.0).max(0.0),
        T::DipToWhite => {
            new.opacity *= half;
            new.flash = (2.0 - p * 2.0).min(1.0);
        }
        T::Blur => {
            new.opacity *= p;
            new.blur += 1.5 * (1.0 - e);
        }
        T::Wipe => new.reveal = (e, Reveal::Right),
        T::WipeUp => new.reveal = (e, Reveal::Up),
        T::Diagonal => new.reveal = (e, Reveal::Diagonal),
        T::Circle => new.reveal = (e, Reveal::Circle),
        T::Clock => new.reveal = (p, Reveal::Clock),
        T::Blinds => new.reveal = (e, Reveal::Blinds),
        T::Doors => new.reveal = (e, Reveal::Doors),
        T::Slide | T::Cover => new.x += 1.0 - e,
        T::SlideUp => new.y += 1.0 - e,
        T::Drop => new.y -= 1.0 - bounce(p),
        T::Whip => {
            new.x += 1.0 - e;
            new.blur += mid * 0.8;
        }
        T::Squeeze => {
            new.stretch *= e.max(0.001);
            new.x += 0.5 * (1.0 - e);
        }
        T::Zoom => {
            new.opacity *= p;
            new.scale *= 0.7 + 0.3 * Ease::Out.apply(p);
        }
        T::Punch => {
            new.opacity *= half;
            new.scale *= 1.0 + (1.0 - e);
            new.blur += mid * 0.6;
        }
        T::Spin => {
            new.opacity *= half;
            new.rotation -= 180.0 * (1.0 - e);
            new.scale *= 0.4 + 0.6 * e;
        }
        T::Flip => new.stretch *= (-(p * std::f64::consts::PI).cos()).max(0.0),
        T::Glitch => {
            new.opacity *= half;
            new.glitch += mid;
        }
        T::Mosaic => {
            new.opacity *= half;
            new.mosaic += mid;
        }
        T::WipeLeft => new.reveal = (e, Reveal::Left),
        T::WipeDown => new.reveal = (e, Reveal::Down),
        T::Diamond => new.reveal = (e, Reveal::Diamond),
        T::Shutters => new.reveal = (e, Reveal::Shutters),
        T::Checkers => new.reveal = (e, Reveal::Checkers),
        T::Dissolve => new.reveal = (p, Reveal::Dissolve),
        T::Heart => new.reveal = (e, Reveal::Heart),
        T::Star => new.reveal = (e, Reveal::Star),
        T::Fan => new.reveal = (e, Reveal::Fan),
        T::Zigzag => new.reveal = (e, Reveal::Zigzag),
        T::Roll => {
            new.opacity *= half;
            new.rotation -= 180.0 * (1.0 - e);
            // Enough to cover the corners while it is turned.
            new.scale *= 1.0 + 1.3 * mid;
            new.blur += mid * 0.4;
        }
        T::Bounce => new.x += 1.0 - bounce(p),
        T::WhipRight => {
            new.x -= 1.0 - e;
            new.blur += mid * 0.8;
        }
        T::WhipDown => {
            new.y -= 1.0 - e;
            new.blur += mid * 0.8;
        }
        T::SlideRight => new.x -= 1.0 - e,
        T::SlideDown => new.y -= 1.0 - e,
        T::WhipUp => {
            new.y += 1.0 - e;
            new.blur += mid * 0.8;
        }
        T::PullOut => {
            new.opacity *= (p * 2.5).min(1.0);
            new.scale *= 1.0 + 1.5 * (1.0 - e);
            new.blur += mid * 0.5;
        }
        T::Shake => {
            new.opacity *= half;
            shake(new);
        }
        T::Swing => {
            new.opacity *= half;
            new.rotation -= 40.0 * (1.0 - e);
            // Enough to cover the corners while it is turned.
            new.scale *= 2.3 - 1.3 * e;
            new.blur += mid * 0.4;
        }
        T::Stretch => {
            new.opacity *= half;
            new.stretch *= 1.0 + 3.0 * (1.0 - e);
            new.blur += mid * 0.4;
        }
        T::Glow => {
            new.opacity *= p;
            new.flash = mid * 0.8;
            new.blur += mid * 0.8;
        }
        T::Pop => {
            new.opacity *= (p * 8.0).min(1.0);
            new.scale *= Ease::Back.apply(p).max(0.001);
        }
        T::Strobe => new.opacity *= if p > 0.85 || (p * 10.0) as u32 % 2 == 1 { 1.0 } else { 0.0 },
    }
    let Some(old) = old else { return };
    match kind {
        T::DipToBlack => old.opacity *= (1.0 - p * 2.0).max(0.0),
        T::DipToWhite => old.flash = (p * 2.0).min(1.0),
        T::Blur => old.blur += 1.5 * e,
        T::Slide => old.x -= e,
        T::SlideUp => old.y -= e,
        T::Whip => {
            old.x -= e;
            old.blur += mid * 0.8;
        }
        T::Squeeze => {
            old.stretch *= (1.0 - e).max(0.001);
            old.x -= 0.5 * e;
        }
        T::Zoom => old.scale *= 1.0 + 0.4 * p,
        T::Punch => {
            old.scale *= 1.0 + 1.5 * e;
            old.blur += mid * 0.6;
        }
        T::Spin => {
            old.rotation += 180.0 * e;
            old.scale *= 1.0 - 0.6 * e;
            old.opacity *= 1.0 - half;
        }
        T::Flip => {
            old.stretch *= (p * std::f64::consts::PI).cos().max(0.0);
            new.opacity *= half;
        }
        T::Glitch => old.glitch += mid,
        T::Mosaic => old.mosaic += mid,
        T::Roll => {
            old.rotation += 180.0 * e;
            old.scale *= 1.0 + 1.3 * mid;
            old.blur += mid * 0.4;
        }
        T::Bounce => old.x -= bounce(p),
        T::WhipRight => {
            old.x += e;
            old.blur += mid * 0.8;
        }
        T::WhipDown => {
            old.y += e;
            old.blur += mid * 0.8;
        }
        T::SlideRight => old.x += e,
        T::SlideDown => old.y += e,
        T::WhipUp => {
            old.y -= e;
            old.blur += mid * 0.8;
        }
        T::Shake => shake(old),
        T::Swing => {
            old.rotation += 40.0 * e;
            old.scale *= 1.0 + 1.3 * e;
            old.blur += mid * 0.4;
        }
        T::Stretch => {
            old.stretch *= 1.0 + 3.0 * e;
            old.blur += mid * 0.4;
        }
        T::Glow => {
            old.flash = mid * 0.8;
            old.blur += mid * 0.8;
        }
        _ => {}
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
        c.speed.base = 2.0;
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
    fn speed_curves_add_up() {
        let mut p = project();
        let c = p.clip_mut(2).unwrap();
        // From normal to three times the speed over two seconds: on average double.
        c.speed.keys = vec![Key { t: 1.0, v: 1.0, ease: Ease::Linear }, Key { t: 3.0, v: 3.0, ease: Ease::Linear }];
        assert!((c.src_at(1.0) - 1.0).abs() < 1e-9 && (c.src_at(3.0) - 5.0).abs() < 1e-9 && (c.src_at(4.0) - 8.0).abs() < 1e-9);
        assert!((c.speed.time_for(5.0) - 3.0).abs() < 1e-9);
        let pieces = c.speed.pieces(0.5, 3.5);
        assert!((pieces.iter().map(|p| p.len).sum::<f64>() - 3.0).abs() < 1e-9);
        c.beats = vec![5.0];
        assert!((c.beat_times().next().unwrap() - 4.0).abs() < 1e-9, "the beat moves with the speed");
        let (full, r) = (c.clone(), p.split(2, 3.0).unwrap());
        let r = p.clip(r).unwrap();
        assert!((r.src_in - full.src_at(2.0)).abs() < 1e-9 && (r.src_at(1.0) - full.src_at(3.0)).abs() < 0.02, "cutting changes nothing");
    }

    #[test]
    fn old_projects_still_open() {
        let mut v = serde_json::to_value(project()).unwrap();
        let c = v["tracks"][0]["clips"][0].as_object_mut().unwrap();
        c.insert("speed".into(), 2.0.into());
        for new in ["enter", "leave", "cycle", "voice", "pitch", "denoise"] {
            c.remove(new);
        }
        c["look"].as_object_mut().unwrap().retain(|k, _| k == "blur" || k == "blend");
        v.as_object_mut().unwrap().retain(|k, _| !k.starts_with("background"));
        let p: Project = serde_json::from_value(v).unwrap();
        assert_eq!(p.tracks[0].clips[0].speed, Anim::new(2.0));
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
        p.clip_mut(r).unwrap().transition = Some(Transition::new(TransitionKind::Crossfade, 1.0));
        let l = p.layers(3.5);
        assert_eq!((l.len(), l[0].clip.id, l[1].clip.id), (2, 2, r));
        assert!((l[1].opacity - 0.5).abs() < 1e-9);
        assert_eq!(p.layers(4.5).len(), 1);
    }

    #[test]
    fn a_transition_between_split_pieces_overlaps_them() {
        let mut p = project();
        let r = p.split(2, 3.0).unwrap();
        let r2 = p.split(r, 4.0).unwrap();
        let before = p.clone();
        let t = |dur| Some(Transition::new(TransitionKind::Wipe, dur));
        p.set_transition(r, t(0.5));
        let (a, b, c) = (p.clip(2).unwrap(), p.clip(r).unwrap(), p.clip(r2).unwrap());
        assert_eq!((a.end(), b.start, b.end(), c.start), (2.5, 2.5, 3.5, 3.5), "what follows moves up too");
        let l = p.layers(2.75);
        let at = |l: &Layer| l.clip.src_at(l.local);
        assert!((at(&l[1]) - at(&l[0]) - 0.5).abs() < 1e-6, "the two show different moments");
        p.set_transition(r, t(1.0)); // longer than the piece would leave
        assert_eq!(p.clip(2).unwrap().end(), 2.0);
        p.set_transition(r, t(9.0));
        assert!(p.clip(2).unwrap().dur > 0.0 && p.validate().is_ok());
        p.set_transition(r, None);
        assert!(p == before, "taking it off puts everything back");
        // Two different pieces with more to show do not need to move.
        p.clip_mut(r).unwrap().src_in = 6.0;
        p.set_transition(r, t(0.5));
        assert_eq!(p.clip(r).unwrap().start, 3.0);
    }

    #[test]
    fn keyframes_can_be_copied() {
        let mut p = project();
        let c = p.clip_mut(2).unwrap();
        c.x.put_key(1.0, 0.3, 1e-3);
        c.set_ease(1.0, Ease::Bounce, 1e-3);
        c.speed.put_key(1.0, 2.0, 1e-3);
        c.put_look_key(1.0, Look { blur: 0.5, ..Default::default() }, 1e-3);
        let from = c.clone();
        let mut to = Clip::new(9, Source::Media(1), 0.0, 4.0);
        to.put_look_key(0.0, Look::default(), 1e-3);
        to.paste_key(&from, 1.0, 2.0, 1e-3);
        assert_eq!((to.x.at(2.0), to.ease_at(2.0, 1e-3)), (0.3, Some(Ease::Bounce)));
        assert_eq!((to.look_at(0.0).blur, to.look_at(2.0).blur), (0.0, 0.5));
        assert!(to.speed.keys.is_empty() && to.y.keys.is_empty());
    }

    #[test]
    fn keyframes_can_be_added_moved_and_removed() {
        let mut c = Clip::new(1, Source::Media(1), 0.0, 4.0);
        c.x.base = 0.2;
        c.toggle_key(1.0, 0.01, Keyed::Place);
        c.x.set(3.0, 0.8, 0.01); // dragging the picture later on makes the second one
        assert!((c.x.at(2.0) - 0.5).abs() < 1e-9);
        assert_eq!(c.key_times(), [1.0, 3.0]);
        c.move_keys(3.0, 2.0, 0.01);
        assert_eq!((c.key_times(), c.x.at(2.0)), (vec![1.0, 2.0], 0.8));
        c.toggle_key(2.0, 0.01, Keyed::Place);
        c.toggle_key(1.0, 0.01, Keyed::Place);
        assert!(c.key_times().is_empty() && (c.x.base, c.scale.base) == (0.2, 1.0));
    }

    #[test]
    fn looks_can_be_animated() {
        let mut p = project();
        let c = p.clip_mut(2).unwrap();
        let glitch = Effect { kind: EffectKind::Glitch, amount: 0.0, speed: 1.0 };
        c.look.effects.push(glitch);
        c.toggle_key(1.0, 0.01, Keyed::Look);
        let strong = Look { brightness: 0.8, effects: vec![Effect { amount: 1.0, ..glitch }], ..c.look_at(3.0) };
        c.set_look(3.0, strong, 0.01);
        c.set_ease(1.0, Ease::Linear, 0.01);
        let mid = c.look_at(2.0);
        assert!((mid.brightness - 0.4).abs() < 1e-6 && (mid.effects[0].amount - 0.5).abs() < 1e-6);
        // A filter put on later is there all the time, and does not make a keyframe of its own.
        let filter = Some(Filter { name: "Vivid".into(), amount: 0.8 });
        c.set_look(2.0, Look { filter: filter.clone(), ..mid }, 0.01);
        assert_eq!(c.key_times(), [1.0, 3.0]);
        assert!([0.0, 1.0, 2.0, 4.0].iter().all(|t| c.look_at(*t).filter == filter));
        assert_eq!((c.look_at(0.0).brightness, c.look_at(4.0).brightness), (0.0, 0.8));
        // Cutting it in two changes nothing on screen.
        let whole = p.clip(2).unwrap().clone();
        let right = p.split(2, 3.5).unwrap();
        let close = |a: &Look, b: &Look| (a.brightness - b.brightness).abs() < 1e-5;
        for t in [2.5, 2.8, 3.5] {
            assert!(close(&whole.look_at(t), &p.clip(right).unwrap().look_at(t - 2.5)), "{t}");
        }
    }

    #[test]
    fn every_way_to_move_arrives() {
        for e in Ease::ALL.into_iter().filter(|e| *e != Ease::Hold).chain([Ease::Curve([0.7, 0.0, 0.3, 1.0]), Ease::Curve([0.0, 2.0, 1.0, -1.0])]) {
            assert!(e.apply(0.0).abs() < 1e-9 && (e.apply(1.0) - 1.0).abs() < 1e-9, "{e:?}");
        }
        // A curve with its handles on the line is the line.
        assert!((Ease::Curve([0.2, 0.2, 0.8, 0.8]).apply(0.37) - 0.37).abs() < 1e-6);
        let mut speed = Anim::new(1.0);
        speed.keys = vec![Key { t: 0.0, v: 4.0, ease: Ease::Spring }, Key { t: 1.0, v: 0.1, ease: Ease::Spring }];
        assert!(speed.pieces(0.0, 2.0).iter().all(|p| p.speed > 0.0));
    }

    #[test]
    fn replacing_and_copying_keep_the_rest() {
        let mut p = project();
        p.media.push(Media { id: 9, duration: 2.5, ..p.media[0].clone() });
        let c = p.clip_mut(2).unwrap();
        c.look.brightness = 0.5;
        c.x.put_key(1.0, 0.3, 0.01);
        c.src_in = 3.0;
        p.replace(2, 9);
        let c = p.clip(2).unwrap().clone();
        assert_eq!((&c.source, c.src_in, c.dur, c.look.brightness, c.x.keys.len()), (&Source::Media(9), 0.0, 2.5, 0.5, 1));
        let mut other = Clip::new(7, Source::Media(1), 6.0, 3.0);
        other.speed.base = 2.0;
        other.dress_like(&c);
        assert_eq!((other.start, other.dur, other.speed.base, other.look.brightness, other.x.keys.len()), (6.0, 3.0, 2.0, 0.5, 1));
        assert_eq!(other.source, Source::Media(1));
    }

    #[test]
    fn clips_can_be_cut_on_the_beat() {
        let mut p = project();
        let mut song = Clip::new(8, Source::Media(1), 0.0, 10.0);
        song.beats = vec![0.5, 1.5, 2.5, 4.0, 5.0, 9.0];
        p.tracks[2].insert(song);
        assert_eq!(p.cut_on_beats(2), 4);
        assert_eq!(p.tracks[0].clips.iter().map(|c| (c.start, c.src_in)).collect::<Vec<_>>(), [(1.0, 0.0), (1.5, 0.5), (2.5, 1.5), (4.0, 3.0)]);
        assert_eq!(p.tracks[2].clips.len(), 1, "the song stays whole");
        p.clip_mut(2).unwrap().transition = Some(Transition::new(TransitionKind::Wipe, 0.5));
        p.split(2, 1.2).unwrap();
        assert!((p.clip(2).unwrap().crossing().unwrap().dur - 0.2).abs() < 1e-9);
    }

    #[test]
    fn music_gets_out_of_the_way() {
        let mut p = project(); // a clip with sound from 1 to 5
        p.tracks[2].insert(Clip::new(8, Source::Media(1), 0.0, 10.0));
        p.clip_mut(8).unwrap().volume.base = 0.8;
        assert_eq!(p.quieten(8), 1);
        let v = &p.clip(8).unwrap().volume;
        for (t, want) in [(0.0, 0.8), (0.6, 0.8), (1.0, 0.2), (3.0, 0.2), (5.0, 0.2), (5.4, 0.8), (9.0, 0.8)] {
            assert!((v.at(t) - want).abs() < 1e-6, "{t}: {}", v.at(t));
        }
        // Over all of it.
        let mut p = project();
        p.tracks[2].insert(Clip::new(8, Source::Media(1), 2.0, 1.0));
        p.quieten(8);
        assert_eq!(p.clip(8).unwrap().volume.at(0.5), 0.25);
        // Nothing else to hear.
        p.clip_mut(2).unwrap().muted = true;
        p.clip_mut(8).unwrap().volume = Anim::new(1.0);
        assert_eq!((p.quieten(8), p.clip(8).unwrap().volume.at(0.5)), (0, 1.0));
    }

    /// Everything that has to be true of a project, whatever was done to it.
    fn sound(p: &Project) -> Result<(), String> {
        p.validate()?;
        for tr in &p.tracks {
            for w in tr.clips.windows(2) {
                if w[1].start < w[0].end() - 1e-6 {
                    return Err(format!("clip {} starts at {} but {} ends at {}", w[1].id, w[1].start, w[0].id, w[0].end()));
                }
            }
            for c in &tr.clips {
                if let Some(m) = p.media_of(c).filter(|m| m.kind != MediaKind::Image)
                    && c.src_at(c.dur) > m.duration + 0.05
                {
                    return Err(format!("clip {} plays up to {} of a file {} long", c.id, c.src_at(c.dur), m.duration));
                }
                let sorted = |t: Vec<f64>| t.windows(2).all(|w| w[0] < w[1]);
                if !c.clone().anims_mut().iter().all(|a| sorted(a.keys.iter().map(|k| k.t).collect())) || !sorted(c.look_keys.iter().map(|k| k.t).collect()) {
                    return Err(format!("clip {} has keyframes out of order", c.id));
                }
            }
        }
        let mut t = 0.0;
        while t < p.duration() {
            for l in p.layers(t) {
                if ![l.x, l.y, l.scale, l.stretch, l.rotation, l.opacity, l.local].iter().all(|v| v.is_finite()) {
                    return Err(format!("clip {} is nowhere at {t}", l.clip.id));
                }
            }
            t += 0.37;
        }
        Ok(())
    }

    #[test]
    fn random_edits_never_break_a_project() {
        for seed in 0..500u64 {
            let mut n = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut dice = |sides: u64| {
                n ^= n << 13;
                n ^= n >> 7;
                n ^= n << 17;
                n % sides
            };
            let mut p = project();
            p.media.push(Media { id: 9, duration: 3.0, ..p.media[0].clone() });
            let mut song = Clip::new(8, Source::Media(1), 0.0, 10.0);
            song.beats = (0..20).map(|i| i as f64 * 0.5).collect();
            p.tracks[2].insert(song);
            p.next_id = 100;
            let mut done = vec![];
            for _ in 0..40 {
                let ids: Vec<u64> = p.tracks.iter().flat_map(|t| &t.clips).map(|c| c.id).collect();
                if ids.is_empty() {
                    break;
                }
                let id = ids[dice(ids.len() as u64) as usize];
                let c = p.clip(id).unwrap();
                let (start, dur) = (c.start, c.dur);
                let at = p.snap(start + dur * dice(100) as f64 / 100.0);
                let (what, was) = (dice(16), p.clone());
                done.push((what, id, at));
                match what {
                    0 | 1 => _ = p.split(id, at),
                    2..=4 => p.set_transition(id, Some(Transition::new(TransitionKind::ALL[dice(TransitionKind::ALL.len() as u64) as usize], 0.1 + dice(20) as f64 / 10.0))),
                    5 => p.set_transition(id, None),
                    6 => p.delete(id, dice(2) == 0),
                    7 if at > start + 1e-6 && at < start + dur - 1e-6 => p.clip_mut(id).unwrap().trim_left(at),
                    8 if at > start + 1e-6 => p.clip_mut(id).unwrap().dur = at - start,
                    9 => p.clip_mut(id).unwrap().toggle_key(at - start, 0.01, [Keyed::Place, Keyed::Look, Keyed::Sound][dice(3) as usize]),
                    10 => p.clip_mut(id).unwrap().move_keys(0.0, dur / 2.0, 0.01),
                    11 => _ = p.quieten(id),
                    12 => _ = p.cut_on_beats(id),
                    13 => p.replace(id, [1, 9][dice(2) as usize]),
                    14 => p.close_gaps(&was),
                    15 => {
                        let new = p.new_id();
                        p.slip_in(Clip::new(new, Source::Media(1), 0.0, 1.0), at);
                        p.tidy();
                    }
                    _ => {}
                }
                if let Err(e) = sound(&p) {
                    panic!("seed {seed}: {e}, after {:?}", &done[done.len().saturating_sub(6)..]);
                }
            }
            // And it comes back from disk the same.
            let again: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
            assert!(again.tracks.len() == p.tracks.len() && sound(&again).is_ok());
        }
    }

    #[test]
    fn the_main_track_stays_together() {
        let mut p = project(); // a clip from 1 to 5
        p.slip_in(Clip::new(3, Source::Media(1), 0.0, 2.0), 9.0);
        p.slip_in(Clip::new(4, Source::Media(1), 0.0, 1.0), 4.1);
        let at = |p: &Project| p.tracks[0].clips.iter().map(|c| (c.id, c.start)).collect::<Vec<_>>();
        assert_eq!(at(&p), [(2, 0.0), (4, 4.0), (3, 5.0)]);
        p.clip_mut(4).unwrap().transition = Some(Transition::new(TransitionKind::Wipe, 0.5));
        // Words over the last clip stay over it when the first one goes.
        p.tracks[1].insert(Clip::new(5, Source::Adjust, 5.5, 1.0));
        let before = p.clone();
        p.delete(2, false);
        p.close_gaps(&before);
        assert_eq!((at(&p), p.clip(5).unwrap().start), (vec![(4, 0.0), (3, 1.0)], 1.5));
        assert_eq!(p.clip(4).unwrap().transition, None);
        // Empty tracks go, except for the first of each kind.
        p.delete(5, false);
        p.tidy();
        assert_eq!(p.tracks.len(), 2);
    }

    #[test]
    fn bad_projects_are_refused() {
        let mut p = project();
        assert!(p.validate().is_ok());
        p.clip_mut(2).unwrap().speed.base = 0.0;
        assert!(p.validate().is_err());
    }
}

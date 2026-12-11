//! Opens CapCut projects. It only ever reads them.
//!
//! CapCut keeps a project in a folder with a `draft_content.json`: times in microseconds, places in half canvases with
//! y going up, and a list of materials that the pieces on the timeline point to.
use crate::ffmpeg::probe;
use crate::model::*;
use crate::presets;
use crate::text::Fonts;
use ab_glyph::{Font, FontArc};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many pixels one step of CapCut's text size is, on a canvas one pixel wide. Measured.
const LETTER: f64 = 0.0061;

/// The CapCut projects on this computer, newest first.
pub fn projects() -> Vec<(String, PathBuf)> {
    let mut roots = vec![];
    if let Some(d) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        roots.push(d.join("CapCut/User Data/Projects/com.lveditor.draft"));
        roots.push(d.join("JianyingPro/User Data/Projects/com.lveditor.draft"));
    }
    if let Some(d) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(d.join("Movies/CapCut/User Data/Projects/com.lveditor.draft"));
    }
    let mut found: Vec<(SystemTime, String, PathBuf)> = vec![];
    for dir in roots.iter().flat_map(std::fs::read_dir).flatten().flatten() {
        let file = dir.path().join("draft_content.json");
        if let Ok(when) = file.metadata().and_then(|m| m.modified()) {
            found.push((when, dir.file_name().to_string_lossy().into_owned(), file));
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|f| (f.1, f.2)).collect()
}

/// The project, and what could not be brought over.
pub fn load(file: &Path) -> Result<(Project, Vec<String>), String> {
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_str(&text).map_err(|_| "CapCut has locked this project, so nothing else can read it".to_string())?;
    let folder = file.parent().unwrap_or(Path::new("")).to_owned();
    let mut b = Builder { materials: HashMap::new(), folder, p: Project::default(), media: HashMap::new(), lost: BTreeSet::new(), groups: HashMap::new() };
    b.build(&json)?;
    b.p.magnet = json["config"]["maintrack_adsorb"] != false;
    b.p.marks = list(&json["time_marks"]["mark_items"]).iter().map(|m| b.p.snap(secs(&m["time_range"]["start"]))).collect();
    b.p.marks.sort_by(f64::total_cmp);
    b.p.validate()?;
    Ok((b.p, b.lost.into_iter().collect()))
}

struct Builder<'a> {
    /// By id: which list it was in, and the thing itself.
    materials: HashMap<&'a str, (&'a str, &'a Value)>,
    folder: PathBuf,
    p: Project,
    media: HashMap<PathBuf, u64>,
    lost: BTreeSet<String>,
    groups: HashMap<&'a str, u64>,
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}
fn or(v: &Value, other: f64) -> f64 {
    v.as_f64().unwrap_or(other)
}
fn secs(v: &Value) -> f64 {
    num(v) / 1e6
}
fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
/// "#rrggbb" or "#aarrggbb".
fn hex(s: &str, alpha: f64) -> Option<[u8; 4]> {
    let s = s.strip_prefix('#')?;
    let n = u32::from_str_radix(s.get(s.len().checked_sub(6)?..)?, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8, (alpha.clamp(0.0, 1.0) * 255.0) as u8])
}
fn floats(v: &Value) -> Option<[u8; 4]> {
    let c: Vec<u8> = list(v).iter().map(|x| (num(x).clamp(0.0, 1.0) * 255.0).round() as u8).collect();
    Some([*c.first()?, *c.get(1)?, *c.get(2)?, 255])
}

impl<'a> Builder<'a> {
    fn build(&mut self, json: &'a Value) -> Result<(), String> {
        let canvas = &json["canvas_config"];
        // Pictures need an even number of pixels.
        let even = |v: &Value| (num(v) as u32 & !1).clamp(16, 8192);
        self.p.width = even(&canvas["width"]);
        self.p.height = even(&canvas["height"]);
        self.p.fps = (or(&json["fps"], 30.0).round() as u32).clamp(1, 240);
        self.p.tracks.clear();
        for (kind, all) in json["materials"].as_object().ok_or("this is not a CapCut project")? {
            for m in list(all) {
                if let Some(id) = m["id"].as_str() {
                    self.materials.insert(id, (kind, m));
                }
            }
        }
        for track in list(&json["tracks"]) {
            let kind = if track["type"] == "audio" { TrackKind::Audio } else { TrackKind::Video };
            let flags = num(&track["attribute"]) as u32;
            let mut new = Track { muted: flags & 1 != 0, hidden: flags & 2 != 0 && kind == TrackKind::Video, locked: flags & 4 != 0, ..Track::new(kind) };
            // CapCut keeps a transition with the piece before it.
            let mut crossing = None;
            for s in list(&track["segments"]) {
                let next = self.refs(s, "transitions").first().map(|t| Transition::new(transition(text(&t["name"])), secs(&t["duration"])));
                if s["visible"] != false
                    && let Some(mut c) = self.clip(s, text(&track["type"]))
                {
                    if let Some(last) = new.clips.last() {
                        // Rounding to frames must not make them overlap.
                        let over = last.end() - c.start;
                        if over > 1e-6 && over < c.dur {
                            c.trim_left(last.end());
                        }
                    }
                    c.transition = crossing.filter(|t: &Transition| t.dur > 0.0).map(|t| Transition { dur: t.dur.min(c.dur), ..t });
                    if new.is_free(c.start, c.end(), None) {
                        new.insert(c);
                    }
                }
                crossing = next;
            }
            self.p.tracks.push(new);
        }
        // The editor expects one of each.
        for kind in [TrackKind::Video, TrackKind::Audio] {
            if !self.p.tracks.iter().any(|t| t.kind == kind) {
                self.p.tracks.push(Track::new(kind));
            }
        }
        Ok(())
    }

    /// The things of one kind that a piece points to.
    fn refs(&self, s: &'a Value, kind: &str) -> Vec<&'a Value> {
        let all = list(&s["extra_material_refs"]).iter();
        all.filter_map(|r| self.materials.get(r.as_str()?).filter(|m| m.0 == kind).map(|m| m.1)).collect()
    }

    fn clip(&mut self, s: &'a Value, track: &str) -> Option<Clip> {
        let (list_name, m) = *self.materials.get(text(&s["material_id"]))?;
        let source = match (track, list_name) {
            ("video", "videos") | ("audio", "audios") => Source::Media(self.file(m, list_name)?),
            (_, "texts") => Source::Text(self.words(m, or(&s["clip"]["scale"]["x"], 1.0))),
            ("effect", _) => Source::Adjust,
            (_, "stickers") => {
                self.lost.insert(format!("Sticker: {}", text(&m["name"])));
                return None;
            }
            _ => {
                self.lost.insert(format!("A {track} piece ({list_name})"));
                return None;
            }
        };
        let when = &s["target_timerange"];
        let start = self.p.snap(secs(&when["start"])).max(0.0);
        let dur = self.p.snap(secs(&when["start"]) + secs(&when["duration"])) - start;
        let id = self.p.new_id();
        let mut c = Clip::new(id, source, start, dur.max(self.p.frame()));
        if let Some(g) = s["group_id"].as_str().filter(|g| !g.is_empty()) {
            c.group = *self.groups.entry(g).or_insert_with(|| self.p.new_id());
        }
        // Letters larger than this editor makes them are blown up instead.
        let mut blown = 1.0;
        if let Source::Text(t) = &mut c.source {
            let size = t.size;
            t.size = size.clamp(8.0, 800.0);
            blown = (size / t.size) as f64;
        }
        c.src_in = secs(&s["source_timerange"]["start"]).max(0.0);
        c.speed.base = or(&s["speed"], 1.0).clamp(*SPEEDS.start(), *SPEEDS.end());
        c.volume.base = or(&s["volume"], 1.0).clamp(0.0, 4.0);
        c.muted = c.volume.base == 0.0;
        let curve = self.refs(s, "speeds").into_iter().find_map(|x| {
            let points: Vec<(f64, f64)> = list(&x["curve_speed"]["speed_points"]).iter().map(|p| (num(&p["x"]), num(&p["y"]))).collect();
            (points.len() > 1 && points.iter().all(|p| SPEEDS.contains(&p.1)) && points.windows(2).all(|w| w[0].0 < w[1].0)).then_some(points)
        });
        for f in self.refs(s, "audio_fades") {
            (c.fade_in, c.fade_out) = (secs(&f["fade_in_duration"]).min(c.dur), secs(&f["fade_out_duration"]).min(c.dur));
        }
        c.denoise = !self.refs(s, "realtime_denoises").is_empty();
        if track != "audio" {
            place(&mut c, s);
        }
        self.keys(&mut c, s);
        if let Source::Text(_) = c.source {
            // CapCut's letters stop growing at this size, however far they are blown up.
            let size = serde_json::from_str::<Value>(text(&m["content"])).map_or(15.0, |v| or(&v["styles"][0]["size"], 15.0));
            c.scale.base = c.scale.base.min(300.0 / size.max(1.0));
        }
        c.scale.base *= blown;
        c.scale.keys.iter_mut().for_each(|k| k.v *= blown);
        if track != "audio" {
            self.crop(&mut c, m);
            self.looks(&mut c, s);
            if track == "effect" {
                self.effect(&mut c, m);
            }
            for a in self.refs(s, "material_animations").into_iter().flat_map(|a| list(&a["animations"])) {
                let new = Motion { kind: motion(text(&a["name"])), dur: secs(&a["duration"]).clamp(0.05, c.dur.max(0.05)) };
                match text(&a["type"]) {
                    "in" => c.enter = Some(new),
                    "out" => c.leave = Some(new),
                    _ => _ = self.lost.insert(format!("Animation: {}", text(&a["name"]))),
                }
            }
        }
        c.beats = self.refs(s, "beats").into_iter().flat_map(|b| list(&b["user_beats"])).map(secs).collect();
        if num(&m["matting"]["flag"]) != 0.0 {
            self.lost.insert("A background CapCut cut out".into());
        }
        if self.refs(s, "vocal_separations").iter().any(|v| num(&v["choice"]) != 0.0) {
            self.lost.insert("A voice CapCut split from its music".into());
        }
        if s["reverse"] == true {
            self.lost.insert("A clip that plays backwards: use Reverse on it again".into());
        }
        if let Some(points) = curve {
            presets::curve_speed(&mut c, &points, self.p.frame());
        }
        // Never past the end of the file.
        let most = (self.p.max_dur(&c) / self.p.frame() + 1e-6).floor() * self.p.frame();
        c.dur = c.dur.min(most);
        (c.dur > 0.0).then_some(c)
    }

    fn file(&mut self, m: &Value, list_name: &str) -> Option<u64> {
        // Some paths start with a stand-in for the project's own folder.
        let path = match text(&m["path"]) {
            p if p.starts_with("##") => self.folder.join(p.split_once('/').map_or("", |p| p.1)),
            "" => {
                self.lost.insert(format!("A file CapCut does not say the place of: {}", text(&m["material_name"])));
                return None;
            }
            p => PathBuf::from(p),
        };
        if let Some(id) = self.media.get(&path) {
            return Some(*id);
        }
        let id = self.p.new_id();
        let kind = match (list_name, text(&m["type"])) {
            ("audios", _) => MediaKind::Audio,
            (_, "photo") => MediaKind::Image,
            _ => MediaKind::Video,
        };
        // When the file has moved, what CapCut remembers of it has to do.
        let told = || {
            let (width, height) = (num(&m["width"]) as u32, num(&m["height"]) as u32);
            let has_audio = kind == MediaKind::Audio || m["has_audio"] == true;
            let duration = secs(&m["duration"]);
            let usable = kind == MediaKind::Audio || (width > 0 && height > 0);
            let media = Media { id, path: path.clone(), kind, duration, width, height, has_audio, assume_bt709: kind == MediaKind::Video && height.min(width) >= 720, alpha: false };
            (usable && (duration > 0.0 || kind == MediaKind::Image)).then_some(media)
        };
        let found = if path.exists() { probe(&path, id).ok() } else { None }.or_else(told);
        let Some(media) = found else {
            self.lost.insert(format!("Unreadable file: {}", path.display()));
            return None;
        };
        self.p.media.push(media);
        self.media.insert(path, id);
        Some(id)
    }

    fn words(&self, m: &Value, scale: f64) -> Text {
        let content: Value = serde_json::from_str(text(&m["content"])).unwrap_or_default();
        let style = &content["styles"][0];
        let font = font_file(text(&style["font"]["path"])).unwrap_or_default();
        let face = Fonts::default().get(&font);
        // This editor's sizes are the height of a line, CapCut's are the size of the letters.
        let tall = face.as_ref().and_then(|f| Some(f.height_unscaled() / f.units_per_em()?)).filter(|t| *t > 0.1).unwrap_or(1.15) as f64;
        let letters = or(&style["size"], or(&m["font_size"], 15.0)) * LETTER * self.p.width as f64;
        let size = (letters * tall * 1080.0 / self.p.height as f64) as f32;
        let room = or(&m["line_max_width"], 0.82) * self.p.width as f64 / (letters * scale).max(1.0);
        let solid = |v: &Value| floats(&v["content"]["solid"]["color"]);
        let stroke = &style["strokes"][0];
        let boxed = num(&m["background_style"]) != 0.0;
        Text {
            // Only captions wrap by themselves.
            content: if m["type"] == "subtitle" { wrapped(text(&content["text"]), face.as_ref(), room) } else { text(&content["text"]).into() },
            font,
            size,
            color: solid(&style["fill"]).or(hex(text(&m["text_color"]), 1.0)).unwrap_or([255; 4]),
            outline: if stroke.is_object() { (num(&stroke["width"]) as f32 * size).min(40.0) } else { 0.0 },
            outline_color: solid(stroke).unwrap_or([0, 0, 0, 255]),
            shadow: m["has_shadow"] == true,
            align: (or(&m["alignment"], 1.0) as i8 - 1).clamp(-1, 1),
            spacing: num(&m["letter_spacing"]) as f32 * size,
            leading: num(&m["line_spacing"]) as f32,
            back: if boxed { hex(text(&m["background_color"]), or(&m["background_alpha"], 1.0)) } else { None },
            back_round: num(&m["background_round_radius"]) as f32,
            bold: style["bold"] == true,
            italic: style["italic"] == true,
            underline: style["underline"] == true,
            bend: if m["text_curve"]["enable"] == true { (num(&m["text_curve"]["angle"]) / 330.0).clamp(-1.0, 1.0) as f32 } else { 0.0 },
            ..Text::default()
        }
    }

    fn keys(&mut self, c: &mut Clip, s: &Value) {
        for k in list(&s["common_keyframes"]) {
            let kind = text(&k["property_type"]);
            let (a, by) = match kind {
                "KFTypePositionX" => (&mut c.x, 0.5),
                "KFTypePositionY" => (&mut c.y, -0.5),
                "KFTypeScaleX" => (&mut c.wide, 1.0),
                "KFTypeScaleY" | "UNIFORM_SCALE" | "KFTypeUniformScale" => (&mut c.scale, 1.0),
                "KFTypeRotation" => (&mut c.rotation, 1.0),
                "KFTypeAlpha" => (&mut c.opacity, 1.0),
                "KFTypeVolume" => (&mut c.volume, 1.0),
                _ => {
                    self.lost.insert(format!("Keyframes: {}", kind.trim_start_matches("KFType")));
                    continue;
                }
            };
            let points = list(&k["keyframe_list"]);
            for (i, q) in points.iter().enumerate() {
                let (t, v) = (secs(&q["time_offset"]), num(&q["values"][0]));
                let ease = match points.get(i + 1) {
                    _ if text(&q["curveType"]) == "Line" => Ease::Linear,
                    // The handles are so many microseconds and so much further than the keyframes themselves.
                    Some(n) => {
                        let (dt, dv) = (secs(&n["time_offset"]) - t, num(&n["values"][0]) - v);
                        let share = |x: f64, of: f64| if of.abs() < 1e-9 { 0.0 } else { (x / of).clamp(-2.0, 2.0) as f32 };
                        let (a, b) = (&q["right_control"], &n["left_control"]);
                        Ease::Curve([share(secs(&a["x"]), dt), share(num(&a["y"]), dv), 1.0 + share(secs(&b["x"]), dt), 1.0 + share(num(&b["y"]), dv)])
                    }
                    None => Ease::Smooth,
                };
                a.keys.push(Key { t, v: v * by, ease });
            }
            a.keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            a.keys.dedup_by(|b, a| b.t - a.t < 1e-6);
        }
        // CapCut has a width and a height, here it is a size and how much wider than that.
        if c.scale.keys.is_empty() {
            c.scale.keys = std::mem::take(&mut c.wide.keys);
        }
        c.wide.keys.iter_mut().for_each(|k| k.v /= c.scale.at(k.t).max(0.01));
        if c.wide.keys.iter().all(|k| (k.v - c.wide.keys[0].v).abs() < 1e-3) {
            c.wide.base = c.wide.keys.first().map_or(c.wide.base, |k| k.v);
            c.wide.keys.clear();
        }
    }

    /// CapCut fits what the crop leaves into the canvas. Here the whole picture is fitted, and the crop hides some.
    fn crop(&mut self, c: &mut Clip, m: &Value) {
        let k = &m["crop"];
        let Some(media) = self.p.media_of(c).filter(|m| m.width > 0) else { return };
        let (l, t) = (num(&k["upper_left_x"]), num(&k["upper_left_y"]));
        let (r, b) = (1.0 - or(&k["lower_right_x"], 1.0), 1.0 - or(&k["lower_right_y"], 1.0));
        let (wide, high) = (1.0 - l - r, 1.0 - t - b);
        if [l, t, r, b].iter().all(|v| v.abs() < 1e-4) || wide < 0.04 || high < 0.04 {
            return;
        }
        let (cw, ch, mw, mh) = (self.p.width as f64, self.p.height as f64, media.width as f64, media.height as f64);
        let whole = (cw / mw).min(ch / mh);
        let left = (cw / (mw * wide)).min(ch / (mh * high));
        // Where the middle of what is left lies from the middle of the picture.
        let (flip_x, flip_y) = (if c.look.flip_h { -1.0 } else { 1.0 }, if c.look.flip_v { -1.0 } else { 1.0 });
        let (dx, dy) = ((l - r) / 2.0 * mw * left * flip_x, (t - b) / 2.0 * mh * left * flip_y);
        let (scale, wide, turn) = (c.scale.clone(), c.wide.clone(), c.rotation.clone());
        let off = |t: f64| {
            let (sin, cos) = turn.at(t).to_radians().sin_cos();
            let (s, dx) = (scale.at(t), dx * wide.at(t));
            ((dx * cos - dy * sin) * s / cw, (dx * sin + dy * cos) * s / ch)
        };
        (c.x.base, c.y.base) = (c.x.base - off(0.0).0, c.y.base - off(0.0).1);
        c.x.keys.iter_mut().for_each(|k| k.v -= off(k.t).0);
        c.y.keys.iter_mut().for_each(|k| k.v -= off(k.t).1);
        c.scale.base *= left / whole;
        c.scale.keys.iter_mut().for_each(|k| k.v *= left / whole);
        let (l, r) = if c.look.flip_h { (r, l) } else { (l, r) };
        let (t, b) = if c.look.flip_v { (b, t) } else { (t, b) };
        c.look.crop = [l, t, r, b].map(|v| v.max(0.0) as f32);
    }

    fn looks(&mut self, c: &mut Clip, s: &'a Value) {
        let l = &mut c.look;
        for e in self.refs(s, "effects") {
            let v = num(&e["value"]) as f32;
            let name = text(&e["name"]);
            match text(&e["type"]) {
                "mix_mode" => match blend(name) {
                    Some(b) => l.blend = b,
                    None => _ = self.lost.insert(format!("Blend mode: {name}")),
                },
                "filter" => _ = self.lost.insert(format!("Filter: {name}")),
                _ if s["enable_adjust"] == false => {}
                // CapCut's sliders are gentler or stronger than these.
                "brightness" => l.brightness += v * 0.5,
                "light_sensation" => l.brightness += v * 0.25,
                "contrast" => l.contrast += v * 0.5,
                "saturation" => l.saturation += v,
                "temperature" => l.temperature += v,
                "tone" => l.tint += v,
                "highlight" => l.highlights += v,
                "white" => l.highlights += v * 0.5,
                "shadow" => l.shadows += v,
                "black" => l.shadows += v * 0.5,
                "sharpen" => l.sharpen += v * 0.5,
                "clear" => l.sharpen += v * 0.3,
                "fade" => l.fade += v,
                "vignetting" => l.vignette += v,
                "particle" => l.grain += v * 0.5,
                _ => {}
            }
        }
        for v in [&mut l.brightness, &mut l.contrast, &mut l.saturation, &mut l.temperature, &mut l.tint, &mut l.highlights, &mut l.shadows] {
            *v = v.clamp(-1.0, 1.0);
        }
        for v in [&mut l.sharpen, &mut l.fade, &mut l.vignette, &mut l.grain] {
            *v = v.clamp(0.0, 1.0);
        }
        if s["enable_hsl"] != false {
            for h in self.refs(s, "hsl") {
                let Some(to) = (num(&h["hsl_color_type"]) as usize).checked_sub(1).and_then(|i| l.hsl.get_mut(i)) else { continue };
                let one = |v: &Value| if num(v).abs() > 1.0 { num(v) as f32 / 100.0 } else { num(v) as f32 };
                *to = [one(&h["hue"]), one(&h["saturation"]), one(&h["lightness"])];
            }
        }
        for m in self.refs(s, "masks").into_iter().chain(self.refs(s, "common_mask")) {
            let k = &m["config"];
            let shape = match text(&m["resource_type"]) {
                "circle" => MaskShape::Circle,
                "linear" => MaskShape::Half,
                "mirror" => MaskShape::Strip,
                "heart" => MaskShape::Heart,
                "star" | "pentagram" => MaskShape::Star,
                _ => MaskShape::Box,
            };
            let f = |v: &Value| num(v) as f32;
            l.mask = Some(Mask { shape, x: f(&k["centerX"]) / 2.0, y: -f(&k["centerY"]) / 2.0, w: f(&k["width"]), h: f(&k["height"]), turn: f(&k["rotation"]), feather: f(&k["feather"]), invert: k["invert"] == true });
        }
        if !self.refs(s, "chromas").is_empty() {
            self.lost.insert("Green screen: set it up again under Video, Remove BG".into());
        }
        if s["enable_color_curves"] != false {
            for m in self.refs(s, "color_curves") {
                l.curves = ["luma", "red", "green", "blue"].map(|k| lifted(list(&m[k])));
            }
        }
        for e in self.refs(s, "video_effects") {
            self.effect(c, e);
        }
    }

    fn effect(&mut self, c: &mut Clip, e: &Value) {
        use EffectKind as E;
        let name = text(&e["name"]).to_lowercase();
        if name.contains("vignette") {
            c.look.vignette = 0.6;
            return;
        }
        let kinds = [
            ("shak", E::Shake), ("pulse", E::Pulse), ("wave", E::Wave), ("ripple", E::Ripple), ("swirl", E::Swirl), ("fisheye", E::Fisheye),
            ("mirror", E::Mirror), ("kaleido", E::Kaleidoscope), ("mosaic", E::Mosaic), ("pixel", E::Mosaic), ("glitch", E::Glitch), ("vhs", E::Tape),
            ("rgb", E::Split), ("chrom", E::Split), ("glow", E::Glow), ("bloom", E::Glow), ("neon", E::Neon), ("sketch", E::Sketch),
            ("negative", E::Invert), ("invert", E::Invert), ("film", E::Film), ("leak", E::Leak), ("flash", E::Flash), ("rainbow", E::Rainbow),
            ("night", E::Night), ("snow", E::Snow), ("rain", E::Rain), ("spark", E::Sparkle), ("spotlight", E::Spotlight),
        ];
        match kinds.iter().find(|k| name.contains(k.0)) {
            Some(k) if c.look.effects.len() < EFFECTS => c.look.effects.push(Effect { kind: k.1, amount: 0.5, speed: 1.0 }),
            _ => _ = self.lost.insert(format!("Effect: {}", text(&e["name"]))),
        }
    }
}

/// How far a curve is above the straight line, at five places.
fn lifted(points: &[Value]) -> [f32; 5] {
    let at = |v: &Value| (num(&v["x"]), num(&v["y"]));
    let mut line = vec![];
    for w in points.windows(2) {
        let (a, b, c, d) = (at(&w[0]["anchor"]), at(&w[0]["right_control"]), at(&w[1]["left_control"]), at(&w[1]["anchor"]));
        for i in 0..=32 {
            let (s, r) = (i as f64 / 32.0, 1.0 - i as f64 / 32.0);
            let mix = |a: f64, b: f64, c: f64, d: f64| r * r * r * a + 3.0 * r * r * s * b + 3.0 * r * s * s * c + s * s * s * d;
            line.push((mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1)));
        }
    }
    let Some(last) = line.last().copied() else { return [0.0; 5] };
    std::array::from_fn(|i| {
        let x = i as f64 / 4.0;
        let y = line.windows(2).find(|w| w[0].0 <= x && x <= w[1].0 && w[1].0 > w[0].0).map(|w| w[0].1 + (w[1].1 - w[0].1) * (x - w[0].0) / (w[1].0 - w[0].0));
        (y.unwrap_or(if x < line[0].0 { line[0].1 } else { last.1 }) - x) as f32
    })
}

fn place(c: &mut Clip, s: &Value) {
    let at = &s["clip"];
    c.x.base = num(&at["transform"]["x"]) / 2.0;
    c.y.base = -num(&at["transform"]["y"]) / 2.0;
    let wide = or(&at["scale"]["x"], 1.0).max(0.01);
    c.scale.base = or(&at["scale"]["y"], wide).max(0.01);
    c.wide.base = wide / c.scale.base;
    c.rotation.base = num(&at["rotation"]);
    c.opacity.base = or(&at["alpha"], 1.0);
    c.look.flip_h = at["flip"]["horizontal"] == true;
    c.look.flip_v = at["flip"]["vertical"] == true;
}

/// CapCut brings fonts along in a folder that moves with every update.
fn font_file(path: &str) -> Option<String> {
    if path.is_empty() || Path::new(path).exists() {
        return Some(path.into());
    }
    let (root, rest) = path.split_once("/CapCut/Apps/")?;
    let rest = rest.split_once('/')?.1;
    let versions = std::fs::read_dir(format!("{root}/CapCut/Apps")).ok()?;
    versions.flatten().map(|v| v.path().join(rest)).find(|p| p.exists()).map(|p| p.to_string_lossy().into_owned())
}

/// Breaks lines that are wider than `room` letters' size, the way CapCut does.
fn wrapped(words: &str, font: Option<&FontArc>, room: f64) -> String {
    let Some(f) = font else { return words.into() };
    let em = f.units_per_em().unwrap_or(1000.0);
    let wide = |s: &str| s.chars().map(|c| f.h_advance_unscaled(f.glyph_id(c)) / em).sum::<f32>() as f64;
    let mut out = vec![];
    for line in words.lines() {
        let mut now = String::new();
        for w in line.split(' ') {
            let longer = if now.is_empty() { w.to_string() } else { format!("{now} {w}") };
            if !now.is_empty() && wide(&longer) > room {
                out.push(std::mem::replace(&mut now, w.into()));
            } else {
                now = longer;
            }
        }
        out.push(now);
    }
    out.join("\n")
}

fn transition(name: &str) -> TransitionKind {
    use TransitionKind as T;
    let name = name.to_lowercase();
    let kinds = [
        ("wipe left", T::WipeLeft), ("wipe down", T::WipeDown), ("slide right", T::SlideRight), ("slide down", T::SlideDown), ("pull down", T::SlideDown),
        ("pull out", T::PullOut), ("zoom out", T::PullOut), ("shake", T::Shake), ("swing", T::Swing), ("stretch", T::Stretch), ("glow", T::Glow),
        ("diamond", T::Diamond), ("checker", T::Checkers), ("pop", T::Pop),
        ("black", T::DipToBlack), ("white", T::DipToWhite), ("flash", T::DipToWhite), ("blur", T::Blur), ("glitch", T::Glitch), ("mosaic", T::Mosaic),
        ("pixel", T::Mosaic), ("spin", T::Spin), ("rotat", T::Spin), ("flip", T::Flip), ("page", T::Flip), ("clock", T::Clock), ("blind", T::Blinds),
        ("shutter", T::Blinds), ("door", T::Doors), ("circle", T::Circle), ("iris", T::Circle), ("whip", T::Whip), ("wipe up", T::WipeUp), ("wipe", T::Wipe),
        ("slide up", T::SlideUp), ("pull up", T::SlideUp), ("slide", T::Slide), ("push", T::Slide), ("pull in", T::Punch), ("zoom", T::Zoom), ("cover", T::Cover),
        ("strobe", T::Strobe), ("squeeze", T::Squeeze),
    ];
    kinds.iter().find(|k| name.contains(k.0)).map_or(T::Crossfade, |k| k.1)
}

fn motion(name: &str) -> MotionKind {
    use MotionKind as M;
    let name = name.to_lowercase();
    let kinds = [
        ("up", M::Up), ("down", M::Down), ("left", M::Left), ("right", M::Right), ("zoom out", M::Shrink), ("shrink", M::Shrink), ("zoom", M::Zoom),
        ("pop", M::Pop), ("bounce", M::Drop), ("drop", M::Drop), ("spin", M::Spin), ("rotate", M::Spin), ("flip", M::Flip), ("blur", M::Blur),
        ("swing", M::Swing), ("glitch", M::Glitch), ("wipe", M::Wipe), ("circle", M::Circle), ("mosaic", M::Mosaic), ("type", M::Type),
    ];
    kinds.iter().find(|k| name.contains(k.0)).map_or(M::Fade, |k| k.1)
}

fn blend(name: &str) -> Option<Blend> {
    Some(match name.to_lowercase().as_str() {
        "normal" => Blend::Normal,
        "screen" => Blend::Screen,
        "multiply" => Blend::Multiply,
        "lighten" => Blend::Lighten,
        "darken" => Blend::Darken,
        "add" | "linear dodge" | "dodge" => Blend::Add,
        "color dodge" => Blend::ColorDodge,
        "subtract" => Blend::Subtract,
        "overlay" => Blend::Overlay,
        "soft light" => Blend::SoftLight,
        "hard light" => Blend::HardLight,
        "color burn" => Blend::ColorBurn,
        "linear burn" => Blend::LinearBurn,
        "difference" => Blend::Difference,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_come_along() {
        let p = |x: f64, y: f64| serde_json::json!({"x": x, "y": y});
        let straight = serde_json::json!([{"anchor": p(0.0, 0.0), "right_control": p(0.33, 0.33)}, {"left_control": p(0.67, 0.67), "anchor": p(1.0, 1.0)}]);
        assert!(lifted(list(&straight)).iter().all(|v| v.abs() < 1e-3));
        let up = serde_json::json!([{"anchor": p(0.0, 0.2), "right_control": p(0.33, 0.47)}, {"left_control": p(0.67, 0.73), "anchor": p(1.0, 1.0)}]);
        let up = lifted(list(&up));
        assert!((up[0] - 0.2).abs() < 1e-3 && (up[2] - 0.1).abs() < 1e-2 && up[4].abs() < 1e-3, "{up:?}");
        assert_eq!(lifted(&[]), [0.0; 5]);
    }

    #[test]
    #[ignore = "needs CapCut projects on this computer"]
    fn every_project_here_opens() {
        let mut lost = std::collections::BTreeMap::new();
        for (name, file) in projects() {
            let (p, l) = load(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
            l.into_iter().for_each(|l| *lost.entry(l).or_insert(0) += 1);
            let clips: Vec<_> = p.tracks.iter().flat_map(|t| &t.clips).collect();
            let bold = clips.iter().filter(|c| matches!(&c.source, Source::Text(t) if t.bold)).count();
            let tied = clips.iter().filter(|c| c.group > 0).count();
            println!("{} clips, {} markers, {tied} grouped, {bold} bold, {} curves", clips.len(), p.marks.len(), clips.iter().filter(|c| !c.speed.keys.is_empty()).count());
        }
        println!("{lost:?}");
    }

    #[test]
    fn capcut_projects_open() {
        let json = serde_json::json!({
            "canvas_config": {"width": 1080, "height": 1921}, "fps": 30.0,
            "materials": {
                "videos": [{"id": "v", "type": "video", "path": "Z:/gone.mp4", "width": 1000, "height": 1000, "duration": 10_000_000, "has_audio": true, "matting": {"flag": 1},
                    "crop": {"upper_left_x": 0.5, "upper_left_y": 0.0, "lower_right_x": 1.0, "lower_right_y": 1.0}}],
                "texts": [{"id": "t", "content": "{\"text\":\"Hi\",\"styles\":[{\"size\":10,\"fill\":{\"content\":{\"solid\":{\"color\":[1,0,0]}}}}]}"}],
                "transitions": [{"id": "x", "name": "Dissolve", "duration": 500_000}],
                "effects": [{"id": "e", "type": "saturation", "value": -1.0}],
                "beats": [{"id": "b", "user_beats": [1_500_000]}],
                "vocal_separations": [{"id": "s", "choice": 2}],
                "video_effects": [{"id": "w", "name": "Something odd"}],
            },
            "tracks": [
                {"type": "video", "attribute": 0, "segments": [
                    {"material_id": "v", "target_timerange": {"start": 0, "duration": 2_000_000}, "source_timerange": {"start": 1_000_000, "duration": 4_000_000}, "speed": 2.0, "volume": 0.5,
                        "clip": {"alpha": 1.0, "scale": {"x": 1.0, "y": 1.0}, "transform": {"x": 0.0, "y": 0.5}}, "extra_material_refs": ["x", "e", "b", "s"],
                        "common_keyframes": [{"property_type": "KFTypeAlpha", "keyframe_list": [{"time_offset": 0, "values": [0.0], "curveType": "Line"}, {"time_offset": 1_000_000, "values": [1.0], "curveType": "Line"}]}]},
                    {"material_id": "v", "target_timerange": {"start": 2_000_000, "duration": 1_000_000}, "source_timerange": {"start": 5_000_000, "duration": 1_000_000}, "speed": 1.0, "volume": 1.0,
                        "clip": {"scale": {"x": 1.0}}, "extra_material_refs": ["w"]},
                ]},
                {"type": "text", "segments": [{"material_id": "t", "target_timerange": {"start": 500_000, "duration": 1_000_000}, "clip": {"scale": {"x": 2.0, "y": 4.0}, "transform": {"x": 0.5, "y": 0.0}},
                    "common_keyframes": [
                        {"property_type": "KFTypeScaleX", "keyframe_list": [{"time_offset": 0, "values": [1.0], "curveType": "Line"}, {"time_offset": 500_000, "values": [6.0], "curveType": "Line"}]},
                        {"property_type": "KFTypeScaleY", "keyframe_list": [{"time_offset": 0, "values": [1.0], "curveType": "Line"}, {"time_offset": 500_000, "values": [2.0], "curveType": "Line"}]}]}]},
            ],
        });
        let dir = std::env::temp_dir().join(format!("offcut-capcut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("draft_content.json");
        std::fs::write(&file, json.to_string()).unwrap();
        let (p, lost) = load(&file).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!((p.width, p.height, p.media.len(), p.tracks.len()), (1080, 1920, 1, 3));
        let [a, b] = &p.tracks[0].clips[..] else { panic!() };
        assert_eq!((a.start, a.dur, a.src_in, a.speed.base, a.volume.base), (0.0, 2.0, 1.0, 2.0, 0.5));
        assert_eq!((a.opacity.at(0.5), a.look.saturation), (0.5, -1.0));
        // The right half of a square fills a portrait canvas better, and has to move left to be in the middle.
        assert_eq!(a.look.crop, [0.5, 0.0, 0.0, 0.0]);
        let bigger = 1920.0 / 1080.0;
        assert!((a.scale.base - bigger).abs() < 1e-9 && (a.x.base + 0.25 * bigger).abs() < 1e-9 && a.y.base == -0.25);
        assert_eq!(b.transition, Some(Transition::new(TransitionKind::Crossfade, 0.5)));
        let words = &p.tracks[1].clips[0];
        assert!(matches!(&words.source, Source::Text(t) if t.content == "Hi" && t.color == [255, 0, 0, 255]));
        assert_eq!((words.start, words.x.base, words.scale.base, words.wide.base), (0.5, 0.25, 4.0, 0.5));
        // Grows to twice as high and six times as wide.
        assert_eq!((words.scale.at(0.5), words.wide.at(0.0), words.wide.at(0.5)), (2.0, 1.0, 3.0));
        assert_eq!(a.beats, [1.5]);
        assert_eq!(lost, ["A background CapCut cut out", "A voice CapCut split from its music", "Effect: Something odd"]);
    }
}

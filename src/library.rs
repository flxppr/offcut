//! The panel on the left: everything that can be added.
use crate::app::{ACCENT, App, DIM, RAISED, TEXT};
use crate::icons::{self, Icon};
use crate::model::*;
use crate::render::{Cell, Compositor};
use crate::{presets, sounds};
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};
use eframe::egui_wgpu::RenderState;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Media,
    Audio,
    Text,
    Stickers,
    Effects,
    Transitions,
    Captions,
    Filters,
    Adjust,
}
const TABS: [(Tab, &str, Icon); 9] = [
    (Tab::Media, "Media", icons::MEDIA),
    (Tab::Audio, "Audio", icons::AUDIO),
    (Tab::Text, "Text", icons::TEXT),
    (Tab::Stickers, "Stickers", icons::STICKER),
    (Tab::Effects, "Effects", icons::EFFECTS),
    (Tab::Transitions, "Transitions", icons::TRANSITIONS),
    (Tab::Captions, "Captions", icons::CAPTIONS),
    (Tab::Filters, "Filters", icons::FILTERS),
    (Tab::Adjust, "Adjustment", icons::ADJUST),
];

/// The groups on the left of a tab, and the tiles in each. The ones without tiles show everything.
fn groups(tab: Tab) -> &'static [(&'static str, &'static [&'static str])] {
    match tab {
        Tab::Media => &[("Import", &[])],
        Tab::Audio => &[("Sound effects", &[])],
        Tab::Text => &[("Add text", &[])],
        Tab::Stickers => &[("Emoji", &[]), ("Shapes", &[])],
        Tab::Captions => &[("Add captions", &[])],
        Tab::Adjust => &[("Customized", &[])],
        Tab::Effects => &[
            ("All", &[]),
            ("Motion", &["Camera shake", "Zoom pulse", "Wave", "Ripple", "Swirl", "Film roll", "Zoom blur", "Rocking", "Strobe"]),
            ("Glitch", &["Glitch", "RGB split", "Negative", "Color cycle", "Night vision", "Heat camera", "Mosaic"]),
            ("Retro", &["VHS", "Camcorder", "Old screen", "Old film", "Cinema bars"]),
            ("Light", &["Glow", "Neon edges", "Light leak", "Flash", "Sparkle", "Spotlight", "Dreamy", "Bokeh"]),
            ("Comic", &["Pencil", "Poster", "Comic dots", "Two colors"]),
            ("Lens", &["Fisheye", "Mirror", "Kaleidoscope", "Four up", "Three up", "Tilt shift", "Edge blur", "Focus pull"]),
            ("Nature", &["Snow", "Rain", "Fog", "Embers"]),
            ("Party", &["Confetti", "Hearts"]),
        ],
        Tab::Transitions => &[
            ("All", &[]),
            ("Basic", &["Crossfade", "Dip to black", "Flash", "Blur", "Glow", "Strobe", "Dissolve"]),
            ("Camera", &["Zoom", "Punch in", "Pull out", "Spin", "Swing", "Shake", "Flip", "Pop", "Roll"]),
            ("Slide", &["Slide", "Slide up", "Slide right", "Slide down", "Cover", "Drop in", "Bounce in", "Whip pan", "Whip right", "Whip up", "Whip down", "Squeeze", "Stretch"]),
            ("Mask", &["Wipe", "Wipe up", "Wipe left", "Wipe down", "Diagonal", "Circle", "Diamond", "Clock", "Blinds", "Shutters", "Fan", "Doors", "Checkers", "Zigzag", "Heart", "Star"]),
            ("Glitch", &["Glitch", "Mosaic"]),
        ],
        Tab::Filters => &[
            ("All", &[]),
            ("Life", &["Fresh", "Vivid", "Sunny", "Golden hour", "Peach", "Rose", "Candy", "Lavender"]),
            ("Movies", &["Teal orange", "Blockbuster", "Moody", "Forest", "Arctic", "Midnight", "Cyber", "Toxic"]),
            ("Retro", &["Film", "Faded", "Instant", "Seventies", "Sepia"]),
            ("Mono", &["Mono", "Noir", "Silver"]),
        ],
    }
}

/// Something from the library.
#[derive(Clone, PartialEq)]
pub enum Pick {
    Text(usize),
    Sticker(char),
    Fill(usize),
    Shape(usize),
    Effect(EffectKind),
    Filter(Option<&'static str>),
    Transition(Option<TransitionKind>),
    Sound(usize),
    Adjust,
}

pub struct Tile {
    pub name: String,
    pub p: Project,
    /// The moment it shows when the pointer is not on it.
    pub still: f64,
}

/// A grid of tiles, all drawn into one picture by the same code that draws the video.
pub struct Gallery {
    gpu: RenderState,
    comp: Compositor,
    shown: Option<(egui::TextureId, eframe::wgpu::Texture)>,
    page: String,
    tiles: Vec<Tile>,
    stale: bool,
    hover: Option<(usize, Instant)>,
}
const ACROSS: u32 = 8;

impl Gallery {
    pub fn new(gpu: RenderState) -> Self {
        let comp = Compositor::new(gpu.device.clone(), gpu.queue.clone());
        Self { gpu, comp, shown: None, page: String::new(), tiles: vec![], stale: true, hover: None }
    }

    /// Shows a page of tiles and says which one was clicked. `build` makes them when the page is new.
    #[allow(clippy::too_many_arguments)]
    pub fn grid(&mut self, ui: &mut egui::Ui, page: &str, square: bool, build: impl FnOnce() -> Vec<Tile>, lit: impl Fn(usize) -> bool, drag: impl Fn(usize) -> Option<Pick>) -> Option<usize> {
        if self.page != page {
            self.page = page.to_string();
            self.tiles = build();
            (self.stale, self.hover) = (true, None);
        }
        let (cw, ch) = if square { (96, 96) } else { (160, 90) };
        let rows = (self.tiles.len() as u32).div_ceil(ACROSS).max(1);
        let (w, h) = (ACROSS * cw, rows * ch);
        if self.stale || self.hover.is_some() {
            let moving = self.hover.map(|(i, since)| (i, since.elapsed().as_secs_f64()));
            let cells: Vec<Cell> = (0u32..)
                .zip(&self.tiles)
                .map(|(i, tile)| {
                    let t = moving.filter(|m| m.0 == i as usize).map_or(tile.still, |m| m.1 % tile.p.duration().max(0.1));
                    Cell { p: &tile.p, t, x: i % ACROSS * cw, y: i / ACROSS * ch, w: cw, h: ch }
                })
                .collect();
            let (tex, _) = self.comp.draw(&cells, w, h, false);
            show_texture(&self.gpu, &mut self.shown, tex);
            self.stale = false;
        }
        let id = self.shown.as_ref()?.0;

        let gap = 6.0;
        let want = if square { 46.0 } else { 88.0 };
        let room = ui.available_width() - 4.0;
        let n = ((room + gap) / (want + gap)).floor().max(2.0);
        let tw = (room - gap * (n - 1.0)) / n;
        let th = if square { tw } else { tw * 9.0 / 16.0 };
        let label = if square { 0.0 } else { 17.0 };
        let (mut clicked, mut over) = (None, None);
        let count = self.tiles.len();
        for first in (0..count).step_by(n as usize) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for i in first..(first + n as usize).min(count) {
                    let (rect, r) = ui.allocate_exact_size(vec2(tw, th + label), Sense::click_and_drag());
                    let name = &self.tiles[i].name;
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                    let pic = Rect::from_min_size(rect.min, vec2(tw, th));
                    let (x, y) = ((i as u32 % ACROSS) as f32, (i as u32 / ACROSS) as f32);
                    let uv = Rect::from_min_size(pos2(x / ACROSS as f32, y / rows as f32), vec2(1.0 / ACROSS as f32, 1.0 / rows as f32));
                    if ui.is_rect_visible(rect) {
                        let p = ui.painter();
                        p.image(id, pic, uv, Color32::WHITE);
                        let (edge, wide) = match () {
                            _ if lit(i) => (ACCENT(), 2.0),
                            _ if r.hovered() => (Color32::from_gray(150), 1.0),
                            _ => (Color32::TRANSPARENT, 1.0),
                        };
                        p.rect_stroke(pic, 3.0, Stroke::new(wide, edge), StrokeKind::Inside);
                        if r.hovered() && !square {
                            let at = pic.right_bottom() - vec2(12.0, 12.0);
                            p.circle_filled(at, 8.0, ACCENT());
                            icons::paint(p, icons::PLUS, at, 8.0, Color32::BLACK);
                        }
                        if !square {
                            let color = if lit(i) { ACCENT() } else { Color32::from_gray(200) };
                            ui.painter_at(rect).text(pos2(rect.left() + 1.0, pic.bottom() + 2.0), Align2::LEFT_TOP, name, FontId::proportional(11.5), color);
                        }
                    }
                    if let Some(p) = drag(i) {
                        r.dnd_set_drag_payload(p);
                    }
                    if r.hovered() {
                        over = Some(i);
                    }
                    if r.clicked() {
                        clicked = Some(i);
                    }
                }
            });
        }
        // Only the tile under the pointer moves, so a still window costs nothing.
        if over != self.hover.map(|h| h.0) {
            self.hover = over.map(|i| (i, Instant::now()));
            self.stale = true;
            ui.ctx().request_repaint();
        }
        if self.hover.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        clicked
    }
}

/// Makes a picture from the graphics card something the window can show.
pub fn show_texture(gpu: &RenderState, shown: &mut Option<(egui::TextureId, eframe::wgpu::Texture)>, tex: &eframe::wgpu::Texture) {
    if shown.as_ref().is_some_and(|(_, old)| old == tex) {
        return;
    }
    let view = tex.create_view(&Default::default());
    let mut r = gpu.renderer.write();
    let filter = eframe::wgpu::FilterMode::Linear;
    let id = match shown {
        Some((id, _)) => {
            r.update_egui_texture_from_wgpu_texture(&gpu.device, &view, filter, *id);
            *id
        }
        None => r.register_native_texture(&gpu.device, &view, filter),
    };
    drop(r);
    *shown = Some((id, tex.clone()));
}

// ---- what is on the tiles ----

/// A little project to show on a tile. The clips get ids of their own, as all tiles are drawn together.
pub fn tile(n: usize, name: &str, still: f64, square: bool, clips: Vec<Clip>) -> Tile {
    let mut p = Project { width: if square { 900 } else { 1600 }, height: 900, background: [38; 3], ..Default::default() };
    for (k, mut c) in clips.into_iter().enumerate() {
        c.id = (n * 4 + k + 1) as u64;
        p.tracks[0].insert(c);
    }
    Tile { name: name.into(), p, still }
}
fn scene(n: u8, start: f64, dur: f64) -> Clip {
    Clip::new(0, Source::Sample(n), start, dur)
}

fn filter_tiles() -> Vec<Tile> {
    let one = |i: usize, name: &str| {
        let mut c = scene(0, 0.0, 4.0);
        c.look.filter = Some(Filter { name: name.into(), amount: 1.0 });
        tile(i, name, 0.0, false, vec![c])
    };
    std::iter::once("None").chain(presets::FILTERS.iter().map(|f| f.0)).enumerate().map(|(i, name)| one(i, name)).collect()
}
fn effect_tiles() -> Vec<Tile> {
    let one = |(i, kind): (usize, &EffectKind)| {
        let mut c = scene(0, 0.0, 6.0);
        c.look.effects.push(Effect { kind: *kind, amount: 0.7, speed: 1.0 });
        tile(i, kind.label(), 0.55, false, vec![c])
    };
    EffectKind::ALL.iter().enumerate().map(one).collect()
}
fn transition_tiles() -> Vec<Tile> {
    let one = |(i, kind): (usize, Option<TransitionKind>)| {
        let mut b = scene(1, 0.5, 1.6);
        b.transition = kind.map(|kind| Transition::new(kind, 1.0));
        tile(i, kind.map_or("None", |k| k.label()), 0.92, false, vec![scene(0, 0.0, 0.5), b])
    };
    std::iter::once(None).chain(TransitionKind::ALL.iter().map(|k| Some(*k))).enumerate().map(one).collect()
}
fn text_tiles(fonts: &[(String, String)]) -> Vec<Tile> {
    let one = |(i, (name, font, style)): (usize, (&'static str, &'static str, Text))| {
        let t = Text { content: "Text".into(), font: font_file(fonts, font), size: 420.0, outline: style.outline * 4.0, spacing: style.spacing * 4.0, ..style };
        tile(i, name, 0.0, false, vec![Clip::new(0, Source::Text(t), 0.0, 1.0)])
    };
    presets::text_styles().into_iter().enumerate().map(one).collect()
}
fn sticker_tiles() -> Vec<Tile> {
    let one = |(i, s): (usize, char)| {
        let mut c = Clip::new(0, Source::Sticker(s.into()), 0.0, 1.0);
        c.scale.base = 2.9;
        tile(i, "Sticker", 0.0, true, vec![c])
    };
    presets::STICKERS.chars().enumerate().map(one).collect()
}
fn fill_tiles() -> Vec<Tile> {
    let fill = |(name, f): (&str, Fill)| (name.to_string(), f, 0.0);
    let shape = |&(name, aspect, round): &(&str, f32, f32)| (name.to_string(), Fill { top: [235; 4], bottom: [235; 4], aspect: Some(aspect) }, round);
    let all = presets::SHAPES.iter().map(shape).chain(presets::fills().into_iter().map(fill));
    all.enumerate()
        .map(|(i, (name, f, round))| {
            let mut c = Clip::new(0, Source::Fill(f), 0.0, 1.0);
            c.look.corner = round;
            c.scale.base = if f.aspect.is_some_and(|a| a < 2.0) { 1.7 } else { 2.4 };
            tile(i, &name, 0.0, false, vec![c])
        })
        .collect()
}
/// Ways in (or out), shown on a picture or on words.
pub fn motion_tiles(out: bool, words: bool) -> Vec<Tile> {
    let one = |(i, kind): (usize, Option<MotionKind>)| {
        let mut c = actor(words);
        let m = kind.map(|kind| Motion { kind, dur: 1.0 });
        if out { c.leave = m } else { c.enter = m }
        lengthen(&mut c, kind == Some(MotionKind::Words));
        tile(i, kind.map_or("None", |k| k.label()), if out { 1.65 } else { 0.35 }, false, vec![c])
    };
    let kinds = motion_kinds(words);
    kinds.into_iter().enumerate().map(one).collect()
}
/// Typing only means something for words.
pub fn motion_kinds(words: bool) -> Vec<Option<MotionKind>> {
    std::iter::once(None).chain(MotionKind::ALL.iter().filter(|k| words || !k.wordy()).map(|k| Some(*k))).collect()
}
pub fn cycle_kinds(words: bool) -> Vec<Option<CycleKind>> {
    std::iter::once(None).chain(CycleKind::ALL.iter().filter(|k| words || !k.wordy()).map(|k| Some(*k))).collect()
}
pub fn cycle_tiles(words: bool) -> Vec<Tile> {
    let one = |(i, kind): (usize, Option<CycleKind>)| {
        let mut c = actor(words);
        c.cycle = kind.map(|kind| Cycle { kind, speed: 1.0 });
        lengthen(&mut c, kind.is_some_and(CycleKind::wordy));
        tile(i, kind.map_or("None", |k| k.label()), 0.3, false, vec![c])
    };
    cycle_kinds(words).into_iter().enumerate().map(one).collect()
}
/// Takes more than one word to show what it does.
fn lengthen(c: &mut Clip, yes: bool) {
    if let Source::Text(t) = &mut c.source
        && yes
    {
        (t.content, t.size) = ("One two three".into(), 220.0);
    }
}
fn actor(words: bool) -> Clip {
    let what = if words { Source::Text(Text { content: "Text".into(), size: 360.0, ..Default::default() }) } else { Source::Sample(1) };
    let mut c = Clip::new(0, what, 0.0, 2.0);
    c.scale.base = if words { 1.0 } else { 0.7 };
    c
}

pub fn font_file(fonts: &[(String, String)], name: &str) -> String {
    fonts.iter().find(|f| f.0 == name).or(fonts.iter().find(|f| f.0 == "Arial Bold")).map(|f| f.1.clone()).unwrap_or_default()
}

// ---- the panel ----

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    egui::ScrollArea::horizontal().id_salt("tabs").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (tab, name, icon) in TABS {
                let label = ui.painter().layout_no_wrap(name.into(), FontId::proportional(11.0), Color32::PLACEHOLDER);
                let (rect, r) = ui.allocate_exact_size(vec2((label.size().x + 8.0).max(43.0), 42.0), Sense::click());
                let on = app.tab == tab;
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, name));
                let color = match () {
                    _ if on => ACCENT(),
                    _ if r.hovered() => Color32::WHITE,
                    _ => Color32::from_gray(190),
                };
                icons::paint(ui.painter(), icon, rect.center_top() + vec2(0.0, 13.0), 17.0, color);
                ui.painter().galley(pos2(rect.center().x - label.size().x / 2.0, rect.top() + 26.0), label, color);
                if r.clicked() && !on {
                    (app.tab, app.group) = (tab, 0);
                }
            }
        });
    });
    ui.separator();
    // Groups on the left, what is in them on the right.
    let all = ui.available_rect_before_wrap();
    let split = all.left() + 92.0;
    ui.scope_builder(egui::UiBuilder::new().max_rect(all.with_max_x(split)), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        app.group = app.group.min(groups(app.tab).len() - 1);
        for (i, (name, _)) in groups(app.tab).iter().enumerate() {
            let (rect, r) = ui.allocate_exact_size(vec2(88.0, 26.0), Sense::click());
            let on = app.group == i;
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, *name));
            if on || r.hovered() {
                ui.painter().rect_filled(rect, 4.0, RAISED());
            }
            let color = if on { ACCENT() } else { Color32::from_gray(200) };
            ui.painter().text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(12.5), color);
            if r.clicked() {
                app.group = i;
            }
        }
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(all.with_min_x(split + 8.0)), |ui| {
        if app.tab == Tab::Media {
            return app.media_list(ui);
        }
        let mut g = app.gallery.take().unwrap();
        let pick = egui::ScrollArea::vertical().id_salt((app.tab as u8, app.group)).auto_shrink(false).show(ui, |ui| page(app, ui, &mut g)).inner;
        app.gallery = Some(g);
        if let Some(p) = pick {
            app.apply(&p, None, app.playhead);
        }
    });
    ui.advance_cursor_after_rect(all);
}

/// Only the tiles of the group that is open, and where each was before.
#[allow(clippy::too_many_arguments)]
fn grouped(app: &App, g: &mut Gallery, ui: &mut egui::Ui, page: &str, names: &[&str], build: impl FnOnce() -> Vec<Tile>, lit: impl Fn(usize) -> bool, drag: impl Fn(usize) -> Option<Pick>) -> Option<usize> {
    let only = groups(app.tab)[app.group].1;
    let shown: Vec<usize> = (0..names.len()).filter(|i| only.is_empty() || only.contains(&names[*i])).collect();
    let keep = |tiles: Vec<Tile>| tiles.into_iter().enumerate().filter(|(i, _)| shown.contains(i)).map(|t| t.1).collect();
    g.grid(ui, &format!("{page} {}", app.group), false, || keep(build()), |i| lit(shown[i]), |i| drag(shown[i])).map(|i| shown[i])
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).weak().size(11.5)).wrap());
    ui.add_space(4.0);
}

fn page(app: &mut App, ui: &mut egui::Ui, g: &mut Gallery) -> Option<Pick> {
    let sel: Option<Clip> = app.selection.first().and_then(|id| app.project.clip(*id)).cloned();
    let onto = if sel.is_some() { "Click to put one on the selected clip." } else { "Click to put one over everything, or select a clip first." };
    match app.tab {
        Tab::Media => None,
        Tab::Audio => audio(app, ui),
        Tab::Text => {
            hint(ui, "Click a style to add text, or to restyle the text you selected.");
            let fonts = app.fonts.clone();
            let fonts = fonts.get().map_or(&[][..], |f| f.as_slice());
            let page = format!("text {}", fonts.len());
            g.grid(ui, &page, false, || text_tiles(fonts), |_| false, |i| Some(Pick::Text(i))).map(Pick::Text)
        }
        Tab::Stickers => {
            if app.group == 1 {
                let what = |i: usize| if i < presets::SHAPES.len() { Pick::Shape(i) } else { Pick::Fill(i - presets::SHAPES.len()) };
                g.grid(ui, "shapes", false, fill_tiles, |_| false, |i| Some(what(i))).map(what)
            } else {
                let what = |i: usize| Pick::Sticker(presets::STICKERS.chars().nth(i).unwrap());
                g.grid(ui, "stickers", true, sticker_tiles, |_| false, |i| Some(what(i))).map(what)
            }
        }
        Tab::Effects => {
            hint(ui, onto);
            let lit = |i: usize| sel.as_ref().is_some_and(|c| c.look.effects.iter().any(|e| e.kind == EffectKind::ALL[i]));
            let what = |i: usize| Pick::Effect(EffectKind::ALL[i]);
            let names: Vec<&str> = EffectKind::ALL.iter().map(|k| k.label()).collect();
            grouped(app, g, ui, "effects", &names, effect_tiles, lit, |i| Some(what(i))).map(what)
        }
        Tab::Transitions => {
            hint(ui, if sel.is_some() { "Click to start the selected clip with one." } else { "Click to put one on the cut nearest the playhead." });
            let what = |i: usize| Pick::Transition(i.checked_sub(1).map(|i| TransitionKind::ALL[i]));
            let now = sel.as_ref().map(|c| c.transition.map(|t| t.kind));
            let names: Vec<&str> = std::iter::once("None").chain(TransitionKind::ALL.iter().map(|k| k.label())).collect();
            let picked = grouped(app, g, ui, "transitions", &names, transition_tiles, |i| now.is_some_and(|k| Pick::Transition(k) == what(i)), |i| Some(what(i))).map(what);
            ui.add_space(6.0);
            if ui.add_enabled(now.flatten().is_some(), egui::Button::new("Apply to all")).clicked() {
                app.transition_everywhere(sel.as_ref().unwrap().transition.unwrap());
            }
            picked
        }
        Tab::Captions => {
            hint(ui, "Transcribe the speech on the timeline, or bring in a caption file. Each line becomes a text you can move and restyle.");
            if ui.add(egui::Button::new(egui::RichText::new("Auto captions").color(crate::app::INK())).fill(ACCENT())).on_hover_text("Transcribe the speech on the timeline").clicked() {
                app.auto_captions(ui.ctx());
            }
            if ui.button("Import file (SRT)").clicked()
                && let Some(f) = rfd::FileDialog::new().add_filter("Captions", &["srt"]).pick_file()
            {
                app.import_captions(&f);
            }
            None
        }
        Tab::Filters => {
            hint(ui, onto);
            let name = |i: usize| i.checked_sub(1).map(|i| presets::FILTERS[i].0);
            let now = sel.as_ref().map(|c| c.look.filter.as_ref().map(|f| f.name.clone()));
            let lit = |i: usize| now.as_ref().is_some_and(|n| n.as_deref() == name(i));
            let names: Vec<&str> = std::iter::once("None").chain(presets::FILTERS.iter().map(|f| f.0)).collect();
            grouped(app, g, ui, "filters", &names, filter_tiles, lit, |i| Some(Pick::Filter(name(i)))).map(|i| Pick::Filter(name(i)))
        }
        Tab::Adjust => {
            hint(ui, "An adjustment layer changes the colors and effects of everything under it, for as long as it lasts.");
            ui.button("Add adjustment").clicked().then_some(Pick::Adjust)
        }
    }
}

fn audio(app: &mut App, ui: &mut egui::Ui) -> Option<Pick> {
    let on = app.recorder.is_some();
    if ui.button(if on { "Stop recording" } else { "Record" }).clicked() {
        app.record();
    }
    hint(ui, if on { "Recording. The timeline plays along." } else { "Recording starts at the playhead." });
    let mut pick = None;
    for (i, (name, len, _)) in sounds::ALL.iter().enumerate() {
        ui.horizontal(|ui| {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width() - 54.0, 24.0), Sense::click_and_drag());
            if r.hovered() {
                ui.painter().rect_filled(rect, 3.0, RAISED());
            }
            r.dnd_set_drag_payload(Pick::Sound(i));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Listen to {name}")));
            ui.painter().text(rect.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(13.0), TEXT());
            ui.painter().text(rect.right_center() - vec2(6.0, 0.0), Align2::RIGHT_CENTER, format!("{len:.1}s"), FontId::proportional(11.0), DIM());
            if r.on_hover_text("Click to listen").clicked() {
                app.listen(i);
            }
            if ui.button("Add").clicked() {
                pick = Some(Pick::Sound(i));
            }
        });
    }
    pick
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_in_a_group() {
        let transitions = TransitionKind::ALL.iter().map(|k| k.label()).collect();
        let effects = EffectKind::ALL.iter().map(|k| k.label()).collect();
        let filters = presets::FILTERS.iter().map(|f| f.0).collect();
        for (tab, names) in [(Tab::Transitions, transitions), (Tab::Effects, effects), (Tab::Filters, filters)] as [(Tab, Vec<&str>); 3] {
            let mut listed: Vec<&str> = groups(tab).iter().flat_map(|g| g.1).copied().collect();
            let mut names = names;
            listed.sort_unstable();
            names.sort_unstable();
            assert_eq!(listed, names);
        }
    }
}

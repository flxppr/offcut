//! The panel on the right: everything about the selected clip.
use crate::app::{ACCENT, App, DIM};
use crate::bake::Bake;
use crate::library::{self, Gallery};
use crate::model::*;
use crate::presets;
use eframe::egui::{self, Color32, DragValue, Slider, pos2, vec2};
use std::ops::RangeInclusive;

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Picture,
    Sound,
    Speed,
    Motion,
    Look,
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space(4.0);
        let Some(&id) = app.selection.first() else {
            app.details(ui);
            return;
        };
        if app.locked(id) {
            ui.weak("This track is locked.");
            return;
        }
        if app.selection.len() > 1 {
            ui.weak(format!("{} clips selected. Showing the first.", app.selection.len()));
        }
        clip(app, ui, id);
    });
}

pub fn help(ui: &mut egui::Ui) {
    let keys = [
        ("Space", "Play or pause"),
        ("Ctrl B", "Split"),
        ("Ctrl Shift B", "Split everything"),
        ("Q / W", "Delete left / right"),
        ("Del", "Delete"),
        ("Shift Del", "Delete and close the gap"),
        ("K, or Shift Alt K", "Add or remove a keyframe"),
        ("Ctrl Z / Ctrl Shift Z", "Undo / redo"),
        ("Ctrl C / X / V / D", "Copy / cut / paste / duplicate"),
        ("Ctrl Shift C / V", "Copy / paste attributes"),
        ("Ctrl Shift S", "Extract audio"),
        ("Ctrl R", "Speed"),
        ("Ctrl J", "Mark a beat"),
        ("M", "Add or remove a marker"),
        ("Ctrl G / Ctrl Shift G", "Group / ungroup"),
        ("N / P", "Auto snapping / main track magnet"),
        ("← →", "One frame (Shift: ten)"),
        ("↑ ↓", "Previous / next cut"),
        ("Home / End", "Start / end"),
        ("Ctrl + / −", "Zoom the timeline"),
        ("Shift Z", "Zoom to fit"),
        ("Ctrl F", "Full screen"),
        ("Ctrl I / E / S", "Import / export / save"),
    ];
    egui::Grid::new("help").num_columns(2).spacing([12.0, 5.0]).show(ui, |ui| {
        for (k, what) in keys {
            ui.monospace(k);
            ui.weak(what);
            ui.end_row();
        }
    });
}

/// Edits are made on a copy and written back, so the rest of the app stays readable meanwhile.
fn clip(app: &mut App, ui: &mut egui::Ui, id: u64) {
    let Some(mut c) = app.project.clip(id).cloned() else { return };
    let (ti, ci) = app.project.find(id).unwrap();
    let track = &app.project.tracks[ti];
    let media = app.project.media_of(&c).cloned();
    let seen = track.kind == TrackKind::Video;
    let heard = media.as_ref().is_some_and(|m| m.has_audio);
    let moving = media.as_ref().is_some_and(|m| m.kind != MediaKind::Image);
    // What comes next makes room on the main track.
    let next = track.clips.get(ci + 1).filter(|_| !app.project.is_magnetic(ti)).map_or(f64::INFINITY, |n| n.start);
    let t = (app.playhead - c.start).clamp(0.0, c.dur);
    let frame = app.project.frame();
    let mut find_beats = false;
    let mut follow = false;
    let mut quieten = false;
    let mut normalize = false;
    let mut bake = None;
    let crossing = c.transition;
    // Everything below changes the look as it is at this moment.
    let seen_look = c.look_at(t);
    let stored = std::mem::replace(&mut c.look, seen_look.clone());
    let mut plain = false;

    let words = matches!(c.source, Source::Text(_));
    let adjust = c.source == Source::Adjust;
    let mut tabs = vec![];
    if seen {
        tabs.push((Side::Picture, match () {
            _ if words => "Text",
            _ if adjust => "Basic",
            _ => "Video",
        }));
    }
    if heard {
        tabs.push((Side::Sound, if seen { "Audio" } else { "Basic" }));
    }
    if moving {
        tabs.push((Side::Speed, "Speed"));
    }
    if seen {
        tabs.push((Side::Motion, "Animation"));
        tabs.push((Side::Look, "Adjustment"));
    }
    if tabs.is_empty() {
        return; // its file is gone
    }
    let side = if tabs.iter().any(|t| t.0 == app.side) { app.side } else { tabs[0].0 };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for (to, name) in &tabs {
            let color = if *to == side { ACCENT } else { Color32::from_gray(200) };
            if ui.add(egui::Button::new(egui::RichText::new(*name).color(color)).frame(false)).clicked() {
                app.side = *to;
            }
        }
    });
    ui.separator();
    match side {
        Side::Picture => {
            let pages: &[&str] = if media.is_some() { &["Basic", "Remove BG", "Mask"] } else { &["Basic", "Mask"] };
            pills(ui, &mut app.pages[0], pages);
            match pages[app.pages[0]] {
                "Mask" => {
                    look_key(ui, &mut c, t, frame);
                    mask(ui, &mut c.look.mask);
                }
                "Remove BG" => {
                    let l = &mut c.look;
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut l.key_on, "Chroma key");
                        ui.color_edit_button_rgb(&mut l.key_color);
                    });
                    if l.key_on {
                        slider(ui, "Strength", &mut l.key_tolerance, 0.0..=1.0);
                        slider(ui, "Edge", &mut l.key_softness, 0.0..=0.5);
                    }
                }
                _ => {
                    if let Source::Text(x) = &mut c.source {
                        let sung = c.cycle.is_some_and(|x| x.kind.wordy());
                        text(ui, x, sung, app.fonts.get().map_or(&[], |f| f.as_slice()));
                    }
                    if let Source::Fill(f) = &mut c.source {
                        row(ui, "Color", |ui| {
                            ui.color_edit_button_srgba_unmultiplied(&mut f.top);
                            ui.weak("to");
                            ui.color_edit_button_srgba_unmultiplied(&mut f.bottom);
                        });
                    }
                    if let Some(mut e) = c.ease_at(t, frame / 2.0) {
                        let old = e;
                        row(ui, "Keyframe", |ui| {
                            eases(ui, "all eases", &mut e);
                            draw_button(ui, &mut e);
                        });
                        if e != old {
                            c.set_ease(t, e, frame / 2.0);
                        }
                    }
                    let pct = |ui: &mut egui::Ui, name, a: &mut Anim, range, soft, reset| animated(ui, name, a, t, frame, (100.0, "%"), range, soft, reset);
                    if !adjust {
                        section(ui, "Transform", true, |ui| {
                            pct(ui, "Scale", &mut c.scale, 1.0..=2000.0, 1.0..=400.0, 1.0);
                            let open = ui.scope_id().with(("width", id));
                            let mut even = c.wide == Anim::new(1.0) && !ui.data(|d| d.get_temp(open).unwrap_or(false));
                            if !even {
                                pct(ui, "Width", &mut c.wide, 1.0..=2000.0, 1.0..=400.0, 1.0);
                            }
                            row(ui, "Uniform scale", |ui| {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.checkbox(&mut even, "").changed() {
                                        ui.data_mut(|d| d.insert_temp(open, !even));
                                        c.wide = Anim::new(1.0);
                                    }
                                });
                            });
                            position(ui, &mut c, t, frame, (app.project.width as f64, app.project.height as f64));
                            animated(ui, "Rotate", &mut c.rotation, t, frame, (1.0, "°"), -3600.0..=3600.0, -180.0..=180.0, 0.0);
                            ui.horizontal(|ui| {
                                ui.toggle_value(&mut c.look.flip_h, "Mirror");
                                ui.toggle_value(&mut c.look.flip_v, "Flip");
                                if ti > 0 {
                                    follow = ui.button("Motion tracking").on_hover_text("Put it on something in the video first. It then moves along with that, from the playhead on.").clicked();
                                }
                            });
                        });
                    }
                    section(ui, "Blend", true, |ui| {
                        if !adjust {
                            row(ui, "Mode", |ui| {
                                egui::ComboBox::from_id_salt("blend").width(150.0).height(400.0).selected_text(c.look.blend.label()).show_ui(ui, |ui| {
                                    for b in Blend::ALL {
                                        ui.selectable_value(&mut c.look.blend, *b, b.label());
                                    }
                                });
                            });
                        }
                        pct(ui, "Opacity", &mut c.opacity, 0.0..=100.0, 0.0..=100.0, 1.0);
                    });
                    fade(ui, &mut c);
                    if !adjust {
                        section(ui, "Motion blur", c.motion_blur > 0.0, |ui| {
                            let mut on = c.motion_blur > 0.0;
                            if ui.checkbox(&mut on, "Blur it as it moves").on_hover_text("For keyframes, animations and transitions").changed() {
                                c.motion_blur = if on { 0.5 } else { 0.0 };
                            }
                            if on {
                                slider(ui, "Strength", &mut c.motion_blur, 0.05..=2.0);
                            }
                        });
                    }
                    if media.as_ref().is_some_and(|m| m.kind == MediaKind::Video) {
                        section(ui, "Stabilize", false, |ui| {
                            if ui.button("Stabilize").on_hover_text("Makes a copy with the camera shake taken out").clicked() {
                                bake = Some(Bake::Steady);
                            }
                        });
                    }
                    section(ui, "Crop", false, |ui| {
                        look_key(ui, &mut c, t, frame);
                        let l = &mut c.look;
                        for (i, name) in ["Left", "Top", "Right", "Bottom"].into_iter().enumerate() {
                            let most = 0.95 - l.crop[(i + 2) % 4]; // leave something to see
                            slider(ui, name, &mut l.crop[i], 0.0..=most);
                        }
                        slider(ui, "Rounded", &mut l.corner, 0.0..=1.0);
                    });
                }
            }
        }
        Side::Sound => {
            section(ui, "Basic", true, |ui| {
                animated(ui, "Volume", &mut c.volume, t, frame, (100.0, "%"), 0.0..=400.0, 0.0..=400.0, 1.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut c.muted, "Mute");
                    if ui.button(if c.beats.is_empty() { "Auto beat" } else { "Clear beats" }).clicked() {
                        if c.beats.is_empty() {
                            find_beats = true;
                        } else {
                            c.beats.clear();
                        }
                    }
                });
                normalize = ui.button("Normalize loudness").on_hover_text("Makes it as loud as videos usually are").clicked();
                quieten = ui.button("Lower under other audio").on_hover_text("For music: turns it down wherever a clip on another track can be heard").clicked();
            });
            fade(ui, &mut c);
            section(ui, "Voice changer", true, |ui| {
                row(ui, "Voice", |ui| {
                    egui::ComboBox::from_id_salt("voice").selected_text(c.voice.map_or("None", Voice::label)).show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.voice, None, "None");
                        for v in Voice::ALL {
                            ui.selectable_value(&mut c.voice, Some(*v), v.label());
                        }
                    });
                });
                row(ui, "Pitch", |ui| ui.add(DragValue::new(&mut c.pitch).range(-12.0..=12.0).speed(0.1).max_decimals(1).suffix(" steps")));
                ui.checkbox(&mut c.denoise, "Reduce noise");
            });
        }
        Side::Speed => {
            let old = c.speed.base;
            let before = c.speed.clone();
            pills(ui, &mut app.pages[1], &["Standard", "Curve"]);
            if app.pages[1] == 0 {
                animated(ui, "Speed", &mut c.speed, t, frame, (100.0, "%"), 5.0..=10000.0, 10.0..=500.0, 1.0);
                row(ui, "Duration", |ui| ui.label(format!("{:.1}s", c.dur)));
            }
            if app.pages[1] == 0 && c.speed.keys.is_empty() {
                ui.horizontal(|ui| {
                    for s in [0.25, 0.5, 1.0, 1.5, 2.0, 4.0] {
                        if ui.button(format!("{s}×")).clicked() {
                            c.speed.base = s;
                        }
                    }
                });
            }
            let mut curve = None;
            let mut drawn = false;
            if app.pages[1] == 1 {
                ui.horizontal_wrapped(|ui| {
                    if curve_button(ui, "None", &[(0.0, 1.0), (1.0, 1.0)]).clicked() {
                        curve = Some(&[(0.0, 1.0), (1.0, 1.0)][..]);
                    }
                    if curve_button(ui, "Custom", &presets::CUSTOM_SPEED).clicked() {
                        presets::curve_speed(&mut c, &presets::CUSTOM_SPEED, frame);
                        drawn = true;
                    }
                    for (name, points) in presets::SPEED_CURVES {
                        if curve_button(ui, name, points).clicked() {
                            curve = Some(points);
                        }
                    }
                });
                if !c.speed.keys.is_empty() {
                    drawn |= speed_graph(ui, &mut c, t, frame);
                }
            }
            if drawn {
                c.dur = c.dur.min(next - c.start);
            } else if let Some(points) = curve {
                presets::curve_speed(&mut c, points, frame);
                if points.iter().all(|p| p.1 == 1.0) {
                    c.speed = Anim::new(1.0);
                }
                c.dur = c.dur.min(next - c.start);
            } else if c.speed != before {
                let frames = |d: f64| ((d / frame).round() * frame).max(frame);
                if c.speed.keys.is_empty() && before.keys.is_empty() {
                    // The same piece of the file, played in more or less time.
                    let k = old / c.speed.base;
                    c.dur = frames(c.dur * k).min(next - c.start);
                    c.stretch_keys(k);
                } else {
                    c.dur = c.dur.min((app.project.max_dur(&c) / frame).floor() * frame).max(frame);
                }
            }
            if seen {
                ui.add_space(4.0);
                let slowest = c.speed.keys.iter().map(|k| k.v).fold(c.speed.base, f64::min);
                if slowest < 0.95 && ui.button("Smooth slow motion").on_hover_text("Makes a copy with new pictures in between. This takes a while.").clicked() {
                    bake = Some(Bake::Smooth((app.project.fps as f64 / slowest).min(240.0) as u32));
                }
                ui.horizontal(|ui| {
                    if ui.button("Reverse").on_hover_text("Makes a backwards copy of this piece").clicked() {
                        bake = Some(Bake::Reverse);
                    }
                });
            }
        }
        Side::Motion => {
            section(ui, "Transition", true, |ui| transition(ui, &mut c));
            if !adjust {
                let mut g = app.moves.take().unwrap();
                motions(ui, &mut g, &mut c, &mut app.shown_moves, words);
                app.moves = Some(g);
            }
        }
        Side::Look => {
            pills(ui, &mut app.pages[2], &["Basic", "HSL", "Curves", "Color wheels"]);
            look_key(ui, &mut c, t, frame);
            match app.pages[2] {
                1 => hues(ui, &mut c.look),
                2 => curves(ui, &mut c.look.curves),
                3 => wheels(ui, &mut c.look.wheels),
                _ => plain = look(ui, &mut c.look),
            }
        }
    }
    let look = std::mem::replace(&mut c.look, stored);
    if plain {
        c.look_keys.clear();
        c.look = look;
    } else if look != seen_look {
        c.set_look(t, look, frame / 2.0);
    }
    // Changing a transition moves clips, so that is done afterwards.
    let wanted = std::mem::replace(&mut c.transition, crossing);
    if let Some(old) = app.project.clip_mut(id)
        && *old != c
    {
        *old = c;
    }
    if wanted != crossing {
        app.project.set_transition(id, wanted);
    }
    if let Some(what) = bake {
        app.bake(id, what);
    }
    if normalize {
        app.normalize(id, &ui.ctx().clone());
    }
    if quieten {
        app.quieten(id);
    }
    if follow {
        app.follow(id);
    }
    if find_beats {
        app.find_beats(id);
    }
}

fn fade(ui: &mut egui::Ui, c: &mut Clip) {
    section(ui, "Fade", true, |ui| {
        let max = c.dur;
        number(ui, "In", &mut c.fade_in, 0.0..=max, "s");
        number(ui, "Out", &mut c.fade_out, 0.0..=max, "s");
    });
}

/// A button with a little graph of the speed on it.
fn curve_button(ui: &mut egui::Ui, name: &str, points: &[(f64, f64)]) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(84.0, 56.0), egui::Sense::click());
    let edge = if r.hovered() { Color32::from_gray(150) } else { Color32::from_gray(60) };
    let p = ui.painter();
    p.rect(rect, 3.0, Color32::from_gray(20), egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    let graph = egui::Rect::from_min_max(rect.min + vec2(8.0, 8.0), rect.max - vec2(8.0, 20.0));
    let at = |&(u, v): &(f64, f64)| pos2(graph.left() + graph.width() * u as f32, graph.bottom() - graph.height() * ((v / 0.4).ln() / (5.0f64 / 0.4).ln()) as f32);
    p.add(egui::Shape::line(points.iter().map(at).collect(), egui::Stroke::new(1.6, ACCENT)));
    p.text(pos2(rect.center().x, rect.bottom() - 4.0), egui::Align2::CENTER_BOTTOM, name, egui::FontId::proportional(11.5), Color32::from_gray(200));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    r
}

/// The speed along a clip, with points to pull. Says whether it was changed.
fn speed_graph(ui: &mut egui::Ui, c: &mut Clip, t: f64, frame: f64) -> bool {
    const FASTEST: f64 = 10.0;
    let mut points = c.speed_points();
    let (here, mut changed) = ((t / c.dur).clamp(0.0, 1.0), false);
    let close = points.iter().position(|p| (p.0 - here).abs() < 0.02);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let add = ui.add_enabled(close.is_none(), egui::Button::new("Add point")).on_hover_text("Where the playhead is");
        if add.clicked() {
            let i = points.partition_point(|p| p.0 < here);
            points.insert(i, (here, c.speed.at(t)));
            changed = true;
        }
        let inner = close.filter(|i| *i > 0 && i + 1 < points.len());
        if ui.add_enabled(inner.is_some(), egui::Button::new("Delete point")).on_hover_text("The one under the playhead").clicked() {
            points.remove(inner.unwrap());
            changed = true;
        }
        ui.weak(format!("{:.1}s", c.dur));
    });
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 170.0), egui::Sense::click_and_drag());
    let g = rect.shrink2(vec2(12.0, 14.0));
    let at = |&(u, v): &(f64, f64)| pos2(g.left() + g.width() * u as f32, g.center().y - g.height() / 2.0 * v.log(FASTEST).clamp(-1.0, 1.0) as f32);
    let held = ui.scope_id().with("speed point");
    if r.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
    {
        let near = (0..points.len()).min_by(|a, b| at(&points[*a]).distance(p).total_cmp(&at(&points[*b]).distance(p)));
        // Every step starts from how the clip was, or rounding would nibble at it.
        ui.data_mut(|d| match near.filter(|i| at(&points[*i]).distance(p) < 18.0) {
            Some(i) => _ = d.insert_temp(held, (i, points.clone(), c.clone())),
            None => d.remove::<(usize, Vec<(f64, f64)>, Clip)>(held),
        });
    }
    let mut from = c.clone();
    if r.dragged()
        && let Some(p) = r.interact_pointer_pos()
        && let Some((i, old, clip)) = ui.data(|d| d.get_temp::<(usize, Vec<(f64, f64)>, Clip)>(held))
    {
        points = old;
        if i > 0 && i + 1 < points.len() {
            let u = ((p.x - g.left()) / g.width()) as f64;
            points[i].0 = u.clamp(points[i - 1].0 + 0.02, (points[i + 1].0 - 0.02).max(points[i - 1].0 + 0.02));
        }
        let v = FASTEST.powf((((g.center().y - p.y) / (g.height() / 2.0)) as f64).clamp(-1.0, 1.0));
        points[i].1 = if (v - 1.0).abs() < 0.06 { 1.0 } else { (v * 20.0).round().max(2.0) / 20.0 };
        ui.painter().text(at(&points[i]) + vec2(0.0, -9.0), egui::Align2::CENTER_BOTTOM, format!("{:.2}×", points[i].1), egui::FontId::proportional(12.0), Color32::WHITE);
        from = clip;
        changed = true;
    }
    if changed {
        presets::curve_speed(&mut from, &points, frame);
        *c = Clip { look: c.look.clone(), ..from };
    }
    let p = ui.painter_at(rect);
    let back = p.add(egui::Shape::Noop);
    for (v, name) in [(10.0, "10×"), (1.0, "1×"), (0.1, "0.1×")] {
        let y = at(&(0.0, v)).y;
        p.hline(g.x_range(), y, egui::Stroke::new(1.0, Color32::from_gray(50)));
        p.text(pos2(g.left(), y), egui::Align2::LEFT_BOTTOM, name, egui::FontId::proportional(10.0), DIM);
    }
    p.set(back, egui::Shape::rect_filled(rect, 4.0, Color32::from_gray(18)));
    p.vline(g.left() + g.width() * here as f32, g.y_range(), egui::Stroke::new(1.0, Color32::from_gray(200)));
    let line = (0..=90).map(|i| i as f64 / 90.0).map(|u| at(&(u, c.speed.at(u * c.dur).max(0.1)))).collect();
    p.add(egui::Shape::line(line, egui::Stroke::new(2.0, ACCENT)));
    for q in &points {
        p.circle(at(q), 5.5, Color32::WHITE, egui::Stroke::new(1.0, Color32::BLACK));
    }
    changed
}

fn motions(ui: &mut egui::Ui, g: &mut Gallery, c: &mut Clip, shown: &mut u8, words: bool) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        for (i, name) in ["In", "Out", "Loop"].into_iter().enumerate() {
            ui.selectable_value(shown, i as u8, name);
        }
    });
    let max = c.dur;
    if *shown < 2 {
        let out = *shown == 1;
        let m = if out { &mut c.leave } else { &mut c.enter };
        if let Some(m) = m {
            number(ui, "Duration", &mut m.dur, 0.05..=max.max(0.05), "s");
        }
        let kinds = library::motion_kinds(words);
        let now = m.map(|m| m.kind);
        if let Some(i) = g.grid(ui, &format!("motion {out} {words}"), false, || library::motion_tiles(out, words), |i| kinds[i] == now, |_| None) {
            *m = kinds[i].map(|kind| Motion { kind, dur: m.map_or(if kind == MotionKind::Type { 1.5 } else { 0.5 }, |m| m.dur).min(max) });
        }
    } else {
        if let Some(x) = &mut c.cycle {
            number(ui, "Speed", &mut x.speed, 0.1..=5.0, "×");
        }
        let kinds = library::cycle_kinds(words);
        let now = c.cycle.map(|x| x.kind);
        if let Some(i) = g.grid(ui, &format!("cycle {words}"), false, || library::cycle_tiles(words), |i| kinds[i] == now, |_| None) {
            c.cycle = kinds[i].map(|kind| Cycle { kind, speed: c.cycle.map_or(1.0, |x| x.speed) });
        }
    }
}

/// Filter, effects and colours. True when it was all put back.
fn look(ui: &mut egui::Ui, l: &mut Look) -> bool {
    section(ui, "Filter", true, |ui| {
        let mut name = l.filter.as_ref().map(|f| f.name.clone());
        let now = name.clone().unwrap_or("None".into());
        row(ui, "Filter", |ui| {
            egui::ComboBox::from_id_salt("filter").selected_text(now).show_ui(ui, |ui| {
                ui.selectable_value(&mut name, None, "None");
                for (n, _) in presets::FILTERS {
                    ui.selectable_value(&mut name, Some(n.to_string()), n);
                }
            });
        });
        l.filter = name.map(|name| Filter { name, amount: l.filter.as_ref().map_or(0.8, |f| f.amount) });
        if let Some(f) = &mut l.filter {
            slider(ui, "Strength", &mut f.amount, 0.0..=1.0);
        }
    });
    section(ui, "LUT", l.lut.is_some(), |ui| {
        ui.horizontal(|ui| {
            if ui.button("Import…").on_hover_text("A color table, in a .cube file").clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("Color table", &["cube"]).pick_file()
            {
                match crate::lut::load(&path) {
                    Ok(_) => l.lut = Some(Lut { path, amount: 1.0 }),
                    Err(e) => _ = rfd::MessageDialog::new().set_title("Offcut").set_description(e).show(),
                }
            }
            if let Some(name) = l.lut.as_ref().and_then(|l| l.path.file_stem()).map(|n| n.to_string_lossy().into_owned()) {
                ui.label(name);
                if ui.small_button("Remove").clicked() {
                    l.lut = None;
                }
            }
        });
        if let Some(t) = &mut l.lut {
            slider(ui, "Strength", &mut t.amount, 0.0..=1.0);
        }
    });
    section(ui, "Effects", true, |ui| {
        if l.effects.is_empty() {
            ui.weak("Pick some in Effects, top left.");
        }
        let mut gone = None;
        for (i, e) in l.effects.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    ui.label(e.kind.label());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Remove").clicked() {
                            gone = Some(i);
                        }
                    });
                });
                slider(ui, "Strength", &mut e.amount, 0.0..=1.0);
                slider(ui, "Speed", &mut e.speed, 0.0..=3.0);
            });
        }
        if let Some(i) = gone {
            l.effects.remove(i);
        }
    });
    section(ui, "Color", true, |ui| {
        slider(ui, "Temp", &mut l.temperature, -1.0..=1.0);
        slider(ui, "Tint", &mut l.tint, -1.0..=1.0);
        slider(ui, "Hue", &mut l.hue, -1.0..=1.0);
        slider(ui, "Saturation", &mut l.saturation, -1.0..=1.0);
    });
    section(ui, "Lightness", true, |ui| {
        slider(ui, "Brightness", &mut l.brightness, -1.0..=1.0);
        slider(ui, "Contrast", &mut l.contrast, -1.0..=1.0);
        slider(ui, "Highlight", &mut l.highlights, -1.0..=1.0);
        slider(ui, "Shadow", &mut l.shadows, -1.0..=1.0);
    });
    section(ui, "Texture", true, |ui| {
        slider(ui, "Sharpen", &mut l.sharpen, 0.0..=1.0);
        slider(ui, "Fade", &mut l.fade, 0.0..=1.0);
        slider(ui, "Vignette", &mut l.vignette, 0.0..=1.0);
        slider(ui, "Grain", &mut l.grain, 0.0..=1.0);
        slider(ui, "Blur", &mut l.blur, 0.0..=1.0);
        slider(ui, "RGB split", &mut l.rgb_split, 0.0..=1.0);
    });
    ui.add_space(4.0);
    let reset = ui.button("Reset").clicked();
    if reset {
        // The shape and place of the picture are not part of its look.
        *l = Look {
            corner: l.corner,
            crop: l.crop,
            flip_h: l.flip_h,
            flip_v: l.flip_v,
            mask: l.mask,
            blend: l.blend,
            key_on: l.key_on,
            key_color: l.key_color,
            key_tolerance: l.key_tolerance,
            key_softness: l.key_softness,
            ..Default::default()
        };
    }
    reset
}

/// One range of colors at a time.
fn hues(ui: &mut egui::Ui, l: &mut Look) {
    let id = ui.scope_id().with("hue");
    let mut now = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, name) in HUES.iter().enumerate() {
            let (rect, r) = ui.allocate_exact_size(vec2(24.0, 24.0), egui::Sense::click());
            let [cr, cg, cb] = [[230, 60, 60], [240, 140, 40], [235, 215, 60], [80, 200, 80], [60, 200, 200], [70, 100, 240], [150, 80, 230], [235, 80, 180]][i];
            ui.painter().circle_filled(rect.center(), 8.0, Color32::from_rgb(cr, cg, cb));
            if i == now {
                ui.painter().circle_stroke(rect.center(), 11.0, egui::Stroke::new(1.5, Color32::WHITE));
            }
            // Changed ones have a dot.
            if l.hsl[i] != [0.0; 3] {
                ui.painter().circle_filled(rect.center(), 2.5, Color32::WHITE);
            }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, i == now, *name));
            if r.on_hover_text(*name).clicked() {
                now = i;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, now));
    for (v, name) in l.hsl[now].iter_mut().zip(["Hue", "Saturation", "Brightness"]) {
        slider(ui, name, v, -1.0..=1.0);
    }
}

/// What to add to the dark, middle and bright parts.
fn wheels(ui: &mut egui::Ui, all: &mut [[f32; 3]; 3]) {
    ui.add_space(4.0);
    for (w, name) in all.iter_mut().zip(["Shadows", "Midtones", "Highlights"]) {
        ui.horizontal(|ui| {
            let (rect, r) = ui.allocate_exact_size(vec2(108.0, 108.0), egui::Sense::click_and_drag());
            let (mid, far) = (rect.center(), 48.0);
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(mid, Color32::from_gray(70));
            const N: u32 = 48;
            for i in 0..=N {
                let a = i as f32 / N as f32 * std::f32::consts::TAU;
                let [cr, cg, cb] = crate::render::wheel_color(a.cos(), a.sin()).map(|v| ((v * 0.6 + 0.45).clamp(0.0, 1.0) * 255.0) as u8);
                mesh.colored_vertex(mid + vec2(a.cos(), -a.sin()) * far, Color32::from_rgb(cr, cg, cb));
                if i > 0 {
                    mesh.add_triangle(0, i, i + 1);
                }
            }
            ui.painter().add(mesh);
            if r.dragged()
                && let Some(p) = r.interact_pointer_pos()
            {
                let d = (p - mid) / far;
                let d = if d.length() > 1.0 { d.normalized() } else { d };
                (w[0], w[1]) = if d.length() < 0.06 { (0.0, 0.0) } else { (d.x, -d.y) };
            }
            let dot = mid + vec2(w[0], -w[1]) * far;
            ui.painter().circle(dot, 5.0, Color32::WHITE, egui::Stroke::new(1.0, Color32::BLACK));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, name));
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.strong(name);
                    if ui.small_button("Reset").clicked() || r.double_clicked() {
                        *w = [0.0; 3];
                    }
                });
                ui.add_space(6.0);
                ui.spacing_mut().slider_width = (ui.available_width() - 60.0).max(50.0);
                ui.weak("Brightness");
                ui.add(Slider::new(&mut w[2], -1.0..=1.0).custom_formatter(|v, _| format!("{:.0}", v * 100.0)).custom_parser(|s| s.parse::<f64>().ok().map(|v| v / 100.0)));
            });
        });
        ui.add_space(6.0);
    }
}

/// Five points to pull up and down, from the darkest parts on the left to the brightest on the right.
fn curves(ui: &mut egui::Ui, all: &mut [[f32; 5]; 4]) {
    let id = ui.scope_id().with("curve");
    let mut now = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0);
    ui.horizontal(|ui| {
        for (i, name) in ["All", "Red", "Green", "Blue"].into_iter().enumerate() {
            ui.selectable_value(&mut now, i, name);
        }
        if ui.small_button("Reset").clicked() {
            all[now] = [0.0; 5];
        }
    });
    ui.data_mut(|d| d.insert_temp(id, now));
    let color = [Color32::from_gray(230), Color32::from_rgb(235, 80, 80), Color32::from_rgb(90, 210, 100), Color32::from_rgb(90, 130, 250)][now];
    let points = &mut all[now];
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width().min(240.0), 170.0), egui::Sense::click_and_drag());
    let g = rect.shrink(10.0);
    let x = |i: usize| g.left() + g.width() * i as f32 / 4.0;
    let y = |v: f32| g.bottom() - g.height() * v;
    let held = id.with("held");
    if r.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
    {
        let i = ((p.x - g.left()) / g.width() * 4.0).round().clamp(0.0, 4.0) as usize;
        ui.data_mut(|d| d.insert_temp(held, i));
    }
    if r.dragged()
        && let Some(p) = r.interact_pointer_pos()
        && let Some(i) = ui.data(|d| d.get_temp::<usize>(held))
    {
        let v = ((g.bottom() - p.y) / g.height()).clamp(0.0, 1.0) - i as f32 / 4.0;
        points[i] = if v.abs() < 0.015 { 0.0 } else { v };
    }
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, Color32::from_gray(18));
    for i in 0..5 {
        p.vline(x(i), g.y_range(), egui::Stroke::new(1.0, Color32::from_gray(40)));
        p.hline(g.x_range(), y(i as f32 / 4.0), egui::Stroke::new(1.0, Color32::from_gray(40)));
    }
    let line = (0..=60).map(|k| k as f32 / 60.0).map(|u| pos2(g.left() + g.width() * u, y(curve_at(points, u).clamp(0.0, 1.0)))).collect();
    p.add(egui::Shape::line(line, egui::Stroke::new(2.0, color)));
    for (i, v) in points.iter().enumerate() {
        p.circle(pos2(x(i), y(i as f32 / 4.0 + v)), 5.0, color, egui::Stroke::new(1.0, Color32::BLACK));
    }
}

/// The same line as in the shader.
fn curve_at(p: &[f32; 5], v: f32) -> f32 {
    let x = v * 4.0;
    let i = (x as usize).min(3);
    let f = x - i as f32;
    let (a, b) = (p[i], p[i + 1]);
    let from = (b - p[i.saturating_sub(1)]) * if i == 0 { 1.0 } else { 0.5 };
    let to = (p[(i + 2).min(4)] - a) * if i == 3 { 1.0 } else { 0.5 };
    v + ((2.0 * f - 3.0) * f * f + 1.0) * a + ((f - 2.0) * f + 1.0) * f * from + (3.0 - 2.0 * f) * f * f * b + (f - 1.0) * f * f * to
}

/// The diamond for everything about the look at once.
fn look_key(ui: &mut egui::Ui, c: &mut Clip, t: f64, frame: f64) {
    let tol = frame / 2.0;
    row(ui, "Keyframe", |ui| {
        let here = c.look_keys.iter().position(|k| (k.t - t).abs() < tol);
        if diamond(ui, here.is_some(), !c.look_keys.is_empty()).clicked() {
            match here {
                Some(_) => c.remove_look_key(t, tol),
                None => c.put_look_key(t, c.look.clone(), tol),
            }
        }
        let fresh = c.look_keys.is_empty();
        match c.look_keys.iter_mut().find(|k| (k.t - t).abs() < tol) {
            Some(k) => {
                eases(ui, "look ease", &mut k.ease);
                draw_button(ui, &mut k.ease);
            }
            None if fresh => _ = ui.weak("For looks, crop and masks"),
            None => {}
        }
    });
}

fn section(ui: &mut egui::Ui, name: &str, open: bool, body: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(egui::RichText::new(name).strong()).default_open(open).show(ui, body);
}

/// A label on the left and something to change on the right.
fn row<R>(ui: &mut egui::Ui, name: &str, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(88.0, 22.0), egui::Sense::hover());
        ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(13.0), ui.visuals().text_color());
        body(ui)
    })
    .inner
}

/// Double-click the label side of a slider to put it back to zero.
fn slider(ui: &mut egui::Ui, name: &str, v: &mut f32, range: RangeInclusive<f32>) {
    row(ui, name, |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(60.0);
        let r = ui.add(Slider::new(v, range).custom_formatter(|v, _| format!("{:.0}", v * 100.0)).custom_parser(|s| s.parse::<f64>().ok().map(|v| v / 100.0)));
        if r.double_clicked() {
            *v = 0.0;
        }
    });
}

fn number(ui: &mut egui::Ui, name: &str, v: &mut f64, range: RangeInclusive<f64>, unit: &str) {
    row(ui, name, |ui| ui.add(DragValue::new(v).range(range).speed(0.02).max_decimals(2).suffix(unit)));
}

/// A value with a diamond that turns it into an animation. `unit` is what it is shown in, and how many of those make 1.
#[allow(clippy::too_many_arguments)]
fn animated(ui: &mut egui::Ui, name: &str, a: &mut Anim, t: f64, frame: f64, unit: (f64, &str), range: RangeInclusive<f64>, soft: RangeInclusive<f64>, reset: f64) {
    let tol = frame / 2.0;
    row(ui, name, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let here = a.key_near(t, tol);
            let r = diamond(ui, here.is_some(), !a.keys.is_empty());
            if r.clicked() {
                match here {
                    Some(_) => a.remove_key(t, tol),
                    None => a.put_key(t, a.at(t), tol),
                }
            }
            r.context_menu(|ui| {
                if let Some(k) = a.key_near(t, tol).and_then(|i| a.keys.get_mut(i)) {
                    for e in Ease::ALL {
                        ui.selectable_value(&mut k.ease, e, ease_name(e));
                    }
                } else if ui.button("Reset").clicked() {
                    a.set(t, reset, tol);
                }
            });
            let old = a.at(t) * unit.0;
            let mut v = old;
            ui.add_sized([62.0, 20.0], DragValue::new(&mut v).range(range).speed(if unit.0 == 100.0 { 0.5 } else { 1.0 }).max_decimals(1).suffix(unit.1));
            ui.spacing_mut().slider_width = (ui.available_width() - 6.0).max(40.0);
            ui.add(Slider::new(&mut v, soft).show_value(false).clamping(egui::SliderClamping::Edits));
            if v != old {
                a.set(t, v / unit.0, tol);
            }
        });
    });
}

/// Where it is, in pixels from the middle, with up being more.
fn position(ui: &mut egui::Ui, c: &mut Clip, t: f64, frame: f64, size: (f64, f64)) {
    let tol = frame / 2.0;
    row(ui, "Position", |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let here = c.x.key_near(t, tol).is_some() && c.y.key_near(t, tol).is_some();
            if diamond(ui, here, !c.x.keys.is_empty() || !c.y.keys.is_empty()).clicked() {
                for a in [&mut c.x, &mut c.y] {
                    if here { a.remove_key(t, tol) } else { a.put_key(t, a.at(t), tol) }
                }
            }
            let mut y = 0.0 - c.y.at(t) * size.1;
            if ui.add_sized([76.0, 20.0], DragValue::new(&mut y).prefix("Y  ").max_decimals(0)).changed() {
                c.y.set(t, -y / size.1, tol);
            }
            let mut x = c.x.at(t) * size.0;
            if ui.add_sized([76.0, 20.0], DragValue::new(&mut x).prefix("X  ").max_decimals(0)).changed() {
                c.x.set(t, x / size.0, tol);
            }
        });
    });
}

/// A row of pages, one of which is open.
fn pills(ui: &mut egui::Ui, now: &mut usize, names: &[&str]) {
    *now = (*now).min(names.len() - 1);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 5.0, Color32::from_rgb(36, 36, 40));
    let w = rect.width() / names.len() as f32;
    for (i, name) in names.iter().enumerate() {
        let one = egui::Rect::from_min_size(rect.min + vec2(w * i as f32, 0.0), vec2(w, rect.height())).shrink(2.0);
        let r = ui.interact(one, ui.scope_id().with(("pill", *name)), egui::Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, i == *now, *name));
        if i == *now {
            ui.painter().rect_filled(one, 4.0, Color32::from_rgb(66, 66, 72));
        }
        let color = if i == *now || r.hovered() { Color32::WHITE } else { DIM };
        ui.painter().text(one.center(), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(12.5), color);
        if r.clicked() {
            *now = i;
        }
    }
    ui.add_space(4.0);
}

/// Two handles to pull, for how a move speeds up and slows down.
fn graph(ui: &mut egui::Ui, h: &mut [f32; 4]) {
    let (rect, r) = ui.allocate_exact_size(vec2(200.0, 200.0), egui::Sense::click_and_drag());
    let inner = rect.shrink2(vec2(20.0, 46.0));
    let at = |x: f32, y: f32| pos2(inner.left() + inner.width() * x, inner.bottom() - inner.height() * y);
    let held = ui.scope_id().with("handle");
    if r.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
    {
        let second = p.distance(at(h[2], h[3])) < p.distance(at(h[0], h[1]));
        ui.data_mut(|d| d.insert_temp(held, second as usize * 2));
    }
    if r.dragged()
        && let Some(p) = r.interact_pointer_pos()
    {
        let i = ui.data(|d| d.get_temp::<usize>(held)).unwrap_or(0);
        h[i] = ((p.x - inner.left()) / inner.width()).clamp(0.0, 1.0);
        h[i + 1] = ((inner.bottom() - p.y) / inner.height()).clamp(-0.4, 1.4);
    }
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, Color32::from_gray(18));
    p.rect_stroke(inner, 0.0, egui::Stroke::new(1.0, Color32::from_gray(55)), egui::StrokeKind::Inside);
    let curve = Ease::Curve(*h);
    let line = (0..=48).map(|i| i as f32 / 48.0).map(|u| at(u, curve.apply(u as f64) as f32)).collect();
    p.add(egui::Shape::line(line, egui::Stroke::new(2.0, ACCENT)));
    for (from, to) in [(at(0.0, 0.0), at(h[0], h[1])), (at(1.0, 1.0), at(h[2], h[3]))] {
        p.line_segment([from, to], egui::Stroke::new(1.0, Color32::from_gray(150)));
        p.circle_filled(to, 6.0, Color32::WHITE);
    }
}

fn eases(ui: &mut egui::Ui, id: &str, ease: &mut Ease) {
    egui::ComboBox::from_id_salt(id).width(64.0).height(320.0).selected_text(ease_name(*ease)).show_ui(ui, |ui| {
        for e in Ease::ALL {
            ui.selectable_value(ease, e, ease_name(e));
        }
        let drawn = if let Ease::Curve(_) = ease { *ease } else { Ease::Curve([0.7, 0.0, 0.3, 1.0]) };
        ui.selectable_value(ease, drawn, ease_name(drawn));
    });
}

/// Opens the curve to draw on.
fn draw_button(ui: &mut egui::Ui, ease: &mut Ease) {
    if let Ease::Curve(h) = ease {
        let stays = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        egui::containers::menu::MenuButton::new("Graph").config(stays).ui(ui, |ui| graph(ui, h));
    }
}

pub fn ease_name(e: Ease) -> &'static str {
    match e {
        Ease::Linear => "Even",
        Ease::Smooth => "Smooth",
        Ease::In => "Slow start",
        Ease::Out => "Slow end",
        Ease::Hold => "Jump",
        Ease::Back => "Overshoot",
        Ease::Bounce => "Bounce",
        Ease::Spring => "Spring",
        Ease::Curve(_) => "Custom",
    }
}

fn diamond(ui: &mut egui::Ui, on: bool, animated: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::click());
    let c = rect.center();
    let d = 5.0;
    let pts = vec![pos2(c.x - d, c.y), pos2(c.x, c.y - d), pos2(c.x + d, c.y), pos2(c.x, c.y + d)];
    let line = if animated || r.hovered() { ACCENT } else { Color32::from_gray(110) };
    let fill = if on { ACCENT } else { Color32::TRANSPARENT };
    ui.painter().add(egui::Shape::convex_polygon(pts, fill, egui::Stroke::new(1.3, line)));
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, "Keyframe"));
    r.on_hover_text(if on { "Remove keyframe" } else { "Add keyframe here" })
}

fn transition(ui: &mut egui::Ui, c: &mut Clip) {
    let max = c.dur;
    let mut kind = c.transition.map(|t| t.kind);
    row(ui, "Transition", |ui| {
        egui::ComboBox::from_id_salt("transition").selected_text(kind.map_or("None", TransitionKind::label)).show_ui(ui, |ui| {
            ui.selectable_value(&mut kind, None, "None");
            for k in TransitionKind::ALL {
                ui.selectable_value(&mut kind, Some(*k), k.label());
            }
        });
    });
    c.transition = kind.map(|kind| Transition { kind, ..c.transition.unwrap_or(Transition::new(kind, 0.6)) });
    if let Some(t) = &mut c.transition {
        number(ui, "Duration", &mut t.dur, 0.05..=max.max(0.05), "s");
    }
}

fn mask(ui: &mut egui::Ui, m: &mut Option<Mask>) {
    const SHAPES: [(MaskShape, &str); 6] = [
        (MaskShape::Half, "Split"),
        (MaskShape::Strip, "Filmstrip"),
        (MaskShape::Circle, "Circle"),
        (MaskShape::Box, "Rectangle"),
        (MaskShape::Star, "Stars"),
        (MaskShape::Heart, "Heart"),
    ];
    let mut shape = m.map(|m| m.shape);
    row(ui, "Shape", |ui| {
        let now = SHAPES.iter().find(|s| Some(s.0) == shape).map_or("None", |s| s.1);
        egui::ComboBox::from_id_salt("mask").selected_text(now).show_ui(ui, |ui| {
            ui.selectable_value(&mut shape, None, "None");
            for (s, name) in SHAPES {
                ui.selectable_value(&mut shape, Some(s), name);
            }
        });
    });
    let fresh = Mask { shape: MaskShape::Circle, x: 0.0, y: 0.0, w: 0.5, h: 0.5, turn: 0.0, feather: 0.0, invert: false };
    *m = shape.map(|shape| Mask { shape, ..m.unwrap_or(fresh) });
    if let Some(m) = m {
        slider(ui, "X", &mut m.x, -0.5..=0.5);
        slider(ui, "Y", &mut m.y, -0.5..=0.5);
        if !matches!(m.shape, MaskShape::Half | MaskShape::Strip) {
            slider(ui, "Width", &mut m.w, 0.01..=1.5);
        }
        if m.shape != MaskShape::Half {
            slider(ui, "Height", &mut m.h, 0.01..=1.5);
        }
        row(ui, "Rotate", |ui| ui.add(DragValue::new(&mut m.turn).range(-360.0..=360.0).suffix("°")));
        slider(ui, "Feather", &mut m.feather, 0.0..=1.0);
        row(ui, "Invert", |ui| ui.checkbox(&mut m.invert, ""));
    }
}

fn text(ui: &mut egui::Ui, x: &mut Text, sung: bool, fonts: &[(String, String)]) {
    ui.add(egui::TextEdit::multiline(&mut x.content).desired_rows(2).desired_width(f32::INFINITY));
    row(ui, "Font", |ui| {
        let now = fonts.iter().find(|f| f.1 == x.font).map_or("Default", |f| f.0.as_str());
        egui::ComboBox::from_id_salt("font").width(150.0).selected_text(now).show_ui(ui, |ui| {
            for (name, file) in fonts {
                ui.selectable_value(&mut x.font, file.clone(), name);
            }
        });
    });
    row(ui, "Size", |ui| ui.add(DragValue::new(&mut x.size).range(8.0..=800.0)));
    row(ui, "Style", |ui| {
        use egui::RichText;
        ui.toggle_value(&mut x.bold, RichText::new("B").strong()).on_hover_text("Bold");
        ui.toggle_value(&mut x.italic, RichText::new("I").italics()).on_hover_text("Italic");
        ui.toggle_value(&mut x.underline, RichText::new("U").underline()).on_hover_text("Underline");
        ui.separator();
        // Every first letter, or all or none of them.
        if ui.button("TT").on_hover_text("Uppercase").clicked() {
            x.content = x.content.to_uppercase();
        }
        if ui.button("Tt").on_hover_text("Title case").clicked() {
            let mut first = true;
            x.content = x.content.chars().flat_map(|c| {
                let up = std::mem::replace(&mut first, c.is_whitespace()) && !c.is_whitespace();
                if up { c.to_uppercase().collect::<Vec<_>>() } else { c.to_lowercase().collect() }
            }).collect();
        }
        if ui.button("tt").on_hover_text("Lowercase").clicked() {
            x.content = x.content.to_lowercase();
        }
    });
    if sung {
        row(ui, "Highlight", |ui| ui.color_edit_button_srgba_unmultiplied(&mut x.lit_color));
    }
    row(ui, "Color", |ui| {
        ui.color_edit_button_srgba_unmultiplied(&mut x.color);
        let mut two = x.color2.is_some();
        ui.checkbox(&mut two, "Shade");
        x.color2 = two.then(|| x.color2.unwrap_or([255, 120, 60, 255]));
        if let Some(c) = &mut x.color2 {
            ui.color_edit_button_srgba_unmultiplied(c);
        }
    });
    row(ui, "Align", |ui| {
        for (v, name) in [(-1, "Left"), (0, "Middle"), (1, "Right")] {
            ui.selectable_value(&mut x.align, v, name);
        }
    });
    row(ui, "Letters", |ui| ui.add(DragValue::new(&mut x.spacing).range(-20.0..=100.0).speed(0.2).suffix(" apart")));
    row(ui, "Lines", |ui| ui.add(DragValue::new(&mut x.leading).range(-0.5..=2.0).speed(0.01).suffix(" apart")));
    slider(ui, "Curve", &mut x.bend, -1.0..=1.0);
    row(ui, "Outline", |ui| {
        ui.add(DragValue::new(&mut x.outline).range(0.0..=40.0).speed(0.2));
        ui.color_edit_button_srgba_unmultiplied(&mut x.outline_color);
    });
    row(ui, "Shadow", |ui| ui.checkbox(&mut x.shadow, ""));
    row(ui, "Glow", |ui| {
        ui.add(DragValue::new(&mut x.glow).range(0.0..=1.0).speed(0.01));
        ui.color_edit_button_srgba_unmultiplied(&mut x.glow_color);
    });
    row(ui, "Box", |ui| {
        let mut on = x.back.is_some();
        ui.checkbox(&mut on, "");
        x.back = on.then(|| x.back.unwrap_or([0, 0, 0, 190]));
        if let Some(c) = &mut x.back {
            ui.color_edit_button_srgba_unmultiplied(c);
            ui.add(DragValue::new(&mut x.back_round).range(0.0..=1.0).speed(0.01).suffix(" round"));
        }
    });
    ui.add_space(4.0);
}

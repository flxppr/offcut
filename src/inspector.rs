//! The panel on the right: everything about the selected clip.
use crate::app::{ACCENT, App};
use crate::bake::Bake;
use crate::model::*;
use eframe::egui::{self, Color32, DragValue, Slider, pos2, vec2};
use std::ops::RangeInclusive;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space(4.0);
        let Some(&id) = app.selection.first() else {
            help(ui);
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

fn help(ui: &mut egui::Ui) {
    ui.strong("Shortcuts");
    ui.add_space(4.0);
    let keys = [
        ("Space", "Play or pause"),
        ("S", "Split"),
        ("Q / W", "Trim start / end to playhead"),
        ("Delete", "Delete"),
        ("Shift Delete", "Delete and close the gap"),
        ("← →", "One frame (Shift: ten)"),
        ("Ctrl Z / Y", "Undo / redo"),
        ("Ctrl C / V / D", "Copy / paste / duplicate"),
        ("Ctrl wheel", "Zoom the timeline"),
        ("Alt drag", "Move without snapping"),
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
    let next = track.clips.get(ci + 1).map_or(f64::INFINITY, |n| n.start);
    let t = (app.playhead - c.start).clamp(0.0, c.dur);
    let frame = app.project.frame();
    let mut find_beats = false;
    let mut bake = None;

    let name = match (&c.source, &media) {
        (Source::Text(_), _) => "Text".into(),
        (_, Some(m)) => m.name(),
        _ => String::new(),
    };
    ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate());
    ui.add_space(4.0);

    if let Source::Text(x) = &mut c.source {
        text(ui, x, app.fonts.get().map_or(&[], |f| f.as_slice()));
    }
    if seen {
        section(ui, "Position", true, |ui| {
            let pct = |ui: &mut egui::Ui, name, a: &mut Anim, range, reset| animated(ui, name, a, t, frame, 100.0, "%", range, reset);
            pct(ui, "X", &mut c.x, -300.0..=300.0, 0.0);
            pct(ui, "Y", &mut c.y, -300.0..=300.0, 0.0);
            pct(ui, "Size", &mut c.scale, 1.0..=2000.0, 1.0);
            pct(ui, "Opacity", &mut c.opacity, 0.0..=100.0, 1.0);
            animated(ui, "Turn", &mut c.rotation, t, frame, 1.0, "°", -3600.0..=3600.0, 0.0);
            ui.horizontal(|ui| {
                ui.toggle_value(&mut c.look.flip_h, "Flip sideways");
                ui.toggle_value(&mut c.look.flip_v, "Flip over");
            });
        });
    }
    if moving {
        section(ui, "Speed", true, |ui| {
            let old = c.speed.base;
            let before = c.speed.clone();
            animated(ui, "Speed", &mut c.speed, t, frame, 100.0, "%", 5.0..=10000.0, 1.0);
            if c.speed.keys.is_empty() {
                ui.horizontal(|ui| {
                    for s in [0.5, 1.0, 2.0] {
                        if ui.button(format!("{s}×")).clicked() {
                            c.speed.base = s;
                        }
                    }
                });
            }
            if c.speed != before {
                let frames = |d: f64| ((d / frame).round() * frame).max(frame);
                if c.speed.keys.is_empty() && before.keys.is_empty() {
                    // The same piece of the file, played in more or less time.
                    let k = old / c.speed.base;
                    c.dur = frames(c.dur * k).min(next - c.start);
                    for a in c.anims_mut().into_iter().skip(1) {
                        a.keys.iter_mut().for_each(|key| key.t *= k);
                    }
                } else {
                    c.dur = c.dur.min((app.project.max_dur(&c) / frame).floor() * frame).max(frame);
                }
            }
            if seen {
                ui.horizontal(|ui| {
                    if ui.button("Reverse").on_hover_text("Makes a backwards copy of this piece").clicked() {
                        bake = Some(Bake::Reverse);
                    }
                    if ui.button("Stabilize").on_hover_text("Makes a copy with the camera shake taken out").clicked() {
                        bake = Some(Bake::Steady);
                    }
                });
            }
        });
    }
    if heard {
        section(ui, "Sound", true, |ui| {
            animated(ui, "Volume", &mut c.volume, t, frame, 100.0, "%", 0.0..=400.0, 1.0);
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.muted, "Mute");
                if ui.button(if c.beats.is_empty() { "Mark beats" } else { "Clear beats" }).clicked() {
                    if c.beats.is_empty() {
                        find_beats = true;
                    } else {
                        c.beats.clear();
                    }
                }
            });
        });
    }
    section(ui, "Fade", true, |ui| {
        let max = c.dur;
        number(ui, "In", &mut c.fade_in, 0.0..=max, "s");
        number(ui, "Out", &mut c.fade_out, 0.0..=max, "s");
    });
    if seen {
        section(ui, "Transition from the clip before", false, |ui| transition(ui, &mut c));
        let l = &mut c.look;
        section(ui, "Colour", false, |ui| {
            slider(ui, "Brightness", &mut l.brightness, -1.0..=1.0);
            slider(ui, "Contrast", &mut l.contrast, -1.0..=1.0);
            slider(ui, "Saturation", &mut l.saturation, -1.0..=1.0);
            slider(ui, "Warmth", &mut l.temperature, -1.0..=1.0);
        });
        section(ui, "Effects", false, |ui| {
            slider(ui, "Blur", &mut l.blur, 0.0..=1.0);
            slider(ui, "Vignette", &mut l.vignette, 0.0..=1.0);
            slider(ui, "Grain", &mut l.grain, 0.0..=1.0);
            slider(ui, "Colour split", &mut l.rgb_split, 0.0..=1.0);
            row(ui, "Blend", |ui| {
                egui::ComboBox::from_id_salt("blend").selected_text(format!("{:?}", l.blend)).show_ui(ui, |ui| {
                    for b in Blend::ALL {
                        ui.selectable_value(&mut l.blend, b, format!("{b:?}"));
                    }
                });
            });
        });
        section(ui, "Crop", false, |ui| {
            for (i, name) in ["Left", "Top", "Right", "Bottom"].into_iter().enumerate() {
                let most = 0.95 - l.crop[(i + 2) % 4]; // leave something to see
                slider(ui, name, &mut l.crop[i], 0.0..=most);
            }
            slider(ui, "Round corners", &mut l.corner, 0.0..=1.0);
        });
        section(ui, "Mask", false, |ui| mask(ui, &mut l.mask));
        section(ui, "Green screen", false, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut l.key_on, "Remove this colour");
                ui.color_edit_button_rgb(&mut l.key_color);
            });
            if l.key_on {
                slider(ui, "How much", &mut l.key_tolerance, 0.0..=1.0);
                slider(ui, "Soft edge", &mut l.key_softness, 0.0..=0.5);
            }
        });
    }
    if let Some(old) = app.project.clip_mut(id)
        && *old != c
    {
        *old = c;
    }
    if let Some(what) = bake {
        app.bake(id, what);
    }
    if find_beats {
        app.find_beats(id);
    }
}

fn section(ui: &mut egui::Ui, name: &str, open: bool, body: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(egui::RichText::new(name).strong()).default_open(open).show(ui, body);
}

/// A label on the left and something to change on the right.
fn row<R>(ui: &mut egui::Ui, name: &str, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(88.0, 18.0), egui::Sense::hover());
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

/// A value with a diamond that turns it into an animation.
#[allow(clippy::too_many_arguments)]
fn animated(ui: &mut egui::Ui, name: &str, a: &mut Anim, t: f64, frame: f64, scale: f64, unit: &str, range: RangeInclusive<f64>, reset: f64) {
    let tol = frame / 2.0;
    row(ui, name, |ui| {
        let mut v = a.at(t) * scale;
        let drag = DragValue::new(&mut v).range(range).speed(if scale == 100.0 { 0.5 } else { 1.0 }).max_decimals(1).suffix(unit);
        if ui.add_sized([72.0, 18.0], drag).changed() {
            a.set(t, v / scale, tol);
        }
        let here = a.key_near(t, tol);
        if diamond(ui, here.is_some(), !a.keys.is_empty()).clicked() {
            match here {
                Some(i) => {
                    // Taking the last key away must not make the picture jump.
                    let gone = a.keys.remove(i);
                    if a.keys.is_empty() {
                        a.base = gone.v;
                    }
                }
                None => a.put_key(t, a.at(t), tol),
            }
        }
        if let Some(k) = a.key_near(t, tol).and_then(|i| a.keys.get_mut(i)) {
            egui::ComboBox::from_id_salt(name).width(64.0).selected_text(ease_name(k.ease)).show_ui(ui, |ui| {
                for e in Ease::ALL {
                    ui.selectable_value(&mut k.ease, e, ease_name(e));
                }
            });
        } else if a.keys.is_empty() && a.base != reset && ui.small_button("Reset").clicked() {
            a.base = reset;
        }
    });
}

fn ease_name(e: Ease) -> &'static str {
    match e {
        Ease::Linear => "Even",
        Ease::Smooth => "Smooth",
        Ease::In => "Slow start",
        Ease::Out => "Slow end",
        Ease::Hold => "Jump",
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
    let name = |k: Option<TransitionKind>| TransitionKind::ALL.iter().find(|x| Some(x.0) == k).map_or("None", |x| x.1);
    row(ui, "Kind", |ui| {
        egui::ComboBox::from_id_salt("transition").selected_text(name(kind)).show_ui(ui, |ui| {
            ui.selectable_value(&mut kind, None, "None");
            for (k, n) in TransitionKind::ALL {
                ui.selectable_value(&mut kind, Some(k), n);
            }
        });
    });
    c.transition = kind.map(|kind| Transition { kind, dur: c.transition.map_or(0.5, |t| t.dur) });
    if let Some(t) = &mut c.transition {
        number(ui, "Lasts", &mut t.dur, 0.05..=max.max(0.05), "s");
    }
}

fn mask(ui: &mut egui::Ui, m: &mut Option<Mask>) {
    const SHAPES: [(MaskShape, &str); 3] = [(MaskShape::Circle, "Oval"), (MaskShape::Box, "Box"), (MaskShape::Half, "Half")];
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
        if m.shape != MaskShape::Half {
            slider(ui, "Width", &mut m.w, 0.01..=1.5);
            slider(ui, "Height", &mut m.h, 0.01..=1.5);
        }
        row(ui, "Turn", |ui| ui.add(DragValue::new(&mut m.turn).range(-360.0..=360.0).suffix("°")));
        slider(ui, "Soft edge", &mut m.feather, 0.0..=1.0);
        row(ui, "Inside out", |ui| ui.checkbox(&mut m.invert, ""));
    }
}

fn text(ui: &mut egui::Ui, x: &mut Text, fonts: &[(String, String)]) {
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
    row(ui, "Colour", |ui| ui.color_edit_button_srgba_unmultiplied(&mut x.color));
    row(ui, "Outline", |ui| {
        ui.add(DragValue::new(&mut x.outline).range(0.0..=40.0).speed(0.2));
        ui.color_edit_button_srgba_unmultiplied(&mut x.outline_color);
    });
    row(ui, "Shadow", |ui| ui.checkbox(&mut x.shadow, ""));
    ui.add_space(4.0);
}

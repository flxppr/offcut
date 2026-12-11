//! The timeline: drawing it, and dragging things around on it.
use crate::app::{ACCENT, App, DIM, RAISED, WHOLE, clock};
use crate::audio::PEAKS;
use crate::icons::{self, Icon};
use crate::library::{Pick, Tab};
use crate::model::*;
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};

const HEADER: f32 = 96.0;
const RULER: f32 = 22.0;
/// How close, in pixels, an edge has to be to snap or be grabbed.
const REACH: f32 = 7.0;

pub struct View {
    /// Pixels per second.
    pub zoom: f32,
    /// The second at the left edge.
    pub left: f64,
    /// Where the lanes were drawn last.
    pub lanes: Rect,
    pub snap: bool,
    scroll_y: f32,
    drag: Option<Drag>,
    /// What was right-clicked: a clip, and maybe its keyframes at this second.
    menu: Option<(u64, Option<f64>)>,
}
impl View {
    pub fn fit(&mut self, secs: f64) {
        self.zoom = (self.lanes.width() * 0.96 / secs.max(0.1) as f32).clamp(1.0, 600.0);
        self.left = 0.0;
    }
}
impl Default for View {
    fn default() -> Self {
        Self { zoom: 60.0, left: 0.0, lanes: Rect::NOTHING, snap: true, scroll_y: 0.0, drag: None, menu: None }
    }
}

struct Drag {
    what: What,
    /// The second and the lane that were grabbed, and the project at that moment.
    from: f64,
    lane: usize,
    before: Project,
    /// The second an edge is stuck to right now.
    snapped: Option<f64>,
}
/// How far above the bottom of a clip its keyframes are.
const KEY_UP: f32 = 6.0;
#[derive(Clone, Copy, PartialEq)]
enum What {
    Scrub,
    Move,
    Left(u64),
    Right(u64),
    /// The keyframes of a clip at this second of it.
    Key(u64, f64),
    /// The end of the transition a clip starts with.
    Cross(u64),
    FadeIn(u64),
    FadeOut(u64),
    /// The line of how loud it is, grabbed at this height.
    Volume(u64, f32),
    Box(Pos2),
}

/// The cuts that have room for a button, as (the clip after it, its middle).
fn cuts(app: &App, rows: &[(usize, f32, f32)]) -> Vec<(u64, Pos2)> {
    let wide = |c: &Clip| c.dur as f32 * app.view.zoom > 30.0;
    let video = rows.iter().filter(|r| app.project.tracks[r.0].kind == TrackKind::Video && !app.project.tracks[r.0].locked);
    let on = |&(i, top, h): &(usize, f32, f32)| {
        let pairs = app.project.tracks[i].clips.windows(2).filter(|w| (w[0].end() - w[1].start).abs() < 1e-3 && wide(&w[0]) && wide(&w[1]));
        pairs.map(|w| (w[1].id, pos2(to_x(app, w[1].start), top + h / 2.0))).collect::<Vec<_>>()
    };
    video.flat_map(on).collect()
}
fn cut_at(app: &App, rows: &[(usize, f32, f32)], pos: Pos2) -> Option<u64> {
    cuts(app, rows).into_iter().find(|(_, at)| (pos - *at).abs().max_elem() <= 9.0).map(|c| c.0)
}

/// Track indices from the top of the screen down: video front to back, then sound.
fn order(p: &Project) -> Vec<usize> {
    let of = |k| (0..p.tracks.len()).filter(move |&i| p.tracks[i].kind == k);
    of(TrackKind::Video).rev().chain(of(TrackKind::Audio)).collect()
}
fn height(t: &Track) -> f32 {
    // Tracks with no pictures to show are low.
    let plain = !t.clips.is_empty() && !t.clips.iter().any(|c| matches!(c.source, Source::Media(_)));
    match t.kind {
        TrackKind::Video if plain => 30.0,
        TrackKind::Video => 58.0,
        TrackKind::Audio => 44.0,
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let all = ui.available_rect_before_wrap();
    ui.advance_cursor_after_rect(all);
    let lanes = Rect::from_min_max(all.min + vec2(HEADER, RULER), all.max);
    app.view.lanes = lanes;
    let tall: f32 = app.project.tracks.iter().map(|t| height(t) + 2.0).sum();
    app.view.scroll_y = app.view.scroll_y.clamp(0.0, (tall + 30.0 - lanes.height()).max(0.0));

    let rows = rows_of(app);
    let area = Rect::from_min_max(pos2(lanes.left(), all.top()), all.max);
    let r = ui.interact(area, ui.scope_id().with("lanes"), Sense::click_and_drag());
    wheel(app, ui, &r, lanes);
    if app.playing {
        // Turn the page when the playhead runs off.
        let x = to_x(app, app.playhead);
        if x > lanes.right() - 20.0 || x < lanes.left() {
            app.view.left = app.playhead - 0.5;
        }
    }
    app.view.left = app.view.left.max(0.0);
    interact(app, ui, &r, lanes, &rows);
    // That can make tracks come and go.
    drop_media(app, &r, &rows_of(app));
    let rows = rows_of(app);
    draw(app, ui, all, lanes, &rows);
    let bottom = rows.last().map_or(lanes.top(), |r| r.1 + r.2 + 2.0);
    headers(app, ui, all, lanes, &rows, bottom);
}

/// Where each track goes: its index, top and height.
fn rows_of(app: &App) -> Vec<(usize, f32, f32)> {
    let mut y = app.view.lanes.top() - app.view.scroll_y;
    let one = |i: usize| {
        let h = height(&app.project.tracks[i]);
        y += h + 2.0;
        (i, y - h - 2.0, h)
    };
    order(&app.project).into_iter().map(one).collect()
}

fn to_x(app: &App, t: f64) -> f32 {
    app.view.lanes.left() + ((t - app.view.left) * app.view.zoom as f64) as f32
}
fn to_t(app: &App, x: f32) -> f64 {
    app.view.left + ((x - app.view.lanes.left()) / app.view.zoom) as f64
}
fn row_at(rows: &[(usize, f32, f32)], y: f32) -> Option<usize> {
    rows.iter().find(|(_, top, h)| y >= *top && y < top + h + 2.0).map(|r| r.0)
}

fn wheel(app: &mut App, ui: &egui::Ui, r: &egui::Response, lanes: Rect) {
    let Some(pos) = r.hover_pos() else { return };
    let (scroll, zoom, shift) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers.shift));
    if zoom != 1.0 {
        // Keep what is under the pointer where it is.
        let t = to_t(app, pos.x);
        app.view.zoom = (app.view.zoom * zoom).clamp(1.0, 1500.0);
        app.view.left = t - ((pos.x - lanes.left()) / app.view.zoom) as f64;
    } else if shift && scroll.x == 0.0 {
        app.view.left -= (scroll.y / app.view.zoom) as f64;
    } else {
        app.view.left -= (scroll.x / app.view.zoom) as f64;
        app.view.scroll_y -= scroll.y;
    }
}

/// Where the handle of a transition is. Always clear of the button on the cut.
fn cross_end(app: &App, c: &Clip, t: &Transition) -> f32 {
    to_x(app, c.start + t.dur).max(to_x(app, c.start) + 14.0)
}

/// Where the line is that shows how loud a sound is, over a clip that ends at `bottom`. The middle is as loud as the file.
fn volume_y(v: f64, bottom: f32) -> f32 {
    bottom - 1.0 - (v / 2.0).min(1.0) as f32 * LOUD
}
const LOUD: f32 = 28.0;
/// The handles that make a sound fade in and out.
fn fade_knobs(app: &App, c: &Clip, top: f32) -> [Pos2; 2] {
    let (a, b) = (to_x(app, c.start), to_x(app, c.end()));
    let put = |t: f64| pos2(to_x(app, t).clamp(a + 5.0, b - 5.0), top + 19.0);
    [put(c.start + c.fade_in), put(c.end() - c.fade_out)]
}
/// Whether a clip is a sound with room for handles.
fn has_knobs(app: &App, tr: &Track, c: &Clip) -> bool {
    tr.kind == TrackKind::Audio && c.dur as f32 * app.view.zoom > 40.0
}

/// The clip at a point, and which part of it.
fn hit(app: &App, rows: &[(usize, f32, f32)], pos: Pos2) -> Option<(u64, usize, What)> {
    let i = row_at(rows, pos.y)?;
    let tr = &app.project.tracks[i];
    if tr.locked {
        return None;
    }
    // The inside of a clip wins over the edge of its neighbour.
    let c = tr.clips.iter().find(|c| to_x(app, c.start) <= pos.x && pos.x < to_x(app, c.end()))?;
    let (a, b) = (to_x(app, c.start), to_x(app, c.end()));
    let grip = REACH.min((b - a) / 4.0);
    let bottom = rows.iter().find(|r| r.0 == i).map_or(0.0, |r| r.1 + r.2);
    let key = c.key_times().into_iter().find(|t| (to_x(app, c.start + t) - pos.x).abs() <= 6.0 && (bottom - KEY_UP - pos.y).abs() <= 6.0);
    let cross = c.crossing().is_some_and(|x| (cross_end(app, c, &x) - pos.x).abs() <= 5.0) && pos.y < bottom - 12.0;
    let knobs = has_knobs(app, tr, c).then(|| fade_knobs(app, c, bottom - height(tr)));
    let on = |k: usize| app.selection.contains(&c.id) && knobs.is_some_and(|all| (all[k] - pos).length() <= 7.0);
    let line = volume_y(c.volume.at(to_t(app, pos.x) - c.start), bottom);
    let what = match pos.x {
        _ if cross => What::Cross(c.id),
        _ if on(0) => What::FadeIn(c.id),
        _ if on(1) => What::FadeOut(c.id),
        x if knobs.is_some() && key.is_none() && x > a + grip && x < b - grip && (line - pos.y).abs() <= 3.0 => What::Volume(c.id, pos.y),
        _ if key.is_some() => What::Key(c.id, key.unwrap()),
        x if x < a + grip => What::Left(c.id),
        x if x > b - grip => What::Right(c.id),
        _ => What::Move,
    };
    Some((c.id, i, what))
}

fn interact(app: &mut App, ui: &egui::Ui, r: &egui::Response, lanes: Rect, rows: &[(usize, f32, f32)]) {
    let shift = ui.input(|i| i.modifiers.shift || i.modifiers.command);
    if let Some(pos) = r.hover_pos().filter(|p| p.y > lanes.top()) {
        match hit(app, rows, pos) {
            _ if app.view.drag.is_none() && cut_at(app, rows, pos).is_some() => ui.ctx().set_cursor_icon(CursorIcon::PointingHand),
            Some((_, _, What::Key(..))) => ui.ctx().set_cursor_icon(CursorIcon::PointingHand),
            Some((_, _, What::FadeIn(_) | What::FadeOut(_))) => ui.ctx().set_cursor_icon(CursorIcon::PointingHand),
            Some((_, _, What::Volume(..))) => ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical),
            Some((_, _, What::Left(_) | What::Right(_) | What::Cross(_))) => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
            Some(_) if app.view.drag.is_some() => ui.ctx().set_cursor_icon(CursorIcon::Grabbing),
            _ => {}
        }
    }
    if r.secondary_clicked()
        && let Some(pos) = r.interact_pointer_pos()
    {
        app.view.menu = hit(app, rows, pos).filter(|_| pos.y > lanes.top()).map(|(id, _, what)| (id, if let What::Key(_, t) = what { Some(t) } else { None }));
        if let Some((id, _)) = app.view.menu
            && !app.selection.contains(&id)
        {
            app.selection = app.project.together(id);
        }
    }
    if let Some((id, key)) = app.view.menu {
        r.context_menu(|ui| menu(app, ui, id, key));
    }
    let press = ui.input(|i| i.pointer.press_origin());
    if r.clicked()
        && let Some(pos) = r.interact_pointer_pos()
    {
        let cut = cut_at(app, rows, pos).filter(|_| pos.y > lanes.top());
        match hit(app, rows, pos).filter(|_| pos.y > lanes.top()) {
            _ if cut.is_some() => {
                app.selection = cut.into_iter().collect();
                (app.tab, app.side) = (Tab::Transitions, crate::inspector::Side::Motion);
            }
            Some((id, _, What::Key(_, t))) => {
                app.selection = vec![id];
                app.seek(app.project.clip(id).unwrap().start + t);
            }
            Some((id, _, _)) if shift => {
                let (all, on) = (app.project.together(id), app.selection.contains(&id));
                app.selection.retain(|s| !all.contains(s));
                if !on {
                    app.selection.extend(all);
                }
            }
            Some((id, _, _)) => app.selection = app.project.together(id),
            None => {
                if pos.y > lanes.top() {
                    app.selection.clear();
                }
                app.seek(to_t(app, pos.x));
            }
        }
    }
    if r.drag_started_by(egui::PointerButton::Primary)
        && let Some(pos) = press
    {
        let found = hit(app, rows, pos);
        let what = match found {
            _ if pos.y < lanes.top() => What::Scrub,
            Some((id, _, w)) => {
                if !app.selection.contains(&id) {
                    if !shift {
                        app.selection.clear();
                    }
                    app.selection.extend(app.project.together(id));
                }
                w
            }
            None => What::Box(pos),
        };
        app.view.drag = Some(Drag { what, from: to_t(app, pos.x), lane: found.map_or(0, |f| f.1), before: app.project.clone(), snapped: None });
    }
    if let Some(mut d) = app.view.drag.take() {
        if let Some(pos) = r.interact_pointer_pos().or(ui.input(|i| i.pointer.latest_pos())) {
            // Follow the pointer past the edges.
            let past = (pos.x - lanes.right()).max(0.0) - (lanes.left() - pos.x).max(0.0);
            if past != 0.0 {
                app.view.left = (app.view.left + (past * 0.1 / app.view.zoom) as f64).max(0.0);
                ui.ctx().request_repaint();
            }
            let free = ui.input(|i| i.modifiers.alt) == app.view.snap; // Alt swaps it for now
            drag(app, &mut d, pos, rows, free);
        }
        if !r.drag_stopped() && ui.input(|i| i.pointer.primary_down()) {
            app.view.drag = Some(d);
        } else if d.what == What::Move && app.project != d.before {
            app.project.tidy();
        }
    }
}

/// What a right click on a clip, or on its keyframes, offers.
fn menu(app: &mut App, ui: &mut egui::Ui, id: u64, key: Option<f64>) {
    let tol = app.project.frame() / 2.0;
    let Some(c) = app.project.clip_mut(id) else { return };
    if let Some(t) = key {
        for e in Ease::ALL {
            if ui.button(crate::inspector::ease_name(e)).clicked() {
                c.set_ease(t, e, tol);
            }
        }
        ui.separator();
        if ui.button("Copy keyframe").clicked() {
            app.key = Some((c.clone(), t));
        }
        if ui.button("Remove keyframe").clicked() {
            c.remove_keys(t, tol);
        }
        return;
    }
    let (copy, crossing, showing) = (c.clone(), c.transition.is_some(), c.source.clone());
    if ui.button("Split at the playhead").clicked() {
        app.split();
    }
    if ui.button("Cut on the beats").clicked() {
        app.cut_on_beats(id);
    }
    if app.project.media_of(&copy).is_some_and(|m| m.kind == MediaKind::Video) && ui.button("Split scenes").on_hover_text("Finds where the video cuts to something else").clicked() {
        app.split_scenes(id, &ui.ctx().clone());
    }
    if ui.add_enabled(app.selection.len() > 1, egui::Button::new("Group")).clicked() {
        app.project.group(&app.selection, true);
    }
    if copy.group > 0 && ui.button("Ungroup").clicked() {
        app.project.group(&app.project.together(id), false);
    }
    if ui.add_enabled(crossing, egui::Button::new("Remove transition")).clicked() {
        app.project.set_transition(id, None);
    }
    ui.separator();
    if let Source::Media(old) = showing {
        let kind = |p: &Project, id| p.media(id).map(|m| m.kind == MediaKind::Audio);
        ui.menu_button("Replace with", |ui| {
            let others: Vec<(u64, String)> = app.project.media.iter().filter(|m| m.id != old && kind(&app.project, m.id) == kind(&app.project, old)).map(|m| (m.id, m.name())).collect();
            for (new, name) in others {
                if ui.button(name).clicked() {
                    app.project.replace(id, new);
                    ui.close();
                }
            }
            if ui.button("Another file…").clicked() {
                app.swap(id, &ui.ctx().clone());
                ui.close();
            }
        });
    }
    if ui.add_enabled(app.key.is_some(), egui::Button::new("Paste keyframe at the playhead")).clicked() {
        app.paste_key(id);
    }
    if ui.button("Copy look").clicked() {
        app.style = Some(copy);
    }
    if ui.add_enabled(app.style.is_some(), egui::Button::new("Paste look")).clicked() {
        app.paste_style();
    }
    ui.separator();
    if ui.button("Delete").clicked() {
        app.delete(false);
    }
    if ui.button("Delete and close the gap").clicked() {
        app.delete(true);
    }
}

/// Moves `t` to something worth lining up with, if that is close enough.
fn snap(app: &App, t: f64, ignore: &[u64]) -> Option<f64> {
    let clips = app.project.tracks.iter().flat_map(|t| &t.clips);
    let edges = clips.clone().filter(|c| !ignore.contains(&c.id)).flat_map(|c| [c.start, c.end()]);
    let beats = clips.filter(|c| !ignore.contains(&c.id)).flat_map(|c| c.beat_times());
    let marks = app.project.marks.iter().copied();
    let near = edges.chain(beats).chain(marks).chain([0.0, app.playhead]).min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))?;
    ((near - t).abs() * app.view.zoom as f64 <= REACH as f64).then_some(app.project.snap(near))
}

fn drag(app: &mut App, d: &mut Drag, pos: Pos2, rows: &[(usize, f32, f32)], free: bool) {
    let t = to_t(app, pos.x);
    d.snapped = None;
    match d.what {
        What::Scrub => {
            let want = app.project.snap(t.max(0.0));
            if want != app.playhead {
                app.seek(want);
            }
        }
        What::Box(from) => {
            let b = Rect::from_two_pos(from, pos);
            app.selection.clear();
            for (i, top, h) in rows {
                for c in &app.project.tracks[*i].clips {
                    if b.intersects(Rect::from_x_y_ranges(to_x(app, c.start)..=to_x(app, c.end()), *top..=top + h)) {
                        app.selection.push(c.id);
                    }
                }
            }
            for id in app.selection.clone() {
                let more: Vec<u64> = app.project.together(id).into_iter().filter(|x| !app.selection.contains(x)).collect();
                app.selection.extend(more);
            }
        }
        What::FadeIn(id) | What::FadeOut(id) => {
            let t = app.project.snap(t);
            let Some(c) = app.project.clip_mut(id) else { return };
            if d.what == What::FadeIn(id) {
                c.fade_in = (t - c.start).clamp(0.0, (c.dur - c.fade_out).max(0.0));
            } else {
                c.fade_out = (c.end() - t).clamp(0.0, (c.dur - c.fade_in).max(0.0));
            }
        }
        What::Volume(id, y) => {
            let Some(mut a) = d.before.clip(id).map(|c| c.volume.clone()) else { return };
            let by = ((y - pos.y) / LOUD * 2.0) as f64;
            let to = |v: f64| {
                let v = (v + by).clamp(0.0, 4.0);
                if (v - 1.0).abs() < 0.04 { 1.0 } else { (v * 100.0).round() / 100.0 }
            };
            a.base = to(a.base);
            a.keys.iter_mut().for_each(|k| k.v = to(k.v));
            app.project.clip_mut(id).unwrap().volume = a;
        }
        What::Left(id) => {
            let Some(c) = d.before.clip(id).cloned() else { return };
            let (ti, ci) = d.before.find(id).unwrap();
            d.snapped = snap(app, t, &[id]).filter(|_| !free);
            let floor = match ci.checked_sub(1).map(|i| &d.before.tracks[ti].clips[i]) {
                Some(prev) => prev.end(),
                None => 0.0,
            };
            // Cannot start before the file does.
            let floor = if d.before.max_dur(&c).is_finite() { floor.max(c.start - c.src_in / c.speed.at(0.0)) } else { floor };
            let f = app.project.frame();
            let s = app.project.snap(d.snapped.unwrap_or(t)).clamp(floor, (c.end() - f).max(floor));
            let mut new = c;
            new.trim_left(s);
            *app.project.clip_mut(id).unwrap() = new;
        }
        What::Right(id) => {
            let Some(c) = d.before.clip(id) else { return };
            let (ti, ci) = d.before.find(id).unwrap();
            d.snapped = snap(app, t, &[id]).filter(|_| !free);
            let next = d.before.tracks[ti].clips.get(ci + 1).map_or(f64::INFINITY, |n| n.start);
            let f = app.project.frame();
            let magnetic = d.before.is_magnetic(ti);
            let next = if magnetic { f64::INFINITY } else { next };
            let e = app.project.snap(d.snapped.unwrap_or(t)).min(next).min(c.start + d.before.max_dur(c)).max(c.start + f);
            let (start, dur) = (c.start, e - c.start);
            if magnetic {
                let mut p = d.before.clone();
                p.clip_mut(id).unwrap().dur = dur;
                p.close_gaps(&d.before);
                app.project.tracks = p.tracks;
            } else if let Some(c) = app.project.clip_mut(id) {
                (c.start, c.dur) = (start, dur);
            }
        }
        What::Key(id, from) => {
            let Some(mut c) = d.before.clip(id).cloned() else { return };
            let to = app.project.snap(t - c.start).clamp(0.0, c.dur);
            c.move_keys(from, to, app.project.frame() / 2.0);
            *app.project.clip_mut(id).unwrap() = c;
        }
        What::Cross(id) => {
            let Some(old) = d.before.clip(id).and_then(|c| c.transition) else { return };
            let mut p = d.before.clone();
            p.set_transition(id, Some(Transition { dur: (old.dur + t - d.from).max(p.frame()), ..old }));
            app.project.tracks = p.tracks;
        }
        What::Move => move_clips(app, d, t, pos, rows, free),
    }
}

fn move_clips(app: &mut App, d: &mut Drag, t: f64, pos: Pos2, rows: &[(usize, f32, f32)], free: bool) {
    let ids = app.selection.clone();
    let moving: Vec<(usize, Clip)> =
        d.before.tracks.iter().enumerate().flat_map(|(i, tr)| tr.clips.iter().filter(|c| ids.contains(&c.id) && !tr.locked).map(move |c| (i, c.clone()))).collect();
    let Some(first) = moving.iter().map(|m| m.1.start).reduce(f64::min) else { return };
    let kind = d.before.tracks[moving[0].0].kind;
    // Above or below everything is a new track.
    let fresh = d.before.tracks.len();
    let mut rows = rows.to_vec();
    if !rows.iter().any(|r| r.0 == fresh) && moving.iter().all(|m| d.before.tracks[m.0].kind == kind) {
        match kind {
            TrackKind::Video if pos.y < rows[0].1 => rows.insert(0, (fresh, rows[0].1 - 2000.0, 1998.0)),
            TrackKind::Audio if rows.last().is_some_and(|r| pos.y > r.1 + r.2 + 2.0) => rows.push((fresh, pos.y - 1.0, 2000.0)),
            _ => {}
        }
    }
    let rows = &rows[..];
    // On the main track, others make room.
    if let [(from, c)] = &moving[..]
        && row_at(rows, pos.y) == Some(0)
        && d.before.is_magnetic(0)
        && kind == TrackKind::Video
    {
        let mut p = d.before.clone();
        p.tracks[*from].clips.retain(|x| x.id != c.id);
        p.slip_in(c.clone(), t);
        app.project.tracks = p.tracks;
        d.snapped = None;
        return;
    }
    let mut by = t - d.from;
    if !free {
        // Whichever edge is closest to something wins.
        let edges = moving.iter().flat_map(|m| [m.1.start, m.1.end()]);
        let best = edges.filter_map(|e| Some((snap(app, e + by, &ids)?, e))).min_by(|a, b| (a.0 - a.1 - by).abs().total_cmp(&(b.0 - b.1 - by).abs()));
        if let Some((to, e)) = best {
            by = to - e;
            d.snapped = Some(to);
        }
    }
    let by = app.project.snap(by).max(-first);
    // How many rows up or down, among tracks of the same kind.
    let rank = |i: usize| rows.iter().position(|r| r.0 == i).unwrap_or(0) as isize;
    let target = row_at(rows, pos.y).unwrap_or(match kind {
        TrackKind::Video if pos.y < rows[0].1 => rows[0].0,
        TrackKind::Audio if pos.y > rows[rows.len() - 1].1 => rows[rows.len() - 1].0,
        _ => d.lane,
    });
    let shift = rank(target) - rank(d.lane);
    for shift in [shift, 0] {
        let mut p = d.before.clone();
        if rows.iter().any(|r| r.0 == fresh) {
            p.tracks.push(Track::new(kind));
        }
        p.tracks.iter_mut().for_each(|tr| tr.clips.retain(|c| !moving.iter().any(|m| m.1.id == c.id)));
        let kind_of = |i: usize| d.before.tracks[i].kind;
        let fits = moving.iter().all(|(i, c)| {
            let Ok(to) = usize::try_from(rank(*i) + shift) else { return false };
            let Some(&(to, ..)) = rows.get(to) else { return false };
            let mut c = c.clone();
            c.start = (c.start + by).max(0.0);
            let tr = &mut p.tracks[to];
            let ok = tr.kind == kind_of(*i) && !tr.locked && tr.is_free(c.start, c.end(), None);
            tr.insert(c);
            ok
        });
        if fits {
            app.project.tracks = p.tracks;
            return;
        }
    }
    // No room: everything stays where it last fitted.
}

fn drop_media(app: &mut App, r: &egui::Response, rows: &[(usize, f32, f32)]) {
    if let Some(pick) = r.dnd_release_payload::<Pick>()
        && let Some(pos) = r.ctx.input(|i| i.pointer.latest_pos())
    {
        // Looks go on the clip they land on; everything else goes where it lands.
        let look = matches!(*pick, Pick::Effect(_) | Pick::Filter(_) | Pick::Transition(_));
        let onto = hit(app, rows, pos).map(|h| h.0).filter(|_| look);
        // A transition belongs to the nearest cut of the clip it lands on.
        let near = |id: u64| {
            let (ti, ci) = app.project.find(id)?;
            let clips = &app.project.tracks[ti].clips;
            let next = clips.get(ci + 1).filter(|n| (n.start - clips[ci].end()).abs() < 1e-3);
            let t = to_t(app, pos.x);
            Some(next.filter(|n| n.start - t < t - clips[ci].start).map_or(id, |n| n.id))
        };
        let onto = if matches!(*pick, Pick::Transition(_)) { onto.and_then(near) } else { onto };
        app.selection = onto.into_iter().collect();
        let t = to_t(app, pos.x).max(0.0);
        let t = snap(app, t, &[]).unwrap_or(t);
        app.apply(&pick, onto, t);
    }
    if let Some(id) = r.dnd_release_payload::<u64>()
        && let Some(pos) = r.ctx.input(|i| i.pointer.latest_pos())
    {
        let t = to_t(app, pos.x).max(0.0);
        let t = snap(app, t, &[]).unwrap_or(t);
        app.place_media(*id, t, row_at(rows, pos.y));
    }
}

fn draw(app: &App, ui: &egui::Ui, all: Rect, lanes: Rect, rows: &[(usize, f32, f32)]) {
    let p = ui.painter_at(Rect::from_min_max(pos2(lanes.left(), all.top()), all.max));
    ruler(app, &p, all, lanes);
    let lp = ui.painter_at(lanes);
    for &(i, top, h) in rows {
        lp.rect_filled(Rect::from_min_size(pos2(lanes.left(), top), vec2(lanes.width(), h)), 3.0, Color32::from_rgb(34, 34, 38));
        let tr = &app.project.tracks[i];
        for c in &tr.clips {
            let rect = Rect::from_min_max(pos2(to_x(app, c.start), top), pos2(to_x(app, c.end()), top + h));
            if rect.right() > lanes.left() && rect.left() < lanes.right() {
                clip(app, ui, lanes, rect, tr, c);
            }
        }
    }
    for (id, at) in cuts(app, rows) {
        let set = app.project.clip(id).is_some_and(|c| c.transition.is_some());
        let r = Rect::from_center_size(at, vec2(16.0, 16.0));
        lp.rect(r, 4.0, if set { ACCENT } else { Color32::from_gray(225) }, Stroke::new(1.0, Color32::from_black_alpha(160)), StrokeKind::Outside);
        // Two triangles meeting in the middle.
        for side in [-1.0, 1.0] {
            let pts = vec![at + vec2(side * 5.0, -4.0), at, at + vec2(side * 5.0, 4.0)];
            lp.add(egui::Shape::convex_polygon(pts, Color32::from_gray(30), Stroke::NONE));
        }
    }
    if let Some(d) = &app.view.drag {
        if let Some(t) = d.snapped {
            lp.vline(to_x(app, t), lanes.y_range(), Stroke::new(1.0, ACCENT));
        }
        if let (What::Box(from), Some(pos)) = (d.what, ui.input(|i| i.pointer.latest_pos())) {
            lp.rect(Rect::from_two_pos(from, pos), 0.0, ACCENT.gamma_multiply(0.15), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
        }
    }
    let x = to_x(app, app.playhead);
    p.vline(x, all.y_range(), Stroke::new(1.5, Color32::WHITE));
    let y = all.top();
    p.add(egui::Shape::convex_polygon(vec![pos2(x - 5.0, y), pos2(x + 5.0, y), pos2(x, y + 8.0)], Color32::WHITE, Stroke::NONE));
}

fn ruler(app: &App, p: &egui::Painter, all: Rect, lanes: Rect) {
    const STEPS: [f64; 13] = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0];
    let step = STEPS.into_iter().find(|s| s * app.view.zoom as f64 >= 70.0).unwrap_or(3600.0);
    let mut n = (app.view.left / step).floor();
    loop {
        let t = n * step;
        let x = to_x(app, t);
        if x > lanes.right() {
            break;
        }
        p.vline(x, all.top() + 14.0..=all.top() + RULER, Stroke::new(1.0, Color32::from_gray(80)));
        let label = if step < 1.0 { format!("{t:.1}") } else { clock(t, 0) };
        p.text(pos2(x + 4.0, all.top() + 3.0), Align2::LEFT_TOP, label, FontId::proportional(11.0), Color32::from_gray(140));
        n += 1.0;
    }
    for t in &app.project.marks {
        let at = pos2(to_x(app, *t), all.top() + 13.0);
        let flag = [(-4.0, -6.0), (4.0, -6.0), (4.0, 1.0), (0.0, 6.0), (-4.0, 1.0)];
        p.add(egui::Shape::convex_polygon(flag.map(|(x, y)| at + vec2(x, y)).to_vec(), ACCENT, Stroke::NONE));
    }
}

fn clip(app: &App, ui: &egui::Ui, lanes: Rect, rect: Rect, tr: &Track, c: &Clip) {
    let media = app.project.media_of(c);
    let dim = if tr.hidden || tr.muted && tr.kind == TrackKind::Audio { 0.45 } else { 1.0 };
    let fill = match (&c.source, tr.kind) {
        (Source::Text(_), _) => Color32::from_rgb(0x8E, 0x4B, 0x33),
        (Source::Sticker(_) | Source::Fill(_), _) => Color32::from_rgb(0x9A, 0x6A, 0x24),
        (Source::Adjust, _) => Color32::from_rgb(0x5B, 0x43, 0x8F),
        (_, TrackKind::Video) => Color32::from_rgb(0x17, 0x4A, 0x52),
        (_, TrackKind::Audio) => Color32::from_rgb(0x12, 0x35, 0x5C),
    };
    let seen = rect.intersect(lanes);
    let p = ui.painter_at(seen.expand(1.0).intersect(lanes));
    p.rect_filled(rect, 3.0, fill.gamma_multiply(dim));
    let sketch = media.and_then(|m| app.sketches.get(&m.path));
    let file_time = |x: f32| c.src_at(to_t(app, x) - c.start);

    if let Some(s) = sketch.filter(|s| tr.kind == TrackKind::Video && !s.thumbs.is_empty()) {
        let top = rect.top() + 15.0;
        let w = (rect.bottom() - top) * 16.0 / 9.0;
        let mut x = rect.left() + ((seen.left() - rect.left()) / w).floor() * w;
        while x < seen.right() {
            let want = file_time(x + w / 2.0);
            let near = s.thumbs.iter().min_by(|a, b| (a.0 - want).abs().total_cmp(&(b.0 - want).abs())).unwrap();
            let full = Rect::from_min_size(pos2(x, top), vec2(w, rect.bottom() - top));
            let cut = full.intersect(rect);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(cut.width() / w, 1.0));
            p.image(near.1.id(), cut, if cut == full { WHOLE } else { uv }, Color32::WHITE.gamma_multiply(dim));
            x += w;
        }
    }
    if let Some(s) = sketch.filter(|s| !s.peaks.is_empty() && !c.muted) {
        // Over the bottom of a video, or filling a sound clip.
        let room = if tr.kind == TrackKind::Audio { rect.height() - 16.0 } else { 14.0 };
        let mut x = seen.left().floor();
        while x < seen.right() {
            let (a, b) = (file_time(x) * PEAKS as f64, file_time(x + 2.0) * PEAKS as f64);
            let a = (a.max(0.0) as usize).min(s.peaks.len());
            let b = (b.max(0.0).ceil() as usize).clamp(a, s.peaks.len());
            let v = s.peaks[a..b].iter().copied().max().unwrap_or(0) as f32 / 255.0;
            let v = v * c.volume.at(to_t(app, x) - c.start) as f32;
            let col = if tr.kind == TrackKind::Audio { Color32::from_rgb(72, 150, 232) } else { Color32::from_rgba_unmultiplied(120, 220, 230, 170) }.gamma_multiply(dim);
            p.vline(x, rect.bottom() - 1.0 - (v.min(1.0) * room).max(0.5)..=rect.bottom() - 1.0, Stroke::new(1.4, col));
            x += 2.0;
        }
    }
    if let Some(tn) = c.crossing() {
        let x = to_x(app, c.start + tn.dur);
        let pts = vec![rect.left_top(), pos2(x, rect.top()), rect.left_bottom()];
        p.add(egui::Shape::convex_polygon(pts, ACCENT.gamma_multiply(0.35), Stroke::NONE));
        let x = cross_end(app, c, &tn);
        p.vline(x, rect.top() + 3.0..=rect.top() + 14.0, Stroke::new(3.0, ACCENT));
        if app.view.drag.as_ref().is_some_and(|d| d.what == What::Cross(c.id)) {
            p.text(pos2(x + 6.0, rect.top() + 16.0), Align2::LEFT_TOP, format!("{:.2}s", tn.dur), FontId::proportional(12.0), Color32::WHITE);
        }
    }
    let fade = Stroke::new(1.0, Color32::from_white_alpha(150));
    if c.fade_in > 0.0 {
        p.line_segment([rect.left_bottom(), pos2(to_x(app, c.start + c.fade_in), rect.top())], fade);
    }
    if c.fade_out > 0.0 {
        p.line_segment([pos2(to_x(app, c.end() - c.fade_out), rect.top()), rect.right_bottom()], fade);
    }
    if has_knobs(app, tr, c) {
        let line = (0..=(seen.width() / 6.0).ceil() as usize).map(|i| (seen.left() + i as f32 * 6.0).min(seen.right()));
        let points = line.map(|x| pos2(x, volume_y(c.volume.at(to_t(app, x) - c.start), rect.bottom()))).collect();
        p.add(egui::Shape::line(points, Stroke::new(1.0, Color32::from_white_alpha(120))));
        if app.selection.contains(&c.id) {
            for at in fade_knobs(app, c, rect.top()) {
                p.circle(at, 4.5, Color32::WHITE, Stroke::new(1.0, Color32::from_black_alpha(160)));
            }
        }
        if let Some(Drag { what: What::Volume(id, _), from, .. }) = app.view.drag
            && id == c.id
        {
            let v = c.volume.at(from - c.start);
            p.text(pos2(to_x(app, from) + 8.0, volume_y(v, rect.bottom()) - 2.0), Align2::LEFT_BOTTOM, format!("{:.0}%", v * 100.0), FontId::proportional(12.0), Color32::WHITE);
        }
    }
    let moves = Stroke::new(2.0, ACCENT);
    if let Some(m) = c.enter {
        p.hline(rect.left()..=to_x(app, c.start + m.dur.min(c.dur)), rect.bottom() - 1.5, moves);
    }
    if let Some(m) = c.leave {
        p.hline(to_x(app, c.end() - m.dur.min(c.dur))..=rect.right(), rect.bottom() - 1.5, moves);
    }
    for t in c.beat_times() {
        let x = to_x(app, t);
        if seen.x_range().contains(x) {
            p.vline(x, rect.top() + 15.0..=rect.top() + 22.0, Stroke::new(1.0, ACCENT));
        }
    }
    for t in c.key_times() {
        let at = pos2(to_x(app, c.start + t), rect.bottom() - KEY_UP);
        let d = 4.5;
        let pts = vec![at - vec2(d, 0.0), at - vec2(0.0, d), at + vec2(d, 0.0), at + vec2(0.0, d)];
        p.add(egui::Shape::convex_polygon(pts, Color32::WHITE, Stroke::new(1.0, Color32::BLACK)));
    }
    let name = match &c.source {
        Source::Text(t) => t.content.lines().next().unwrap_or("").to_string(),
        Source::Media(_) => media.map(Media::name).unwrap_or_default(),
        Source::Sticker(_) => "Sticker".into(),
        Source::Fill(f) => if f.aspect.is_some() { "Shape" } else { "Background" }.into(),
        Source::Adjust | Source::Sample(_) => {
            let filter = c.look.filter.iter().map(|f| f.name.clone());
            let parts: Vec<String> = filter.chain(c.look.effects.iter().map(|e| e.kind.label().into())).collect();
            if parts.is_empty() { "Adjustment".into() } else { parts.join(", ") }
        }
    };
    let name = match c.speed.base {
        _ if !c.speed.keys.is_empty() => format!("{name}  (speed curve)"),
        s if (s - 1.0).abs() > 1e-3 => format!("{name}  {s:.2}×"),
        _ => name,
    };
    p.text(pos2(seen.left().max(rect.left()) + 5.0, rect.top() + 1.0), Align2::LEFT_TOP, name, FontId::proportional(11.0), Color32::from_gray(230));
    if app.selection.contains(&c.id) {
        p.rect_stroke(rect, 3.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);
    } else {
        p.rect_stroke(rect, 3.0, Stroke::new(1.0, Color32::from_black_alpha(140)), StrokeKind::Inside);
    }
}

fn headers(app: &mut App, ui: &mut egui::Ui, all: Rect, lanes: Rect, rows: &[(usize, f32, f32)], bottom: f32) {
    let column = Rect::from_min_max(all.min, pos2(lanes.left() - 2.0, all.bottom()));
    let mut remove = None;
    let count = |k| rows.iter().filter(|r| app.project.tracks[r.0].kind == k).count();
    let (videos, sounds) = (count(TrackKind::Video), count(TrackKind::Audio));
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(column));
    inner.set_clip_rect(column.with_min_y(lanes.top()).intersect(ui.clip_rect()));
    for (n, &(i, top, h)) in rows.iter().enumerate() {
        let tr = &mut app.project.tracks[i];
        let rect = Rect::from_min_size(pos2(all.left(), top), vec2(column.width(), h));
        inner.painter().rect_filled(rect, 3.0, Color32::from_rgb(34, 34, 38));
        let name = if tr.kind == TrackKind::Video { format!("Video {}", videos - n) } else { format!("Audio {}", n + 1 - videos) };
        let r = inner.interact(rect, inner.scope_id().with(("head", i)), Sense::click()).on_hover_text(name);
        let mut toggles: Vec<(Icon, &str, &mut bool)> = vec![(icons::LOCK, "Lock track", &mut tr.locked)];
        if tr.kind == TrackKind::Video {
            toggles.push((icons::EYE, "Hide track", &mut tr.hidden));
        }
        toggles.push((icons::SPEAKER, "Mute track", &mut tr.muted));
        let left = rect.center().x - (toggles.len() as f32 - 1.0) * 13.0;
        for (k, (icon, what, on)) in toggles.into_iter().enumerate() {
            let at = pos2(left + k as f32 * 26.0, rect.center().y);
            let b = inner.interact(Rect::from_center_size(at, vec2(24.0, 22.0)), inner.scope_id().with(("toggle", i, k)), Sense::click());
            b.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, what));
            if b.hovered() {
                inner.painter().rect_filled(b.rect, 4.0, RAISED);
            }
            icons::paint(inner.painter(), icon, at, 14.0, if *on { ACCENT } else { DIM });
            // Off is crossed out.
            if *on && k > 0 {
                inner.painter().line_segment([at + vec2(-7.0, 7.0), at + vec2(7.0, -7.0)], Stroke::new(1.5, ACCENT));
            }
            if b.on_hover_text(what).clicked() {
                *on = !*on;
            }
        }
        let last = if tr.kind == TrackKind::Video { videos } else { sounds } == 1;
        r.context_menu(|ui| {
            let b = ui.add_enabled(tr.clips.is_empty() && !last, egui::Button::new("Remove track"));
            if b.on_disabled_hover_text("Only an empty track can go, and one of each has to stay.").clicked() {
                remove = Some(i);
            }
        });
    }
    let more = Rect::from_min_size(pos2(all.left() + 4.0, bottom + 3.0), vec2(column.width() - 8.0, 22.0));
    inner.scope_builder(egui::UiBuilder::new().max_rect(more), |ui| {
        ui.horizontal(|ui| {
            ui.menu_button("+ Track", |ui| {
                if ui.button("Video").clicked() {
                    app.project.tracks.push(Track::new(TrackKind::Video));
                }
                if ui.button("Audio").clicked() {
                    app.project.tracks.push(Track::new(TrackKind::Audio));
                }
            });
        });
    });
    if let Some(i) = remove {
        app.project.tracks.remove(i);
    }
}

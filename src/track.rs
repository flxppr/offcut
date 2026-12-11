//! Following something in a picture, by looking for the same patch in every frame.
use crate::model::Project;
use crate::render::Compositor;

/// How high the pictures are that it looks at.
const HIGH: u32 = 360;
/// Half the size of the patch, and how far it may move between two pictures, in those pixels.
const HALF: i32 = 20;
const REACH: i32 = 32;

pub struct Path {
    /// Second of the timeline, and place as a share of the canvas.
    pub points: Vec<(f64, f64, f64)>,
    /// When it could no longer be found.
    pub lost: Option<f64>,
}

/// Follows what is behind clip `over`, in its middle at `from`, until the clip ends.
pub fn follow(p: &Project, over: u64, from: f64, comp: &mut Compositor) -> Result<Path, String> {
    let (ti, ci) = p.find(over).ok_or("the clip is gone")?;
    let mut p = p.clone();
    let clip = p.tracks[ti].clips[ci].clone();
    p.tracks[ti..].iter_mut().for_each(|t| t.hidden = true);
    let k = HIGH as f64 / p.height.min(p.width) as f64;
    let (w, h) = ((p.width as f64 * k) as u32 & !1, (p.height as f64 * k) as u32 & !1);
    let mut look = |t: f64| -> Result<Picture, String> {
        comp.render(&p, t, w, h, true);
        let mut px = comp.snapshot()?.read()?;
        px.truncate((w * h) as usize); // only how bright it is
        Ok(Picture { px, w: w as i32, h: h as i32 })
    };

    let step = p.frame() * (p.fps as f64 / 30.0).ceil().max(1.0);
    let local = from - clip.start;
    let (mut x, mut y) = ((clip.x.at(local) + 0.5) * w as f64, (clip.y.at(local) + 0.5) * h as f64);
    let first = look(from)?;
    let mut want = first.patch(x.round() as i32, y.round() as i32).ok_or("There is nothing there to hold on to. Put it on something with detail first.")?;
    let (mut vx, mut vy) = (0.0, 0.0);
    let mut points = vec![(from, x / w as f64 - 0.5, y / h as f64 - 0.5)];
    let mut n = 1;
    loop {
        let t = from + n as f64 * step;
        if t >= clip.end() - 1e-6 {
            return Ok(Path { points: smooth(&points), lost: None });
        }
        let pic = look(t)?;
        let (nx, ny, sure) = pic.find(&want, (x + vx).round() as i32, (y + vy).round() as i32);
        if sure < 0.5 {
            return Ok(Path { points: smooth(&points), lost: Some(t) });
        }
        (vx, vy) = (nx - x, ny - y);
        (x, y) = (nx, ny);
        points.push((t, x / w as f64 - 0.5, y / h as f64 - 0.5));
        // Things turn and change, so slowly forget what it looked like at first.
        if (0.6..0.9).contains(&sure)
            && let Some(now) = pic.patch(x.round() as i32, y.round() as i32)
        {
            want.iter_mut().zip(now).for_each(|(a, b)| *a = *a * 0.8 + b * 0.2);
            normal(&mut want);
        }
        n += 1;
    }
}

/// Takes the jitter out: each point becomes the middle of it and its neighbours.
fn smooth(points: &[(f64, f64, f64)]) -> Vec<(f64, f64, f64)> {
    let near = |i: usize| {
        let r = i.min(points.len() - 1 - i).min(3);
        let around = &points[i - r..=i + r];
        let n = around.len() as f64;
        (points[i].0, around.iter().map(|p| p.1).sum::<f64>() / n, around.iter().map(|p| p.2).sum::<f64>() / n)
    };
    (0..points.len()).map(near).collect()
}

/// Drops the points that lie on a straight line between their neighbours anyway.
pub fn simpler(points: &[(f64, f64, f64)], off: f64) -> Vec<(f64, f64, f64)> {
    let (Some(a), Some(b)) = (points.first(), points.last()) else { return vec![] };
    let worst = points.iter().enumerate().map(|(i, p)| {
        let u = if b.0 > a.0 { (p.0 - a.0) / (b.0 - a.0) } else { 0.0 };
        (i, (p.1 - a.1 - (b.1 - a.1) * u).abs().max((p.2 - a.2 - (b.2 - a.2) * u).abs()))
    });
    match worst.max_by(|a, b| a.1.total_cmp(&b.1)) {
        Some((i, d)) if d > off => {
            let mut out = simpler(&points[..=i], off);
            out.pop();
            out.extend(simpler(&points[i..], off));
            out
        }
        _ if points.len() < 2 => vec![*a],
        _ => vec![*a, *b],
    }
}

struct Picture {
    px: Vec<u8>,
    w: i32,
    h: i32,
}
impl Picture {
    /// The pixels around a point, made comparable. None when they are all alike.
    fn patch(&self, cx: i32, cy: i32) -> Option<Vec<f32>> {
        let mut out = Vec::with_capacity(((HALF * 2 + 1) * (HALF * 2 + 1)) as usize);
        for y in cy - HALF..=cy + HALF {
            let row = y.clamp(0, self.h - 1) * self.w;
            out.extend((cx - HALF..=cx + HALF).map(|x| self.px[(row + x.clamp(0, self.w - 1)) as usize] as f32));
        }
        normal(&mut out).then_some(out)
    }
    /// How alike two patches are, up to 1.
    fn alike(&self, want: &[f32], x: i32, y: i32) -> f32 {
        self.patch(x, y).map_or(0.0, |p| p.iter().zip(want).map(|(a, b)| a * b).sum())
    }
    /// Where the patch is, near `x`, `y`, and how sure that is.
    fn find(&self, want: &[f32], x: i32, y: i32) -> (f64, f64, f32) {
        let mut best = (x, y, -1.0);
        // Every third place first, then all the ones around the best.
        for (middle, reach, step) in [(None, REACH, 3), (Some(()), 2, 1)] {
            let (mx, my) = if middle.is_some() { (best.0, best.1) } else { (x, y) };
            for dy in (-reach..=reach).step_by(step) {
                for dx in (-reach..=reach).step_by(step) {
                    let (px, py) = (mx + dx, my + dy);
                    let s = if (0..self.w).contains(&px) && (0..self.h).contains(&py) { self.alike(want, px, py) } else { -1.0 };
                    if s > best.2 {
                        best = (px, py, s);
                    }
                }
            }
        }
        let (bx, by, s) = best;
        // Between pixels, at the top of the hill the neighbours make.
        let top = |a: f32, b: f32| {
            let d = a - 2.0 * s + b;
            if d.abs() < 1e-6 { 0.0 } else { (0.5 * (a - b) / d).clamp(-0.5, 0.5) as f64 }
        };
        let fx = top(self.alike(want, bx - 1, by), self.alike(want, bx + 1, by));
        let fy = top(self.alike(want, bx, by - 1), self.alike(want, bx, by + 1));
        (bx as f64 + fx, by as f64 + fy, s)
    }
}

/// Takes out how bright it is and how strong, so that only the pattern is left. False when there is none.
fn normal(v: &mut [f32]) -> bool {
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    v.iter_mut().for_each(|x| *x -= mean);
    let len = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    let flat = len < 1e-6 || (len > 2.0 && len / (v.len() as f32).sqrt() < 3.0);
    v.iter_mut().for_each(|x| *x /= len.max(1e-6));
    !flat
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simpler_paths_keep_the_corners() {
        let path: Vec<_> = (0..=20).map(|i| (i as f64, (i.min(10)) as f64 * 0.1, 0.0)).collect();
        let short = simpler(&path, 0.001);
        assert_eq!(short.iter().map(|p| p.0).collect::<Vec<_>>(), [0.0, 10.0, 20.0]);
    }
}

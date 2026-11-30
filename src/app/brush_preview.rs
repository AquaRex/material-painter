//! What the brush will paint, before it paints: the cursor outlines the tip's
//! real shape at its size and angle, laid where the stamp lands: across the
//! screen (screen projection), on the surface under the cursor (surface), or
//! around the cursor's UV and mapped back onto the mesh (UV). With Shift held a line runs from the
//! last stroke's end to the cursor with a mark at every stamp it will lay down.
//! Ctrl+Shift snaps that line to the object's axes, the edges of the face under
//! the line's start, or 45° steps on screen.

use super::{BrushProjection, PainterApp, ViewKind};
use eframe::egui;
use egui::{Color32, Pos2, Rect, Stroke, vec2};
use glam::{Vec2, Vec3};

/// Tip images are traced at this size for their outline.
const TRACE: usize = 64;
/// Most stamp marks drawn along a line preview.
const MAX_MARKS: usize = 400;

/// Line segments around where `px` (`n`×`n`, row-major) reaches `level`, in
/// -1..1 tip coordinates (y down, as the stamp samples the tip).
fn outline(px: &[u8], n: usize, level: u8) -> Vec<[Vec2; 2]> {
    let at = |x: usize, y: usize| px[y * n + x] as f32;
    let q = |x: f32, y: f32| Vec2::new((x + 0.5) / n as f32 * 2.0 - 1.0, (y + 0.5) / n as f32 * 2.0 - 1.0);
    let l = level as f32;
    let cut = |a: f32, b: f32| ((l - a) / (b - a)).clamp(0.0, 1.0);
    let mut out = Vec::new();
    for y in 0..n - 1 {
        for x in 0..n - 1 {
            let c = [at(x, y), at(x + 1, y), at(x + 1, y + 1), at(x, y + 1)];
            let case = c.iter().enumerate().fold(0, |k, (i, &v)| if v >= l { k | 1 << i } else { k });
            let (fx, fy) = (x as f32, y as f32);
            let e = [
                q(fx + cut(c[0], c[1]), fy),
                q(fx + 1.0, fy + cut(c[1], c[2])),
                q(fx + cut(c[3], c[2]), fy + 1.0),
                q(fx, fy + cut(c[0], c[3])),
            ];
            let segs: &[(usize, usize)] = match case {
                1 | 14 => &[(3, 0)],
                2 | 13 => &[(0, 1)],
                3 | 12 => &[(3, 1)],
                4 | 11 => &[(1, 2)],
                5 => &[(3, 0), (1, 2)],
                6 | 9 => &[(0, 2)],
                7 | 8 => &[(3, 2)],
                10 => &[(0, 1), (2, 3)],
                _ => &[],
            };
            out.extend(segs.iter().map(|&(a, b)| [e[a], e[b]]));
        }
    }
    out
}

/// A closed ring around the tip's center at `radius` (tip units).
fn ring(radius: f32, segments: usize) -> Vec<[Vec2; 2]> {
    let at = |k: usize| Vec2::from_angle(k as f32 / segments as f32 * std::f32::consts::TAU) * radius;
    (0..segments).map(|k| [at(k), at(k + 1)]).collect()
}

/// Where one stamp lands, for laying its outline (tip units, -1..1) there.
enum Footprint {
    /// Screen points around `center`, `radius` points per tip unit.
    Screen { center: Pos2, radius: f32 },
    /// A disc in the surface's tangent plane (world units), as `stamp_surface` paints.
    Surface { center: Vec3, normal: Vec3, x: Vec3, radius: f32 },
    /// A disc in texture space, as `stamp_uv` paints; `tris` are the edited
    /// set's triangles whose UVs reach it.
    Uv { center: Vec2, radius: f32, world_radius: f32, tris: Vec<u32> },
}

#[derive(Default)]
pub(super) struct BrushPreview {
    /// The traced outline of a brush tip.
    traced: Option<(usize, Vec<[Vec2; 2]>)>,
}

impl PainterApp {
    /// A big turned square tip in `projection`, with no recovery prompt in
    /// the way (offscreen UI tests).
    #[cfg(test)]
    pub(crate) fn test_brush(&mut self, projection: BrushProjection) {
        self.recovery = None;
        self.brush.projection = projection;
        self.brush.tip = Some(0);
        self.brush.angle = 30.0;
        self.brush.size = 260.0;
    }

    /// Where a stamp at view point `p` lands, placed as `resolve_stamps` places it.
    fn footprint(&self, kind: ViewKind, rect: Rect, p: Pos2) -> Footprint {
        let screen = Footprint::Screen { center: p, radius: self.brush.size * 0.5 };
        if kind != ViewKind::V3d || self.brush.projection == BrushProjection::Screen {
            return screen;
        }
        let size = Vec2::new(self.views.view3d.size[0] as f32, self.views.view3d.size[1] as f32);
        let at = Vec2::new((p.x - rect.min.x) * self.ppp, (p.y - rect.min.y) * self.ppp);
        let (o, d) = self.cam.ray(at, size);
        // Off the mesh nothing gets paint; the outline stays on the screen.
        let Some(hit) = self.bvh.raycast(o, d) else { return screen };
        let eye = self.cam.eye();
        let fwd = (self.cam.target - eye).normalize();
        let px_world = 2.0 * (self.cam.fov_y * 0.5).tan() / size.y.max(1.0);
        let r = self.brush.size * 0.5 * self.ppp * (hit.pos - eye).dot(fwd).max(1e-4) * px_world;
        let (n, uv, uv_scale) = super::surface_at(&self.mesh, hit.tri, hit.bary);
        if self.brush.projection == BrushProjection::Surface {
            let right = self.cam.basis().0;
            let x = (right - n * right.dot(n)).try_normalize().unwrap_or_else(|| n.any_orthonormal_vector());
            return Footprint::Surface { center: hit.pos, normal: n, x, radius: r };
        }
        let ruv = r * uv_scale;
        let (lo, hi) = (uv - Vec2::splat(ruv * 1.5), uv + Vec2::splat(ruv * 1.5));
        let uv_of = |t: u32, k: usize| Vec2::from(self.mesh.vertices[self.mesh.indices[t as usize * 3 + k] as usize].uv);
        // The set's range is in the index buffer: three indices per triangle.
        let span = self.engine.triangles();
        let tris = (span.start / 3..span.end / 3)
            .filter(|&t| {
                let (a, b, c) = (uv_of(t, 0), uv_of(t, 1), uv_of(t, 2));
                let (tlo, thi) = (a.min(b).min(c), a.max(b).max(c));
                tlo.x <= hi.x && tlo.y <= hi.y && thi.x >= lo.x && thi.y >= lo.y
            })
            .collect();
        Footprint::Uv { center: uv, radius: ruv, world_radius: r, tris }
    }

    /// The mesh point at texture coordinate `uv`, among `tris`.
    fn point_at_uv(&self, tris: &[u32], uv: Vec2) -> Option<Vec3> {
        let corner = |t: u32, k: usize| &self.mesh.vertices[self.mesh.indices[t as usize * 3 + k] as usize];
        tris.iter().find_map(|&t| {
            let (a, b, c) = (Vec2::from(corner(t, 0).uv), Vec2::from(corner(t, 1).uv), Vec2::from(corner(t, 2).uv));
            let d = (b - a).perp_dot(c - a);
            if d.abs() < 1e-12 {
                return None;
            }
            let w1 = (uv - a).perp_dot(c - a) / d;
            let w2 = (b - a).perp_dot(uv - a) / d;
            let w0 = 1.0 - w1 - w2;
            (w0 >= -1e-5 && w1 >= -1e-5 && w2 >= -1e-5)
                .then(|| Vec3::from(corner(t, 0).pos) * w0 + Vec3::from(corner(t, 1).pos) * w1 + Vec3::from(corner(t, 2).pos) * w2)
        })
    }

    /// The brush's outline for a stamp at view point `p`: its tip's shape (or
    /// the round brush's circle and hardness ring), laid where the stamp lands.
    pub(super) fn draw_brush_outline(&mut self, painter: &egui::Painter, rect: Rect, kind: ViewKind, p: Pos2) {
        let (shape, inner) = match self.brush.tip {
            None => (ring(1.0, 64), (self.brush.hardness > 0.05).then(|| ring(self.brush.hardness, 48))),
            Some(tip) => {
                if self.brush_preview.traced.as_ref().is_none_or(|(t, _)| *t != tip) {
                    let px = crate::brushes::BRUSH_ALPHAS[tip].render(TRACE as u32);
                    self.brush_preview.traced = Some((tip, outline(&px, TRACE, 96)));
                }
                // The tip's reach, faint: what the stamp can cover at most.
                (self.brush_preview.traced.as_ref().map_or_else(Vec::new, |(_, s)| s.clone()), Some(ring(1.0, 64)))
            }
        };
        let footprint = self.footprint(kind, rect, p);
        let (s, c) = self.brush.angle.to_radians().sin_cos();
        let turn = |q: Vec2| Vec2::new(q.x * c - q.y * s, q.x * s + q.y * c);
        let ppp = self.ppp;
        let to_ui = |w: Vec3| self.to_view(w).map(|v| rect.min + vec2(v.x, v.y) / ppp);
        // A point of the outline on screen, with the world point under it (to
        // break segments that jump across UV seams).
        let place = |q: Vec2| -> Option<(Pos2, Vec3)> {
            let off = turn(q);
            match &footprint {
                Footprint::Screen { center, radius } => Some((*center + vec2(off.x, off.y) * *radius, Vec3::ZERO)),
                Footprint::Surface { center, normal, x, radius } => {
                    let y = x.cross(*normal);
                    let w = *center + (*x * off.x + y * off.y) * *radius;
                    // Onto the surface under the disc, within the stamp's slab.
                    let hit = self.bvh.raycast(w + *normal * *radius, -*normal).filter(|h| h.pos.distance(w) <= *radius * 2.0)?;
                    Some((to_ui(hit.pos)?, hit.pos))
                }
                Footprint::Uv { center, radius, tris, .. } => {
                    let w = self.point_at_uv(tris, *center + off * *radius)?;
                    Some((to_ui(w)?, w))
                }
            }
        };
        let gap = match &footprint {
            Footprint::Uv { world_radius, .. } => *world_radius * 0.5,
            _ => f32::MAX,
        };
        let lines = |segs: &[[Vec2; 2]]| -> Vec<[Pos2; 2]> {
            segs.iter()
                .filter_map(|seg| {
                    let (a, b) = (place(seg[0])?, place(seg[1])?);
                    (a.1.distance(b.1) <= gap).then_some([a.0, b.0])
                })
                .collect()
        };
        let main = lines(&shape);
        for l in &main {
            painter.line_segment(*l, Stroke::new(2.5, Color32::from_black_alpha(120)));
        }
        for l in &main {
            painter.line_segment(*l, Stroke::new(1.0, Color32::from_white_alpha(220)));
        }
        if let Some(inner) = inner {
            let alpha = if self.brush.tip.is_some() { 40 } else { 70 };
            for l in lines(&inner) {
                painter.line_segment(l, Stroke::new(1.0, Color32::from_white_alpha(alpha)));
            }
        }
    }

    /// Directions (view pixels, unit length) a Ctrl+Shift line snaps to from `from`.
    fn snap_directions(&self, kind: ViewKind, from: Vec2) -> Vec<Vec2> {
        let mut dirs: Vec<Vec2> = (0..4).map(|k| Vec2::from_angle(k as f32 * std::f32::consts::FRAC_PI_4)).collect();
        if kind != ViewKind::V3d {
            return dirs;
        }
        let size = Vec2::new(self.views.view3d.size[0] as f32, self.views.view3d.size[1] as f32);
        let (o, d) = self.cam.ray(from, size);
        let Some(hit) = self.bvh.raycast(o, d) else { return dirs };
        let corner = |k: usize| Vec3::from(self.mesh.vertices[self.mesh.indices[hit.tri as usize * 3 + k] as usize].pos);
        let edges = [corner(1) - corner(0), corner(2) - corner(1), corner(0) - corner(2)];
        let reach = (hit.pos - self.cam.eye()).length() * 0.05;
        for axis in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().chain(edges.map(|e| e.normalize_or_zero())) {
            if let (Some(a), Some(b)) = (self.to_view(hit.pos), self.to_view(hit.pos + axis * reach)) {
                // An axis pointing at the camera has no direction on screen.
                if let Some(dir) = (b - a).try_normalize().filter(|_| a.distance(b) > 2.0) {
                    dirs.push(dir);
                }
            }
        }
        dirs
    }

    /// Where a Shift line from `from` to the cursor `to` ends (view pixels),
    /// snapped to the nearest direction with `snap`.
    pub(super) fn line_end(&self, kind: ViewKind, from: Vec2, to: Vec2, snap: bool) -> Vec2 {
        let delta = to - from;
        if !snap || delta.length() < 1.0 {
            return to;
        }
        let best = self.snap_directions(kind, from).into_iter().max_by(|a, b| a.dot(delta).abs().total_cmp(&b.dot(delta).abs()));
        best.map_or(to, |d| from + d * d.dot(delta))
    }

    /// The Shift line about to be painted: from the last stroke's end to the
    /// cursor, a mark at each stamp, the brush outline where it ends.
    pub(super) fn draw_line_preview(&mut self, painter: &egui::Painter, rect: Rect, kind: ViewKind, from: Vec2, to: Vec2) {
        let ppp = self.ppp;
        let ui = |v: Vec2| rect.min + vec2(v.x, v.y) / ppp;
        let (a, b) = (ui(from), ui(to));
        painter.line_segment([a, b], Stroke::new(3.0, Color32::from_black_alpha(120)));
        painter.line_segment([a, b], Stroke::new(1.0, Color32::from_white_alpha(200)));
        let dist = from.distance(to);
        let radius = self.brush.size * 0.5 * ppp;
        let step = (self.brush.spacing * radius * 2.0).max(1.0).max(dist / MAX_MARKS as f32);
        if dist >= 1.0 {
            let dir = (to - from) / dist;
            let marks = (dist / step) as usize;
            // Few stamps: each one's outline; many: a dot per stamp.
            for k in 1..=marks {
                let at = ui(from + dir * step * k as f32);
                if marks <= 24 {
                    self.draw_brush_outline(painter, rect, kind, at);
                } else {
                    painter.circle_filled(at, 1.5, Color32::from_white_alpha(200));
                }
            }
        }
        painter.circle_filled(a, 3.0, Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disc_outline_is_a_closed_ring_at_its_radius() {
        let n = 32;
        let px: Vec<u8> = (0..n * n)
            .map(|i| {
                let q = Vec2::new(((i % n) as f32 + 0.5) / n as f32 * 2.0 - 1.0, ((i / n) as f32 + 0.5) / n as f32 * 2.0 - 1.0);
                if q.length() < 0.5 { 255 } else { 0 }
            })
            .collect();
        let segs = outline(&px, n, 128);
        assert!(segs.len() > 20);
        for s in &segs {
            for p in s {
                assert!((p.length() - 0.5).abs() < 0.08, "point {p} off the circle");
            }
        }
    }
}

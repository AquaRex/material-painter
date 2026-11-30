//! Decals: fill layers projected from a plane in the scene onto the surface
//! under it (`Projection::Decal`), like a planar projection in other painters.
//! An image dropped on the 3D view lands as one where it was dropped. The
//! selected decal shows a gizmo in the 3D view: move (W) along an axis or a
//! plane, or drag its center to slide it over the surface; rotate (E) on its
//! rings; scale (R) its width, height, depth or all together. Shift snaps
//! rotation to 15° and scale to tenths. Holding D and dragging also slides it
//! over the surface; right-drag with D scales and turns it.

use super::{PainterApp, ViewKind, labeled, slider, theme};
use crate::engine::{Content, Decal, FillParams, ImageSource, MatValues, OPACITY, Projection, channels4};
use crate::undo::StrokeTarget;
use eframe::egui;
use egui::{Color32, Pos2, Rect, Stroke, vec2};
use glam::{Mat3, Quat, Vec2, Vec3};
use std::path::Path;

/// A new decal's height, as a fraction of the view's height where it lands.
const VIEW_FRACTION: f32 = 0.3;
/// Gizmo arm length, in points on screen.
const ARM: f32 = 90.0;
/// How near (points) the pointer must be to grab a handle.
const GRAB: f32 = 9.0;
const ROTATE_SNAP: f32 = 15.0;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GizmoMode {
    #[default]
    Move,
    Rotate,
    Scale,
}

impl GizmoMode {
    const ALL: [GizmoMode; 3] = [GizmoMode::Move, GizmoMode::Rotate, GizmoMode::Scale];
    fn label(self) -> &'static str {
        match self {
            GizmoMode::Move => "Move (W)",
            GizmoMode::Rotate => "Rotate (E)",
            GizmoMode::Scale => "Scale (R)",
        }
    }
}

/// A part of the gizmo. Axes are the decal's own: 0 right, 1 up, 2 normal.
#[derive(Clone, Copy, PartialEq)]
enum Handle {
    /// Slides the decal over the surface under the pointer.
    Center,
    Axis(usize),
    /// The plane across the two axes other than this one.
    Plane(usize),
    Ring(usize),
    /// Scales width, height and depth together.
    Uniform,
}

#[derive(Clone, Copy)]
struct Drag {
    handle: Handle,
    decal: Decal,
    rotation: f32,
    /// The pointer when the drag began (view pixels).
    start: Vec2,
    /// Where the drag began on the handle's plane.
    grip: Vec3,
    /// Where the drag began along the handle's axis.
    along: f32,
}

#[derive(Default)]
pub(super) struct DecalGizmo {
    pub mode: GizmoMode,
    drag: Option<Drag>,
    hover: Option<Handle>,
}

/// The decal's axes (right, up, normal), unit length, `rotation` applied.
fn frame(d: &Decal, rotation: f32) -> [Vec3; 3] {
    let (right, up) = d.axes(rotation);
    [right, up, right.cross(up)]
}

/// The point on the line `c + s·a` closest to the ray `o + t·d`, as `s`.
fn line_param(c: Vec3, a: Vec3, o: Vec3, d: Vec3) -> Option<f32> {
    let b = a.dot(d);
    let denom = 1.0 - b * b;
    if denom < 1e-4 {
        return None;
    }
    let w = c - o;
    Some((b * d.dot(w) - a.dot(w)) / denom)
}

/// Where the ray `o + t·d` meets the plane through `c` facing `n`.
fn plane_hit(c: Vec3, n: Vec3, o: Vec3, d: Vec3) -> Option<Vec3> {
    let dn = d.dot(n);
    if dn.abs() < 1e-3 {
        return None;
    }
    let t = (c - o).dot(n) / dn;
    (t > 0.0).then(|| o + d * t)
}

fn axis_color(i: usize) -> Color32 {
    [Color32::from_rgb(235, 80, 80), Color32::from_rgb(110, 210, 90), Color32::from_rgb(80, 140, 255)][i]
}

const HOT: Color32 = Color32::from_rgb(255, 210, 60);

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn inside(p: Vec2, quad: &[Vec2; 4]) -> bool {
    let side = |a: Vec2, b: Vec2| (b - a).perp_dot(p - a);
    let s: Vec<f32> = (0..4).map(|i| side(quad[i], quad[(i + 1) % 4])).collect();
    s.iter().all(|&v| v >= 0.0) || s.iter().all(|&v| v <= 0.0)
}

impl PainterApp {
    /// The surface point and its normal (facing the camera) under a 3D view pixel.
    fn surface_at(&self, at: Vec2) -> Option<(Vec3, Vec3)> {
        let (o, d) = self.cam.ray(at, self.view3d_size());
        let hit = self.bvh.raycast(o, d)?;
        let i = hit.tri as usize * 3;
        let n: Vec3 = (0..3).map(|k| Vec3::from(self.mesh.vertices[self.mesh.indices[i + k] as usize].normal) * hit.bary[k]).sum();
        let n = n.try_normalize().unwrap_or(-d);
        Some((hit.pos, if n.dot(d) > 0.0 { -n } else { n }))
    }

    fn view3d_size(&self) -> Vec2 {
        Vec2::new(self.views.view3d.size[0] as f32, self.views.view3d.size[1] as f32)
    }

    /// A world point in 3D view pixels.
    pub(super) fn to_view(&self, w: Vec3) -> Option<Vec2> {
        let size = self.view3d_size();
        let clip = self.cam.view_proj(size.x / size.y.max(1.0)) * w.extend(1.0);
        if clip.w <= 1e-5 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(Vec2::new((ndc.x + 1.0) * 0.5 * size.x, (1.0 - ndc.y) * 0.5 * size.y))
    }

    /// The selected layer's decal, if it's a visible decal fill.
    fn decal(&self) -> Option<(Decal, f32)> {
        let l = self.engine.layers.get(self.selected)?;
        match &l.content {
            Content::Fill(f) if f.projection == Projection::Decal && l.visible => Some((f.decal, f.rotation)),
            _ => None,
        }
    }

    /// The other selected layers that are decals.
    fn other_decals(&self) -> Vec<usize> {
        self.selection()
            .into_iter()
            .filter(|&i| i != self.selected && matches!(&self.engine.layers[i].content, Content::Fill(f) if f.projection == Projection::Decal))
            .collect()
    }

    /// Sets the main decal, and moves the other selected decals with it:
    /// `rigid`, the way the main one moved, turned and scaled (about its
    /// center), as one piece; otherwise (slid over the surface) by the same offset.
    fn set_decal(&mut self, decal: Decal, rotation: f32, rigid: bool) {
        if let Some((old, old_rotation)) = self.decal() {
            let to_mat = |f: [Vec3; 3]| Mat3::from_cols(f[0], f[1], f[2]);
            let turn = to_mat(frame(&decal, rotation)) * to_mat(frame(&old, old_rotation)).transpose();
            let (from, to) = (Vec3::from(old.center), Vec3::from(decal.center));
            let ratio = |a: f32, b: f32| a / b.max(1e-6);
            let (k_size, k_aspect, k_depth) = (ratio(decal.size, old.size), ratio(decal.aspect, old.aspect), ratio(decal.depth, old.depth));
            for i in self.other_decals() {
                let Content::Fill(f) = &mut self.engine.layers[i].content else { continue };
                let c = Vec3::from(f.decal.center);
                if rigid {
                    let [right, up, normal] = frame(&f.decal, f.rotation).map(|a| turn * a);
                    // Stored as the up its own rotation turns from (see `Decal::axes`).
                    let (s, co) = f.rotation.to_radians().sin_cos();
                    f.decal.normal = normal.to_array();
                    f.decal.up = (up * co - right * s).to_array();
                    f.decal.center = (to + turn * (c - from)).to_array();
                } else {
                    f.decal.center = (c + to - from).to_array();
                }
                f.decal.size = (f.decal.size * k_size).clamp(1e-3, 100.0);
                f.decal.aspect = (f.decal.aspect * k_aspect).clamp(1e-3, 1e3);
                f.decal.depth = (f.decal.depth * k_depth).clamp(1e-3, 100.0);
            }
        }
        if let Some(Content::Fill(f)) = self.engine.layers.get_mut(self.selected).map(|l| &mut l.content) {
            f.decal = decal;
            f.rotation = rotation;
            self.engine.mark_dirty();
        }
    }

    /// The gizmo's arm length in world units: `ARM` points on screen at the decal.
    fn arm(&self, center: Vec3) -> f32 {
        let px_world = 2.0 * (center - self.cam.eye()).length() * (self.cam.fov_y * 0.5).tan() / self.view3d_size().y.max(1.0);
        ARM * self.ppp * px_world
    }

    /// Adds an image as a decal at a 3D view pixel (`None`: the middle of the view).
    /// `mask`: the image only cuts the decal out (a logo to color with the layer's material).
    pub(super) fn place_decal(&mut self, path: &Path, at: Option<Vec2>, mask: bool) {
        let at = at.unwrap_or(self.view3d_size() * 0.5);
        let Some((center, normal)) = self.surface_at(at) else {
            self.status = "Drop the image on the mesh to place a decal there.".into();
            return;
        };
        // The decal goes on the texture set it was dropped on.
        if let Some(k) = self.set_under(ViewKind::V3d, at) {
            self.switch_set(k);
        }
        let img = self.engine.shared_fill_image(path).and_then(|img| match mask {
            true => self.engine.decode_channel_image_from(OPACITY, img.name, img.encoded, ImageSource::Auto),
            false => Ok(img),
        });
        let img = match img {
            Ok(img) => img,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let size = 2.0 * (center - self.cam.eye()).length() * (self.cam.fov_y * 0.5).tan() * VIEW_FRACTION;
        let decal = Decal {
            center: center.to_array(),
            normal: normal.to_array(),
            up: self.cam.basis().1.to_array(),
            size,
            aspect: img.tex.width as f32 / img.tex.height.max(1) as f32,
            depth: size * 0.5,
            mask,
            invert: false,
        };
        let fill = FillParams {
            mat: MatValues { enabled: channels4([true, false, false, false]), ..Default::default() },
            projection: Projection::Decal,
            decal,
            ..Default::default()
        };
        let name = path.file_stem().map_or("Decal".into(), |s| s.to_string_lossy().into_owned());
        self.undo.begin_group(format!("Add decal {name}"));
        let idx = self.engine.add_fill_layer(self.engine.layers.len(), None, name, fill, &mut self.undo);
        self.engine.set_fill_image(idx, 0, Some(img), &mut self.undo);
        self.undo.end_group();
        self.selected = idx;
        self.target = StrokeTarget::Content;
        self.status = "Decal placed. Drag the gizmo to move it: W moves, E rotates, R scales.".into();
    }

    /// Places a test image as a decal in the middle of the 3D view, its gizmo
    /// in `mode` (offscreen UI tests).
    #[cfg(test)]
    pub(crate) fn test_place_decal(&mut self, mode: GizmoMode) {
        if self.decal().is_none() {
            let path = std::env::temp_dir().join("material-painter-test-decal.png");
            image::RgbaImage::from_fn(256, 128, |x, y| image::Rgba([255, (x / 2) as u8, (y * 2) as u8, if (x / 32 + y / 32) % 2 == 0 { 255 } else { 0 }]))
                .save(&path)
                .expect("test image saves");
            self.place_decal(&path, None, false);
        }
        self.decal_gizmo.mode = mode;
    }

    /// W, E and R pick the gizmo's mode while a decal is selected, ahead of
    /// the app's own shortcuts on those keys (W: wireframe).
    pub(super) fn decal_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.decal().is_none() || self.workspace != super::Workspace::Paint {
            return;
        }
        ctx.input_mut(|i| {
            for (key, mode) in [(egui::Key::W, GizmoMode::Move), (egui::Key::E, GizmoMode::Rotate), (egui::Key::R, GizmoMode::Scale)] {
                if i.consume_key(egui::Modifiers::NONE, key) {
                    self.decal_gizmo.mode = mode;
                }
            }
        });
    }

    /// The decal's gizmo takes the 3D view instead of the brush: a decal layer
    /// is selected and its content (not its mask) is the target.
    pub(super) fn decal_owns_view(&self, kind: ViewKind) -> bool {
        kind == ViewKind::V3d && self.workspace == super::Workspace::Paint && self.target == StrokeTarget::Content && self.decal().is_some()
    }

    /// Sliding (drag) or scaling and turning (right-drag) the selected decal
    /// while D is held over the 3D view; true while it takes the input.
    pub(super) fn decal_input(&mut self, ui: &egui::Ui, kind: ViewKind, rect: Rect, resp: &egui::Response) -> bool {
        if kind != ViewKind::V3d || !resp.hovered() || ui.ctx().egui_wants_keyboard_input() {
            return false;
        }
        let Some((mut d, mut rotation)) = self.decal() else { return false };
        let (held, delta) = ui.input(|i| (i.key_down(egui::Key::D), i.pointer.delta()));
        if !held {
            return false;
        }
        if resp.dragged_by(egui::PointerButton::Primary)
            && let Some(p) = resp.interact_pointer_pos()
        {
            let at = Vec2::new((p.x - rect.min.x) * self.ppp, (p.y - rect.min.y) * self.ppp);
            if let Some((center, normal)) = self.surface_at(at) {
                d.center = center.to_array();
                d.normal = normal.to_array();
                self.set_decal(d, rotation, false);
            }
        } else if resp.dragged_by(egui::PointerButton::Secondary) {
            let k = (-delta.y * 0.01).exp();
            d.size = (d.size * k).clamp(1e-3, 100.0);
            d.depth = (d.depth * k).clamp(1e-3, 100.0);
            rotation = (rotation + delta.x * 0.4 + 180.0).rem_euclid(360.0) - 180.0;
            self.set_decal(d, rotation, true);
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
        true
    }

    /// The gizmo's handles under a view pixel, nearest first.
    fn handle_at(&self, d: &Decal, rotation: f32, px: Vec2) -> Option<Handle> {
        let c = Vec3::from(d.center);
        let cs = self.to_view(c)?;
        let ax = frame(d, rotation);
        let arm = self.arm(c);
        let grab = GRAB * self.ppp;
        let tip = |i: usize| self.to_view(c + ax[i] * arm);
        match self.decal_gizmo.mode {
            GizmoMode::Move => {
                if px.distance(cs) <= grab {
                    return Some(Handle::Center);
                }
                for i in 0..3 {
                    if let Some(q) = self.plane_quad(c, &ax, arm, i)
                        && inside(px, &q)
                    {
                        return Some(Handle::Plane(i));
                    }
                }
                (0..3)
                    .filter_map(|i| tip(i).map(|t| (i, seg_dist(px, cs, t))))
                    .filter(|&(_, dist)| dist <= grab)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| Handle::Axis(i))
            }
            GizmoMode::Rotate => (0..3)
                .filter_map(|i| {
                    let ring = self.ring(c, &ax, arm, i);
                    ring.windows(2).map(|w| seg_dist(px, w[0], w[1])).min_by(f32::total_cmp).map(|dist| (i, dist))
                })
                .filter(|&(_, dist)| dist <= grab)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| Handle::Ring(i)),
            GizmoMode::Scale => {
                if px.distance(cs) <= grab {
                    return Some(Handle::Uniform);
                }
                (0..3)
                    .filter_map(|i| tip(i).map(|t| (i, px.distance(t).min(seg_dist(px, cs, t) + grab * 0.5))))
                    .filter(|&(_, dist)| dist <= grab)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| Handle::Axis(i))
            }
        }
    }

    /// The small square for dragging across the plane of the two axes other than `i`.
    fn plane_quad(&self, c: Vec3, ax: &[Vec3; 3], arm: f32, i: usize) -> Option<[Vec2; 4]> {
        let (a, b) = (ax[(i + 1) % 3] * arm, ax[(i + 2) % 3] * arm);
        let (lo, hi) = (0.25, 0.45);
        Some([self.to_view(c + a * lo + b * lo)?, self.to_view(c + a * hi + b * lo)?, self.to_view(c + a * hi + b * hi)?, self.to_view(c + a * lo + b * hi)?])
    }

    /// The rotation ring around axis `i`, in view pixels (closed).
    fn ring(&self, c: Vec3, ax: &[Vec3; 3], arm: f32, i: usize) -> Vec<Vec2> {
        let (a, b) = (ax[(i + 1) % 3], ax[(i + 2) % 3]);
        (0..=64)
            .filter_map(|k| {
                let t = k as f32 / 64.0 * std::f32::consts::TAU;
                self.to_view(c + (a * t.cos() + b * t.sin()) * arm)
            })
            .collect()
    }

    /// Grabbing and dragging the gizmo; true while it takes the input.
    pub(super) fn decal_gizmo_input(&mut self, ui: &egui::Ui, cursor: Option<Vec2>, pressed: bool, down: bool) -> bool {
        let Some((d, rotation)) = self.decal().filter(|_| self.workspace == super::Workspace::Paint) else {
            self.decal_gizmo.drag = None;
            self.decal_gizmo.hover = None;
            return false;
        };
        let shift = ui.input(|i| i.modifiers.shift);
        if let Some(drag) = self.decal_gizmo.drag {
            if !down {
                self.decal_gizmo.drag = None;
                return true;
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(px) = cursor
                && let Some((d, rotation)) = self.dragged(&drag, px, shift)
            {
                // Sliding over the surface moves the others by the same offset; the rest moves them as one piece.
                self.set_decal(d, rotation, drag.handle != Handle::Center);
            }
            return true;
        }
        let Some(px) = cursor else {
            self.decal_gizmo.hover = None;
            return false;
        };
        self.decal_gizmo.hover = self.handle_at(&d, rotation, px);
        let Some(handle) = self.decal_gizmo.hover else { return false };
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        if pressed {
            let c = Vec3::from(d.center);
            let ax = frame(&d, rotation);
            let (o, dir) = self.cam.ray(px, self.view3d_size());
            let grip = match handle {
                Handle::Axis(i) => line_param(c, ax[i], o, dir).map(|s| (c, s)),
                Handle::Plane(i) => plane_hit(c, ax[i], o, dir).map(|hit| (hit, 0.0)),
                _ => Some((c, 0.0)),
            };
            if let Some((grip, along)) = grip {
                self.decal_gizmo.drag = Some(Drag { handle, decal: d, rotation, start: px, grip, along });
            }
        }
        true
    }

    /// The decal after dragging a handle to view pixel `px`.
    fn dragged(&self, drag: &Drag, px: Vec2, shift: bool) -> Option<(Decal, f32)> {
        let mut d = drag.decal;
        let rotation = drag.rotation;
        let c0 = Vec3::from(d.center);
        let ax = frame(&d, rotation);
        let (o, dir) = self.cam.ray(px, self.view3d_size());
        let snap = |k: f32| if shift { ((k * 10.0).round() / 10.0).max(0.1) } else { k.max(0.01) };
        match (self.decal_gizmo.mode, drag.handle) {
            (_, Handle::Center) => {
                let (center, normal) = self.surface_at(px)?;
                d.center = center.to_array();
                d.normal = normal.to_array();
            }
            (GizmoMode::Move, Handle::Axis(i)) => {
                let s = line_param(c0, ax[i], o, dir)?;
                d.center = (c0 + ax[i] * (s - drag.along)).to_array();
            }
            (_, Handle::Plane(i)) => {
                let hit = plane_hit(c0, ax[i], o, dir)?;
                d.center = (c0 + hit - drag.grip).to_array();
            }
            (_, Handle::Ring(i)) => {
                let cs = self.to_view(c0)?;
                // Screen angles counter-clockwise (view pixels run down).
                let angle = |p: Vec2| (-(p.y - cs.y)).atan2(p.x - cs.x);
                let mut turn = (angle(px) - angle(drag.start)).to_degrees();
                turn = (turn + 180.0).rem_euclid(360.0) - 180.0;
                // Turning counter-clockwise on screen turns about the axis towards the viewer.
                if ax[i].dot(self.cam.eye() - c0) < 0.0 {
                    turn = -turn;
                }
                if shift {
                    turn = (turn / ROTATE_SNAP).round() * ROTATE_SNAP;
                }
                let q = Quat::from_axis_angle(ax[i], turn.to_radians());
                let (right, up, normal) = (q * ax[0], q * ax[1], q * ax[2]);
                // Keep the Rotation slider's value: store the up it turns from.
                let (s, cr) = rotation.to_radians().sin_cos();
                d.normal = normal.to_array();
                d.up = (up * cr - right * s).to_array();
            }
            (GizmoMode::Scale, Handle::Axis(i)) => {
                let s = line_param(c0, ax[i], o, dir)?;
                let k = snap(s / drag.along.max(self.arm(c0) * 0.1));
                let width = d.size * d.aspect;
                match i {
                    0 => d.aspect = (width * k / d.size).clamp(1e-3, 1e3),
                    1 => {
                        d.size = (d.size * k).clamp(1e-3, 100.0);
                        d.aspect = (width / d.size).clamp(1e-3, 1e3);
                    }
                    _ => d.depth = (d.depth * k).clamp(1e-3, 100.0),
                }
            }
            (_, Handle::Uniform) => {
                let cs = self.to_view(c0)?;
                let k = snap(px.distance(cs) / drag.start.distance(cs).max(1.0));
                d.size = (d.size * k).clamp(1e-3, 100.0);
                d.depth = (d.depth * k).clamp(1e-3, 100.0);
            }
            (_, Handle::Axis(_)) => return None,
        }
        Some((d, rotation))
    }

    /// The selected decal's projection box and gizmo over the 3D view.
    pub(super) fn draw_decal(&self, painter: &egui::Painter, kind: ViewKind, rect: Rect) {
        if kind != ViewKind::V3d || self.workspace != super::Workspace::Paint {
            return;
        }
        let Some((d, rotation)) = self.decal() else { return };
        let ppp = self.ppp;
        let ui_at = |w: Vec3| self.to_view(w).map(|p| rect.min + vec2(p.x / ppp, p.y / ppp));
        let to_ui = |p: Vec2| rect.min + vec2(p.x / ppp, p.y / ppp);
        let c = Vec3::from(d.center);
        let ax = frame(&d, rotation);
        let (hw, hh, hd) = (ax[0] * d.size * d.aspect * 0.5, ax[1] * d.size * 0.5, ax[2] * d.depth);

        // The image's rectangle (top edge bright: its up), and the box it projects through.
        let corners = [c - hw + hh, c + hw + hh, c + hw - hh, c - hw - hh];
        if let Some(r) = corners.iter().map(|&w| ui_at(w)).collect::<Option<Vec<Pos2>>>() {
            painter.add(egui::Shape::closed_line(r.clone(), Stroke::new(1.5, theme::ACCENT)));
            painter.line_segment([r[0], r[1]], Stroke::new(3.0, theme::ACCENT));
        }
        let faint = Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.35));
        for side in [hd, -hd] {
            if let Some(r) = corners.iter().map(|&w| ui_at(w + side)).collect::<Option<Vec<Pos2>>>() {
                painter.add(egui::Shape::closed_line(r, faint));
            }
        }
        for w in corners {
            if let (Some(a), Some(b)) = (ui_at(w + hd), ui_at(w - hd)) {
                painter.line_segment([a, b], faint);
            }
        }
        // The other selected decals, which move with this one.
        for i in self.other_decals() {
            let Content::Fill(f) = &self.engine.layers[i].content else { continue };
            let o = &f.decal;
            let [right, up, _] = frame(o, f.rotation);
            let (oc, ow, oh) = (Vec3::from(o.center), right * o.size * o.aspect * 0.5, up * o.size * 0.5);
            if let Some(r) = [oc - ow + oh, oc + ow + oh, oc + ow - oh, oc - ow - oh].iter().map(|&w| ui_at(w)).collect::<Option<Vec<Pos2>>>() {
                painter.add(egui::Shape::closed_line(r.clone(), Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.8))));
                painter.line_segment([r[0], r[1]], Stroke::new(2.0, theme::ACCENT.gamma_multiply(0.8)));
            }
        }

        if self.decal_owns_view(kind) {
            let hint = "Decal · W move · E rotate · R scale · Shift snaps · select its mask to paint it";
            painter.text(rect.left_bottom() + vec2(10.0, -10.0), egui::Align2::LEFT_BOTTOM, hint, egui::FontId::proportional(11.5), Color32::from_white_alpha(170));
        }
        let Some(cs) = self.to_view(c) else { return };
        let arm = self.arm(c);
        let hot = |h: Handle| self.decal_gizmo.drag.map(|g| g.handle).or(self.decal_gizmo.hover) == Some(h);
        let shadow = Stroke::new(4.0, Color32::from_black_alpha(110));
        match self.decal_gizmo.mode {
            GizmoMode::Move | GizmoMode::Scale => {
                let scale = self.decal_gizmo.mode == GizmoMode::Scale;
                for i in 0..3 {
                    let Some(tip) = self.to_view(c + ax[i] * arm) else { continue };
                    let color = if hot(Handle::Axis(i)) { HOT } else { axis_color(i) };
                    let (a, b) = (to_ui(cs), to_ui(tip));
                    painter.line_segment([a, b], shadow);
                    painter.line_segment([a, b], Stroke::new(2.0, color));
                    if scale {
                        painter.rect_filled(Rect::from_center_size(b, vec2(9.0, 9.0)), 0.0, color);
                    } else {
                        let dir = (b - a).normalized();
                        let side = vec2(-dir.y, dir.x) * 5.0;
                        painter.add(egui::Shape::convex_polygon(vec![b + dir * 12.0, b + side, b - side], color, Stroke::NONE));
                    }
                    if !scale && let Some(q) = self.plane_quad(c, &ax, arm, i) {
                        let fill = if hot(Handle::Plane(i)) { HOT.gamma_multiply(0.6) } else { axis_color(i).gamma_multiply(0.35) };
                        painter.add(egui::Shape::convex_polygon(q.iter().map(|&p| to_ui(p)).collect(), fill, Stroke::new(1.0, axis_color(i))));
                    }
                }
                let center = if scale { Handle::Uniform } else { Handle::Center };
                let color = if hot(center) { HOT } else { Color32::WHITE };
                if scale {
                    painter.rect_stroke(Rect::from_center_size(to_ui(cs), vec2(12.0, 12.0)), 0.0, Stroke::new(2.0, color), egui::StrokeKind::Middle);
                } else {
                    painter.circle(to_ui(cs), 6.0, color.gamma_multiply(0.3), Stroke::new(2.0, color));
                }
            }
            GizmoMode::Rotate => {
                for i in 0..3 {
                    let ring: Vec<Pos2> = self.ring(c, &ax, arm, i).into_iter().map(to_ui).collect();
                    let color = if hot(Handle::Ring(i)) { HOT } else { axis_color(i) };
                    painter.add(egui::Shape::line(ring.clone(), shadow));
                    painter.add(egui::Shape::line(ring, Stroke::new(2.0, color)));
                }
            }
        }
    }

    /// The decal's controls in the fill layer's properties; true if one changed.
    /// `source`: the part of the image a mask reads; `change` gets a switch
    /// between colors and mask (it re-reads the image: `Action::DecalMask`).
    pub(super) fn decal_controls(ui: &mut egui::Ui, f: &mut FillParams, mode: &mut GizmoMode, source: ImageSource, change: &mut Option<(Option<ImageSource>, bool)>) -> bool {
        labeled(ui, "Gizmo", |ui| {
            for m in GizmoMode::ALL {
                ui.selectable_value(mode, m, m.label());
            }
        });
        labeled(ui, "Image is", |ui| {
            if ui.selectable_label(!f.decal.mask, "Colors").on_hover_text("The image's own colors, cut out by its alpha").clicked() && f.decal.mask {
                *change = Some((None, false));
            }
            if ui.selectable_label(f.decal.mask, "Mask").on_hover_text("The image only says where the decal shows: the layer's color, roughness and other channels fill that shape. For logos to color over").clicked() && !f.decal.mask {
                *change = Some((Some(ImageSource::Auto), false));
            }
        });
        if f.decal.mask {
            labeled(ui, "Mask from", |ui| {
                egui::ComboBox::from_id_salt("decal_mask_source").selected_text(source.name()).show_ui(ui, |ui| {
                    for s in ImageSource::ALL {
                        if ui.selectable_label(source == s, s.name()).on_hover_text(s.tip()).clicked() && s != source {
                            *change = Some((Some(s), f.decal.invert));
                        }
                    }
                });
            });
            let mut invert = f.decal.invert;
            if labeled(ui, "Invert", |ui| ui.checkbox(&mut invert, "").on_hover_text("Dark parts show the decal instead of light ones").changed()) {
                *change = Some((Some(source), invert));
            }
            ui.label(egui::RichText::new("Set the decal's color and finish in Fill material above.").small().color(theme::TEXT_DIM));
        }
        let mut dirty = labeled(ui, "Size", |ui| {
            ui.add(egui::Slider::new(&mut f.decal.size, 0.01..=10.0).logarithmic(true).max_decimals(3)).changed()
        });
        dirty |= labeled(ui, "Width / height", |ui| {
            ui.add(egui::Slider::new(&mut f.decal.aspect, 0.05..=20.0).logarithmic(true).max_decimals(2)).changed()
        });
        dirty |= labeled(ui, "Depth", |ui| {
            ui.add(egui::Slider::new(&mut f.decal.depth, 0.005..=10.0).logarithmic(true).max_decimals(3))
                .on_hover_text("How far in front of and behind its plane it projects")
                .changed()
        });
        dirty |= slider(ui, "Rotation", &mut f.rotation, -180.0..=180.0);
        ui.label(
            egui::RichText::new("Drag the gizmo in the 3D view. Its center slides it over the surface; Shift snaps. Hold D and drag to slide too.")
                .small()
                .color(theme::TEXT_DIM),
        );
        dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_is_right_handed_and_follows_rotation() {
        let d = Decal::default();
        let [r, u, n] = frame(&d, 0.0);
        assert!(r.distance(Vec3::X) < 1e-5 && u.distance(Vec3::Y) < 1e-5 && n.distance(Vec3::Z) < 1e-5);
        let [r, u, n] = frame(&d, 90.0);
        assert!(n.distance(Vec3::Z) < 1e-5);
        assert!(r.cross(u).distance(n) < 1e-5);
    }

    #[test]
    fn the_axis_param_follows_the_ray() {
        // A ray straight down at x = 2 meets the X axis at s = 2.
        let s = line_param(Vec3::ZERO, Vec3::X, Vec3::new(2.0, 5.0, 0.0), -Vec3::Y).unwrap();
        assert!((s - 2.0).abs() < 1e-5);
        assert!(line_param(Vec3::ZERO, Vec3::X, Vec3::ZERO, Vec3::X).is_none(), "looking down the axis");
    }
}

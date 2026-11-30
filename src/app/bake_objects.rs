//! The Bake workspace's objects: each object of the mesh is either baked with
//! the others or on its own (`BakeSettings::isolated`), so wheels and moving
//! parts get no contact shadows from the body nor cast any on it. Click an
//! object in the 3D view, or its row in the list, to switch it. Objects baked
//! on their own are tinted in the view; the one under the pointer is outlined.

use super::{PainterApp, ViewKind, Workspace, theme};
use crate::bake::base_name;
use crate::viewport::OverlaySlot;
use eframe::egui;
use egui::Color32;
use glam::Vec2;

const ALONE: [u8; 3] = [255, 150, 60];
const HOVER: [u8; 3] = [120, 190, 255];

/// What the object overlay shows, to redraw it only when that changes.
#[derive(Default, PartialEq, Clone)]
pub(super) struct ObjectsShown {
    isolated: Vec<String>,
    hover: Option<String>,
}

#[derive(Default)]
pub(super) struct BakeObjects {
    /// The object (base name) under the pointer in the view, or its row in the list.
    hover: Option<String>,
    shown: Option<ObjectsShown>,
}

impl PainterApp {
    /// The Bake workspace with the mesh's pieces as objects and the first one
    /// baked on its own (offscreen UI tests).
    #[cfg(test)]
    pub(crate) fn test_bake_objects(&mut self) {
        let mesh = std::sync::Arc::make_mut(&mut self.mesh);
        let positions: Vec<glam::Vec3> = mesh.vertices.iter().map(|v| glam::Vec3::from_array(v.pos)).collect();
        let (tri_part, parts) = crate::bake::components(&positions, &mesh.indices);
        mesh.tri_object = tri_part;
        mesh.objects = (0..parts).map(|p| format!("Piece {p}")).collect();
        self.recovery = None;
        self.bake_settings.isolated = vec![base_name(&self.mesh.objects[0])];
        self.set_baking(true);
    }

    pub(super) fn baking(&self) -> bool {
        self.workspace == Workspace::Bake
    }

    /// Enters the Bake workspace, or leaves it for painting.
    pub(super) fn set_baking(&mut self, on: bool) {
        if on {
            self.workspace = Workspace::Bake;
        } else if self.baking() {
            self.workspace = Workspace::Paint;
        }
    }

    /// The mesh's objects, in order: the base name baking matches them by,
    /// and the first object's own name for showing.
    fn object_names(&self) -> Vec<(String, String)> {
        let mut names: Vec<(String, String)> = Vec::new();
        for n in &self.mesh.objects {
            let b = base_name(n);
            if !names.iter().any(|(k, _)| *k == b) {
                names.push((b, n.clone()));
            }
        }
        names
    }

    /// The object (base name) of a triangle.
    fn object_of(&self, tri: u32) -> Option<String> {
        let o = *self.mesh.tri_object.get(tri as usize)?;
        self.mesh.objects.get(o as usize).map(|n| base_name(n))
    }

    fn toggle_isolated(&mut self, name: &str) {
        let list = &mut self.bake_settings.isolated;
        match list.iter().position(|n| n == name) {
            Some(i) => {
                list.remove(i);
            }
            None => list.push(name.to_owned()),
        }
    }

    /// Clicking an object in the Bake workspace's 3D view switches it between
    /// baked with the others and on its own. Takes every click: nothing
    /// paints here.
    pub(super) fn bake_object_input(&mut self, cursor: Option<Vec2>, resp: &egui::Response) {
        let under = cursor.and_then(|at| self.pick_triangle(ViewKind::V3d, at)).and_then(|(t, _)| self.object_of(t));
        if self.mesh.objects.len() < 2 {
            return;
        }
        if under.is_some() {
            resp.ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked_by(egui::PointerButton::Primary)
            && let Some(name) = &under
        {
            self.toggle_isolated(name);
        }
        if resp.hovered() {
            self.bake_objects.hover = under;
        }
    }

    /// The objects list on the left of the Bake workspace.
    pub(super) fn bake_objects_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("OBJECTS").small().color(theme::TEXT_DIM));
        let names = self.object_names();
        if names.len() < 2 {
            ui.label(egui::RichText::new("This mesh is a single object. Import a model made of separate objects to bake some on their own.").color(theme::TEXT_DIM));
            return;
        }
        ui.label(
            egui::RichText::new("Click an object in the view, or untick it here, to bake it on its own: no contact shadows from or onto the others. For wheels and moving parts.")
                .small()
                .color(theme::TEXT_DIM),
        );
        if self.bake_settings.high_poly.is_some() {
            ui.label(egui::RichText::new("High-poly objects with the same name follow.").small().color(theme::TEXT_DIM));
        }
        ui.add_space(4.0);
        let mut hovered = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - 30.0).show(ui, |ui| {
            for (name, shown) in &names {
                let alone = self.bake_settings.isolated.contains(name);
                let mut with_others = !alone;
                let text = if alone {
                    egui::RichText::new(format!("{shown}  · on its own")).color(Color32::from_rgb(ALONE[0], ALONE[1], ALONE[2]))
                } else {
                    egui::RichText::new(shown.as_str())
                };
                let resp = ui.checkbox(&mut with_others, text).on_hover_text("Ticked: baked with the other objects. Unticked: on its own.");
                if resp.changed() {
                    self.toggle_isolated(name);
                }
                if resp.hovered() {
                    hovered = Some(name.clone());
                }
            }
        });
        if hovered.is_some() {
            self.bake_objects.hover = hovered;
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.bake_settings.isolated.is_empty(), egui::Button::new("Bake all together")).clicked() {
                self.bake_settings.isolated.clear();
            }
        });
    }

    /// Keeps the object overlay in step: objects baked on their own tinted,
    /// the hovered one outlined; nothing outside the Bake workspace.
    pub(super) fn update_object_overlay(&mut self) {
        let want = self.baking().then(|| ObjectsShown { isolated: self.bake_settings.isolated.clone(), hover: self.bake_objects.hover.take() });
        if want == self.bake_objects.shown {
            return;
        }
        self.bake_objects.shown = want.clone();
        let Some(want) = want.filter(|w| !w.isolated.is_empty() || w.hover.is_some()) else {
            self.overlays.clear(OverlaySlot::Objects);
            return;
        };
        let tris_of = |app: &PainterApp, keep: &dyn Fn(&str) -> bool| -> Vec<u32> {
            (0..app.mesh.tri_object.len() as u32).filter(|&t| app.object_of(t).is_some_and(|n| keep(&n))).collect()
        };
        let alone = tris_of(self, &|n| want.isolated.iter().any(|i| i == n));
        let hover = want.hover.as_ref().map_or_else(Vec::new, |h| tris_of(self, &|n| n == h));
        let topo = self.poly_topology();
        let (mut fill, mut lines) = topo.overlay(&alone, ALONE);
        let (hover_fill, hover_lines) = topo.overlay(&hover, HOVER);
        fill.extend(hover_fill);
        lines.extend(hover_lines);
        self.overlays.set(&self.rs.device, OverlaySlot::Objects, &fill, &lines);
    }
}


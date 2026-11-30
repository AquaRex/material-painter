//! Copying and pasting layers (Ctrl+C / Ctrl+X / Ctrl+V), with folders and
//! everything inside them, between texture sets too; and the other layer
//! shortcuts (Ctrl+D duplicate, Delete, Ctrl+Shift+N / F / G new paint layer,
//! fill layer, group into folder).
//!
//! egui turns Ctrl+C / Ctrl+V into clipboard events, and Ctrl+V only reaches the
//! app while the system clipboard holds text. So a copy also puts a line naming
//! the layers there, and a paste of exactly that line pastes the layers.

use super::{Action, PainterApp, Workspace};
use crate::engine::{FillParams, Layer};
use eframe::egui;

#[derive(Default)]
pub(super) struct LayerClipboard {
    layers: Vec<Layer>,
    /// The text the copy put on the system clipboard.
    marker: String,
}

impl LayerClipboard {
    pub fn has_layers(&self) -> bool {
        !self.layers.is_empty()
    }
}

impl PainterApp {
    /// Layer shortcuts, while the paint workspace has the keyboard (not a text field).
    pub(super) fn layer_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.workspace != Workspace::Paint || self.graphs.editor.hovered {
            return;
        }
        use egui::{Key, KeyboardShortcut, Modifiers};
        let marker = self.clipboard.marker.clone();
        ctx.input_mut(|i| {
            for e in &i.events {
                match e {
                    egui::Event::Copy => self.pending.push(Action::CopyLayer),
                    egui::Event::Cut => self.pending.push(Action::CutLayer),
                    egui::Event::Paste(text) if !marker.is_empty() && *text == marker => self.pending.push(Action::PasteLayers),
                    _ => {}
                }
            }
            if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::D)) {
                self.pending.push(Action::Duplicate);
            }
            if i.consume_key(Modifiers::NONE, Key::Delete) {
                self.pending.push(Action::Delete);
            }
            if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::N)) {
                self.pending.push(Action::AddPaint);
            }
            if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::F)) {
                self.pending.push(Action::AddFill(FillParams::default(), "Fill layer".into()));
            }
            if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::G)) {
                self.pending.push(Action::GroupIntoFolder);
            }
        });
    }

    /// Copies the selected layer (a folder with its contents) to the clipboard.
    pub(super) fn copy_layer(&mut self, ctx: &egui::Context) -> bool {
        let Some(name) = self.engine.layers.get(self.selected).map(|l| l.name.clone()) else {
            self.status = "Select a layer to copy.".into();
            return false;
        };
        // Every selected layer (folders with their contents), bottom first: the stack's order.
        let tops = self.selection_tops();
        self.clipboard.layers = tops.iter().flat_map(|&i| self.engine.copy_block(i)).collect();
        let what = if tops.len() > 1 { format!("{} layers", tops.len()) } else { format!("'{name}'") };
        self.clipboard.marker = format!("Material Painter layers: {what}");
        ctx.copy_text(self.clipboard.marker.clone());
        self.status = format!("Copied {what}. Paste with Ctrl+V, in any texture set.");
        true
    }

    /// Pastes the clipboard's layers above the selected layer, in its folder.
    pub(super) fn paste_layers(&mut self) {
        if self.clipboard.layers.is_empty() {
            self.status = "Nothing copied yet: select a layer and press Ctrl+C.".into();
            return;
        }
        let at = if self.engine.layers.is_empty() { 0 } else { self.selected + 1 };
        let parent = self.engine.parent_for_insert(at);
        match self.engine.paste_layers(at, parent, &self.clipboard.layers, &mut self.undo) {
            Ok(ids) => {
                // The pasted layers stay selected together (not the layers inside pasted folders).
                let tops: Vec<u64> = ids
                    .iter()
                    .copied()
                    .filter(|id| self.engine.index_of(*id).and_then(|i| self.engine.layers[i].parent).is_none_or(|p| !ids.contains(&p)))
                    .collect();
                self.select_ids(&tops);
                self.target = crate::undo::StrokeTarget::Content;
            }
            Err(e) => self.status = format!("Couldn't paste: {e}"),
        }
    }
}

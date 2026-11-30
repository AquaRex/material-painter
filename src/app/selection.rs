//! Selecting several layers: Ctrl+click adds or removes a layer, Shift+click
//! takes the range from the selected layer. `PainterApp::selected` stays the
//! main one (its properties show, painting goes to it); the others ride along
//! for copy, cut, paste, duplicate, delete, moving in the stack and the decal
//! gizmo. Setting `selected` to another layer anywhere drops the others.

use super::PainterApp;

pub(super) struct MultiSelect {
    /// The main layer these belong to; once `selected` points elsewhere they no longer count.
    primary: u64,
    others: Vec<u64>,
}

impl PainterApp {
    /// Every selected layer's index, bottom first.
    pub(super) fn selection(&self) -> Vec<usize> {
        let Some(main) = self.engine.layers.get(self.selected) else { return Vec::new() };
        let mut out = vec![self.selected];
        if let Some(m) = self.multi.as_ref().filter(|m| m.primary == main.id) {
            out.extend(m.others.iter().filter_map(|id| self.engine.index_of(*id)));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The selected layers not inside another selected one (a folder brings its contents), bottom first.
    pub(super) fn selection_tops(&self) -> Vec<usize> {
        let sel = self.selection();
        sel.iter().copied().filter(|&i| !self.engine.ancestors(i).any(|a| sel.contains(&a))).collect()
    }

    pub(super) fn is_selected(&self, idx: usize) -> bool {
        idx == self.selected || self.selection().contains(&idx)
    }

    /// Selects these layers (by id), the last one as the main one.
    pub(super) fn select_ids(&mut self, ids: &[u64]) {
        let Some((&last, rest)) = ids.split_last() else { return };
        let Some(idx) = self.engine.index_of(last) else { return };
        self.selected = idx;
        self.multi = (!rest.is_empty()).then(|| MultiSelect { primary: last, others: rest.to_vec() });
    }

    /// A click on a layer's row: Ctrl adds or removes it, Shift takes the
    /// range from the main layer, otherwise it alone.
    pub(super) fn click_layer(&mut self, idx: usize, ctrl: bool, shift: bool) {
        let Some(id) = self.engine.layers.get(idx).map(|l| l.id) else { return };
        let mut ids: Vec<u64> = self.selection().iter().map(|&i| self.engine.layers[i].id).collect();
        if shift && self.selected < self.engine.layers.len() {
            let (lo, hi) = (self.selected.min(idx), self.selected.max(idx));
            for i in lo..=hi {
                let lid = self.engine.layers[i].id;
                if !ids.contains(&lid) {
                    ids.push(lid);
                }
            }
            ids.retain(|&x| x != id);
            ids.push(id);
        } else if ctrl {
            if let Some(at) = ids.iter().position(|&x| x == id) {
                ids.remove(at);
                if ids.is_empty() {
                    ids.push(id);
                }
            } else {
                ids.push(id);
            }
        } else {
            ids = vec![id];
        }
        self.select_ids(&ids);
    }
}

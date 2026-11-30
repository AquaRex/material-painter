//! Images on the shelf: pictures dropped on the window (or imported) are copied
//! into the settings folder, so they stay on the shelf after a restart. From there
//! they become fill layers, decals, masks, stencils or fill channel images.
//! Files dropped on the 3D view also go on as a decal at the drop point.

use super::{Action, IMAGE_EXT, PainterApp, ShelfCat, ShelfItem, theme};
use eframe::egui;
use egui::{Pos2, Rect};
use glam::Vec2;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

const THUMB: u32 = 160;

pub(super) struct ShelfImage {
    pub path: PathBuf,
    pub name: String,
    pub thumb: egui::TextureHandle,
}

enum Loaded {
    Image { path: PathBuf, thumb: egui::ColorImage },
    Failed(String),
}

pub(super) struct ImageShelf {
    pub items: Vec<ShelfImage>,
    tx: mpsc::Sender<Loaded>,
    rx: mpsc::Receiver<Loaded>,
    /// The 3D view's rect this frame: files dropped on it become decals.
    pub view3d: Option<Rect>,
}

fn images_dir() -> Option<PathBuf> {
    crate::crash::data_dir().map(|d| d.join("images"))
}

fn is_image(path: &Path) -> bool {
    path.extension().is_some_and(|x| IMAGE_EXT.iter().any(|e| x.eq_ignore_ascii_case(e)))
}

fn thumbnail(path: &Path) -> Result<egui::ColorImage, String> {
    let img = image::open(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    let img = img.thumbnail(THUMB, THUMB).into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

/// `dir/name.ext`, else `dir/name 2.ext`, ...: never overwrites an image already on the shelf.
fn free_path(dir: &Path, source: &Path) -> PathBuf {
    let stem = source.file_stem().map_or("image".into(), |s| s.to_string_lossy().into_owned());
    let ext = source.extension().map_or("png".into(), |s| s.to_string_lossy().into_owned());
    (1..)
        .map(|n| if n == 1 { dir.join(format!("{stem}.{ext}")) } else { dir.join(format!("{stem} {n}.{ext}")) })
        .find(|p| !p.exists())
        .expect("some name is free")
}

impl ImageShelf {
    /// Lists the shelf's images on a worker thread; they appear as their thumbnails load.
    pub fn start(ctx: &egui::Context) -> ImageShelf {
        let (tx, rx) = mpsc::channel();
        let shelf = ImageShelf { items: Vec::new(), tx: tx.clone(), rx, view3d: None };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let Some(dir) = images_dir() else { return };
            let Ok(read) = std::fs::read_dir(&dir) else { return };
            let mut paths: Vec<PathBuf> = read.flatten().map(|e| e.path()).filter(|p| is_image(p)).collect();
            paths.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
            for path in paths {
                let msg = match thumbnail(&path) {
                    Ok(thumb) => Loaded::Image { path, thumb },
                    Err(e) => Loaded::Failed(e),
                };
                if tx.send(msg).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        shelf
    }

    /// Copies image files onto the shelf on a worker thread.
    fn import(&self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let Some(dir) = images_dir() else { return };
            for source in paths {
                let msg = std::fs::create_dir_all(&dir)
                    .and_then(|_| {
                        let path = free_path(&dir, &source);
                        std::fs::copy(&source, &path).map(|_| path)
                    })
                    .map_err(|e| format!("Couldn't add {} to the shelf: {e}", source.display()))
                    .and_then(|path| thumbnail(&path).map(|thumb| Loaded::Image { path, thumb }));
                if tx.send(msg.unwrap_or_else(Loaded::Failed)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }
}

/// Where the pointer is in the window, in points. A file dragged in from the
/// system sends no pointer moves on Windows, so ask the system for the cursor.
fn pointer_in_window(ctx: &egui::Context) -> Option<Pos2> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: GetCursorPos only writes the point it's given.
        if unsafe { GetCursorPos(&mut p) } == 0 {
            return None;
        }
        let inner = ctx.input(|i| i.viewport().inner_rect)?;
        let ppp = ctx.pixels_per_point();
        Some(egui::pos2(p.x as f32 / ppp - inner.min.x, p.y as f32 / ppp - inner.min.y))
    }
    #[cfg(not(windows))]
    {
        ctx.input(|i| i.pointer.latest_pos())
    }
}

impl PainterApp {
    pub(super) fn poll_images(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.shelf.images.rx.try_recv() {
            match msg {
                Loaded::Image { path, thumb } => {
                    let name = path.file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned());
                    let thumb = ctx.load_texture(format!("shelf image {}", path.display()), thumb, egui::TextureOptions::LINEAR);
                    self.shelf.images.items.push(ShelfImage { path, name, thumb });
                }
                Loaded::Failed(e) => self.status = e,
            }
        }
    }

    /// Image files dropped on the window go on the shelf; dropped on the 3D view,
    /// they also go on the mesh as a decal there.
    pub(super) fn file_drops(&mut self, ctx: &egui::Context) {
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        let view = self.shelf.images.view3d.take();
        if !hovering && dropped.is_empty() {
            return;
        }
        let over_view = view.zip(pointer_in_window(ctx)).filter(|(r, p)| r.contains(*p));
        if hovering {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("file drop")));
            let screen = ctx.content_rect();
            let (target, text) = match over_view {
                Some((r, _)) => (r, "Drop to place as a decal (and add to the shelf)"),
                None => (screen, "Drop images to add them to the shelf · on the 3D view to place a decal"),
            };
            painter.rect_filled(target, 0.0, theme::ACCENT.gamma_multiply(0.12));
            painter.rect_stroke(target.shrink(2.0), 0.0, egui::Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
            painter.text(target.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(15.0), egui::Color32::WHITE);
        }
        if dropped.is_empty() {
            return;
        }
        let (images, others): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| is_image(p));
        if let Some(p) = others.first() {
            self.status = format!("Only images can be dropped here, not {}.", p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()));
        }
        if images.is_empty() {
            return;
        }
        if let Some((r, p)) = over_view {
            let at = Vec2::new((p.x - r.min.x) * self.ppp, (p.y - r.min.y) * self.ppp);
            self.pending.push(Action::PlaceDecal { path: images[0].clone(), at: Some(at), mask: false });
        } else {
            self.shelf.cat = ShelfCat::Images;
            self.status = format!("Added {} image(s) to the shelf.", images.len());
        }
        self.shelf.images.import(images, ctx);
    }

    /// The Images shelf: dropped and imported pictures.
    pub(super) fn images_grid(&mut self, ui: &mut egui::Ui, icon: f32, search: &str) {
        if self.shelf.images.items.is_empty() {
            ui.label(egui::RichText::new("Drop images (PNG, JPG, TGA, EXR…) on the window to add them here.").color(theme::TEXT_DIM));
        }
        let mut remove = None;
        for i in 0..self.shelf.images.items.len() {
            let img = &self.shelf.images.items[i];
            if !img.name.to_lowercase().contains(search) {
                continue;
            }
            let (name, tex, path) = (img.name.clone(), img.thumb.id(), img.path.clone());
            let resp = Self::swatch(ui, tex, &name, icon);
            resp.dnd_set_drag_payload(ShelfItem::Image(i));
            if resp.double_clicked() {
                self.pending.push(Action::AddOnTop(ShelfItem::Image(i)));
            }
            resp.context_menu(|ui| {
                if ui.button("Add as fill layer").clicked() {
                    self.pending.push(Action::AddOnTop(ShelfItem::Image(i)));
                    ui.close();
                }
                if ui.button("Place as decal").on_hover_text("In the middle of the 3D view. Drag it onto the 3D view to place it there").clicked() {
                    self.pending.push(Action::PlaceDecal { path: path.clone(), at: None, mask: false });
                    ui.close();
                }
                if ui
                    .button("Place as decal mask")
                    .on_hover_text("A logo to color: the image only says where the decal shows (white or opaque parts), the layer's material fills it")
                    .clicked()
                {
                    self.pending.push(Action::PlaceDecal { path: path.clone(), at: None, mask: true });
                    ui.close();
                }
                if ui.button("Use as mask on the selected layer").on_hover_text("Laid over the UV layout: white shows the layer").clicked() {
                    self.pending.push(Action::ImageMask(path.clone()));
                    ui.close();
                }
                if ui.button("Use as stencil").clicked() {
                    self.load_stencil(&path, ui.ctx());
                    ui.close();
                }
                ui.separator();
                for (ch, label) in [(0, "color"), (1, "roughness"), (2, "metallic"), (3, "height"), (4, "opacity"), (5, "emission"), (6, "normal"), (7, "specular")] {
                    if ui.button(format!("Use as {label} on the selected fill layer")).clicked() {
                        self.pending.push(Action::ImageToChannel { path: path.clone(), ch });
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Remove from shelf").on_hover_text("Deletes the shelf's copy; layers using it keep their image").clicked() {
                    remove = Some(i);
                    ui.close();
                }
            });
        }
        if let Some(i) = remove {
            let img = self.shelf.images.items.remove(i);
            if let Err(e) = std::fs::remove_file(&img.path) {
                self.status = format!("Couldn't delete {}: {e}", img.path.display());
            }
        }
    }

    pub(super) fn shelf_image_path(&self, i: usize) -> Option<PathBuf> {
        self.shelf.images.items.get(i).map(|im| im.path.clone())
    }

    /// A fill layer showing an image as its color, over the UV layout.
    pub(super) fn add_image_layer(&mut self, path: &Path, at: usize, parent: Option<u64>) {
        let img = match self.engine.shared_fill_image(path) {
            Ok(img) => img,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let name = path.file_stem().map_or("Image".into(), |s| s.to_string_lossy().into_owned());
        let fill = crate::engine::FillParams {
            mat: crate::engine::MatValues { enabled: crate::engine::channels4([true, false, false, false]), ..Default::default() },
            ..Default::default()
        };
        self.undo.begin_group(format!("Add {name}"));
        let idx = self.engine.add_fill_layer(at, parent, name, fill, &mut self.undo);
        self.engine.set_fill_image(idx, 0, Some(img), &mut self.undo);
        self.undo.end_group();
        self.selected = idx;
        self.target = crate::undo::StrokeTarget::Content;
    }

    /// Puts an image file on a channel of the selected fill layer.
    pub(super) fn image_to_channel(&mut self, path: &Path, ch: usize) {
        if !self.engine.layers.get(self.selected).is_some_and(|l| l.is_fill()) {
            self.status = "Select a fill layer to put the image on.".into();
            return;
        }
        match self.engine.shared_fill_image(path) {
            Ok(img) => self.engine.set_fill_image(self.selected, ch, Some(img), &mut self.undo),
            Err(e) => self.status = e,
        }
    }

    /// Masks the selected layer with an image laid over the UV layout.
    pub(super) fn image_mask(&mut self, path: &Path) {
        if self.engine.layers.get(self.selected).is_none() {
            self.status = "Select a layer to mask.".into();
            return;
        }
        match image::open(path) {
            Ok(img) => {
                let gray = crate::engine::ImageSource::Auto.extract(img);
                self.engine.set_mask_image(self.selected, &gray, &mut self.undo);
                self.target = crate::undo::StrokeTarget::Content;
            }
            Err(e) => self.status = format!("Couldn't read {}: {e}", path.display()),
        }
    }
}

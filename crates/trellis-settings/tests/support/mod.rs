//! A window without a screen: egui's own input and output, a finder that goes by the labels a
//! screen reader would read, and a small rasterizer, so no GPU or display is needed.

#![allow(dead_code)] // Each test program uses a part of it.

use std::collections::BTreeMap;
use std::path::Path;

use egui::accesskit::{Node, Role};
use egui::epaint::{ImageData, ImageDelta, Primitive, Vertex};
use egui::{
    Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, TextureId,
    Vec2, pos2,
};
use trellis_settings::page::Pages;

/// Pixels with premultiplied colours, one `[r, g, b, a]` each, from 0 to 1.
struct Picture {
    size: [usize; 2],
    pixels: Vec<[f32; 4]>,
}

/// The window, and the user in front of it.
pub struct Window {
    ctx: Context,
    pub pages: Pages,
    size: Vec2,
    time: f64,
    fonts: BTreeMap<TextureId, Picture>,
    last: Option<FullOutput>,
    nodes: Vec<Node>,
    /// Clicks and keys so far.
    pub steps: usize,
}

impl Window {
    pub fn new(pages: Pages, size: Vec2, theme: &trellis_proto::config::ThemeConfig) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        trellis_settings::look::apply(&ctx, theme);
        let mut window = Self {
            ctx,
            pages,
            size,
            time: 0.0,
            fonts: BTreeMap::new(),
            last: None,
            nodes: Vec::new(),
            steps: 0,
        };
        window.settle();
        window
    }

    /// Draws a few frames, until everything has found its place.
    pub fn settle(&mut self) {
        for _ in 0..12 {
            self.frame(Vec::new());
        }
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.05;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: true,
            events,
            ..RawInput::default()
        };
        self.pages.tick();
        let pages = &mut self.pages;
        let mut output = self.ctx.run_ui(input, |ui| pages.show(ui));
        for (id, deltas) in output.textures_delta.set.drain() {
            for delta in deltas {
                self.texture(id, &delta);
            }
        }
        output.textures_delta.free.clear();
        if let Some(update) = output.platform_output.accesskit_update.take() {
            self.nodes = update.nodes.into_iter().map(|(_, node)| node).collect();
        }
        if let Some(last) = self.last.replace(output) {
            last.drop_without_applying_deltas();
        }
    }

    /// Keeps a texture, or the part of one that is new.
    fn texture(&mut self, id: TextureId, delta: &ImageDelta) {
        let ImageData::Color(image) = &delta.image;
        let part = |v: u8| f32::from(v) / 255.0;
        let new = Picture {
            size: image.size,
            pixels: image
                .pixels
                .iter()
                .map(|c| c.to_array().map(part))
                .collect(),
        };
        let (Some([x, y]), Some(old)) = (delta.pos, self.fonts.get_mut(&id)) else {
            self.fonts.insert(id, new);
            return;
        };
        for (row, line) in new.pixels.chunks(new.size[0].max(1)).enumerate() {
            let start = (y + row) * old.size[0] + x;
            if let Some(part) = old.pixels.get_mut(start..start + line.len()) {
                part.copy_from_slice(line);
            }
        }
    }

    /// Every label, button and value that can be read, in order.
    pub fn words(&self) -> Vec<String> {
        let texts = self
            .nodes
            .iter()
            .filter_map(|n| n.label().or_else(|| n.value()));
        texts.map(str::to_owned).collect()
    }

    pub fn reads(&self, text: &str) -> bool {
        self.words().iter().any(|word| word.contains(text))
    }

    /// Everything with a name or a value, and where it is.
    pub fn places(&self) -> Vec<(String, Rect)> {
        let named = |node: &Node| {
            // The text inside a box may be longer than the box.
            if node.role() == Role::TextRun {
                return None;
            }
            let name = node.label().or_else(|| node.value())?.to_owned();
            Some((name, rect(node.bounds()?)))
        };
        self.nodes.iter().filter_map(named).collect()
    }

    /// Where the control called `label` is; the text beside it has the same words.
    pub fn find(&self, label: &str) -> Result<Rect, String> {
        let is = |node: &&Node| {
            let name = node.label().or_else(|| node.value()).unwrap_or_default();
            name == label && !matches!(node.role(), Role::Label | Role::TextRun)
        };
        let node = self.nodes.iter().find(is);
        let bounds = node
            .and_then(Node::bounds)
            .ok_or_else(|| format!("no \"{label}\" among {:?}", self.words()))?;
        Ok(rect(bounds))
    }

    fn button(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }

    pub fn click(&mut self, label: &str) -> Result<(), String> {
        let at = self.find(label)?.center();
        self.steps += 1;
        self.frame(vec![Event::PointerMoved(at)]);
        self.button(at, true);
        self.button(at, false);
        self.settle();
        Ok(())
    }

    /// Drags the slider called `label` to `part` of its length; `between` runs before it is let
    /// go.
    pub fn drag(
        &mut self,
        label: &str,
        part: f32,
        between: impl FnOnce(&Self),
    ) -> Result<(), String> {
        let slider = self.find(label)?;
        self.steps += 1;
        let at = |part: f32| {
            pos2(
                slider.width().mul_add(part, slider.left()),
                slider.center().y,
            )
        };
        self.frame(vec![Event::PointerMoved(at(0.5))]);
        self.button(at(0.5), true);
        for step in [0.3, 0.7, 1.0] {
            let along = (part - 0.5).mul_add(step, 0.5);
            self.frame(vec![Event::PointerMoved(at(along))]);
        }
        between(self);
        self.button(at(part), false);
        self.settle();
        Ok(())
    }

    /// Who has the pointer now, for a message: every named thing under `at`, and what is dragged.
    pub fn under(&self, at: Pos2) -> String {
        let here = |(name, place): &(String, Rect)| place.contains(at).then(|| name.clone());
        let names: Vec<_> = self.places().iter().filter_map(here).collect();
        let dragged = self.ctx.dragged_id();
        let taken = dragged.and_then(|id| self.ctx.read_response(id));
        let taken = taken.map(|r| (r.rect, r.interact_rect, r.sense));
        format!("at {at}: {names:?}; dragged: {dragged:?} {taken:?}")
    }

    pub fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.steps += 1;
        for pressed in [true, false] {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
        self.settle();
    }

    /// Types `text` where the cursor is; not counted as steps.
    pub fn write(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.to_owned())]);
        self.settle();
    }

    /// Saves what is on the screen to `name`.png in `$TRELLIS_SHOTS`, if that is set, and returns
    /// how many different colours it has.
    pub fn shot(&self, name: &str) -> Result<usize, Box<dyn std::error::Error>> {
        let output = self.last.as_ref().ok_or("nothing was drawn")?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let size = [self.size.x as usize, self.size.y as usize];
        let mut canvas = Picture {
            size,
            pixels: vec![[0.0, 0.0, 0.0, 1.0]; size[0] * size[1]],
        };
        for shape in self.ctx.tessellate(output.shapes.clone(), 1.0) {
            let Primitive::Mesh(mesh) = shape.primitive else {
                continue;
            };
            let Some(texture) = self.fonts.get(&mesh.texture_id) else {
                continue;
            };
            for corners in mesh.indices.chunks(3) {
                let corner = |n: usize| {
                    let index = usize::try_from(*corners.get(n)?).ok()?;
                    mesh.vertices.get(index).copied()
                };
                if let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) {
                    triangle(&mut canvas, texture, shape.clip_rect, [a, b, c]);
                }
            }
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bytes: Vec<u8> = canvas
            .pixels
            .iter()
            .flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
            .collect();
        if let Some(dir) = std::env::var_os("TRELLIS_SHOTS") {
            let file = std::fs::File::create(Path::new(&dir).join(format!("{name}.png")))?;
            let mut png = png::Encoder::new(file, u32::try_from(size[0])?, u32::try_from(size[1])?);
            png.set_color(png::ColorType::Rgba);
            png.write_header()?.write_image_data(&bytes)?;
        }
        let colours: std::collections::BTreeSet<&[u8]> = bytes.chunks(4).collect();
        Ok(colours.len())
    }
}

#[allow(clippy::cast_possible_truncation)]
const fn rect(bounds: egui::accesskit::Rect) -> Rect {
    Rect {
        min: pos2(bounds.x0 as f32, bounds.y0 as f32),
        max: pos2(bounds.x1 as f32, bounds.y1 as f32),
    }
}

/// Draws one triangle with the texture and the colours of its corners.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
#[allow(clippy::many_single_char_names)] // corners, and places in a texture
fn triangle(canvas: &mut Picture, texture: &Picture, clip: Rect, corners: [Vertex; 3]) {
    let [a, b, c] = corners;
    let side =
        |p: Pos2, q: Pos2, at: Pos2| (q.x - p.x).mul_add(at.y - p.y, -((q.y - p.y) * (at.x - p.x)));
    let area = side(a.pos, b.pos, c.pos);
    if area == 0.0 {
        return;
    }
    let bounds = Rect::from_points(&[a.pos, b.pos, c.pos]).intersect(clip);
    let bounds = bounds.intersect(Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new(canvas.size[0] as f32, canvas.size[1] as f32),
    ));
    if bounds.is_negative() {
        return;
    }
    for y in bounds.top().floor() as usize..bounds.bottom().ceil() as usize {
        for x in bounds.left().floor() as usize..bounds.right().ceil() as usize {
            let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
            if !clip.contains(at) {
                continue;
            }
            let parts = [
                side(b.pos, c.pos, at) / area,
                side(c.pos, a.pos, at) / area,
                side(a.pos, b.pos, at) / area,
            ];
            // An edge shared by two triangles belongs to one of them only.
            if parts.iter().any(|p| *p < 0.0) || parts[2] == 0.0 && area < 0.0 {
                continue;
            }
            let mix = |of: [f32; 3]| parts.iter().zip(of).map(|(p, v)| p * v).sum::<f32>();
            let u = mix([a.uv.x, b.uv.x, c.uv.x]) * texture.size[0] as f32;
            let v = mix([a.uv.y, b.uv.y, c.uv.y]) * texture.size[1] as f32;
            let texel = (v as usize).min(texture.size[1].saturating_sub(1)) * texture.size[0]
                + (u as usize).min(texture.size[0].saturating_sub(1));
            let texel = texture.pixels.get(texel).copied().unwrap_or([1.0; 4]);
            let colours = [a.color, b.color, c.color].map(|c| c.to_array().map(f32::from));
            let Some(pixel) = canvas.pixels.get_mut(y * canvas.size[0] + x) else {
                continue;
            };
            let source: [f32; 4] = std::array::from_fn(|n| {
                let of = colours.map(|c| c.get(n).copied().unwrap_or(0.0) / 255.0);
                mix(of) * texel.get(n).copied().unwrap_or(0.0)
            });
            for (under, over) in pixel.iter_mut().zip(source) {
                *under = under.mul_add(1.0 - source[3], over);
            }
        }
    }
}

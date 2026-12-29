use super::*;
use egui::{
    ImageData, OutputCommand, TextureId, ViewportCommand,
    epaint::{Primitive, Vertex},
};

/// All spans are borrowed for the duration of the call only. Skin and control
/// messages use JSON. The native painter receives indexed triangles directly.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Hooks {
    pub wake: extern "C" fn(u64),
    pub message: extern "C" fn(*const u8, usize),
    pub texture: extern "C" fn(u64, u32, u32, u32, u32, u32, *const u8),
    pub begin: extern "C" fn(f32),
    pub mesh: extern "C" fn(u64, f32, f32, f32, f32, *const u8, usize, *const u32, usize),
    pub end: extern "C" fn(),
    pub layout: whatsapp::ui::conversation::host::ConversationLayout,
    pub drop_policy: extern "C" fn(u32, *mut u8, usize) -> u64,
}
const _: () = assert!(size_of::<Vertex>() == 20 && std::mem::offset_of!(Vertex, color) == 16);

fn texture_key(id: TextureId) -> u64 {
    match id {
        TextureId::Managed(id) => id,
        TextureId::User(id) => id | (1 << 63),
    }
}

impl Hooks {
    pub fn emit(&self, value: impl serde::Serialize) {
        if let Ok(body) = serde_json::to_vec(&value) {
            (self.message)(body.as_ptr(), body.len());
        }
    }
    pub fn platform(&self, output: egui::PlatformOutput) {
        if let Some(ime) = output.ime {
            let p = ime.cursor_rect.left_bottom();
            self.emit(json!({"kind":"caret","x":p.x,"y":p.y}));
        }
        self.emit(json!({"kind":"cursor","name":format!("{:?}",output.cursor_icon)}));
        if cfg!(feature = "fixture") {
            return;
        }
        for command in output.commands {
            match command {
                OutputCommand::CopyText(text) => self.emit(json!({"kind":"copy","text":text})),
                OutputCommand::CopyImage(img) => {
                    (self.texture)(
                        0,
                        3,
                        0,
                        0,
                        img.size[0] as u32,
                        img.size[1] as u32,
                        img.pixels.as_ptr().cast(),
                    );
                }
                OutputCommand::OpenUrl(target) => self.emit(json!({"kind":"url","url":target.url})),
            }
        }
    }
    pub fn window(&self, commands: &[ViewportCommand]) {
        for command in commands {
            let kind = match command {
                ViewportCommand::Close => "close",
                ViewportCommand::Focus | ViewportCommand::Minimized(false) => "show",
                ViewportCommand::Minimized(true) => "minimize",
                ViewportCommand::StartDrag => "drag",
                _ => continue,
            };
            self.emit(json!({"kind":kind}));
        }
    }
    pub fn draw(&self, ctx: &egui::Context, mut out: egui::FullOutput) {
        self.platform(out.platform_output);
        for view in out.viewport_output.values() {
            self.window(&view.commands);
            (self.wake)(view.repaint_delay.as_millis().min(u64::MAX as u128) as u64);
        }
        for (id, updates) in out.textures_delta.set.drain() {
            for delta in updates {
                let ImageData::Color(img) = delta.image;
                let [x, y] = delta.pos.unwrap_or([0, 0]);
                (self.texture)(
                    texture_key(id),
                    u32::from(delta.pos.is_some()),
                    x as u32,
                    y as u32,
                    img.size[0] as u32,
                    img.size[1] as u32,
                    img.pixels.as_ptr().cast(),
                );
            }
        }
        let ppp = out.pixels_per_point;
        (self.begin)(ppp);
        for batch in ctx.tessellate(out.shapes, ppp) {
            let Primitive::Mesh(mesh) = batch.primitive else {
                continue;
            };
            if mesh.indices.is_empty() || mesh.vertices.is_empty() {
                continue;
            }
            let clip = batch.clip_rect;
            (self.mesh)(
                texture_key(mesh.texture_id),
                clip.min.x,
                clip.min.y,
                clip.max.x,
                clip.max.y,
                mesh.vertices.as_ptr().cast(),
                mesh.vertices.len(),
                mesh.indices.as_ptr(),
                mesh.indices.len(),
            );
        }
        (self.end)();
        for id in out.textures_delta.free.drain() {
            (self.texture)(texture_key(id), 2, 0, 0, 0, 0, std::ptr::null());
        }
    }
}

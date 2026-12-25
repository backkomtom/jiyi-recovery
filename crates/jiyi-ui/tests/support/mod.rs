//! 无显示器或 GPU 时也能用真实的 egui 图元生成快照。
//! 设置 JIYI_TEST_RENDERER=wgpu 可在有图形适配器的主机上切回 WGPU。显示程序本身不依赖此模块。

use egui::epaint::{Primitive, Vertex, WHITE_UV};
use egui::{
    Color32, ColorImage, Context, FullOutput, ImageData, Pos2, Rect, TextureId, TexturesDelta,
};
use egui_kittest::{Harness, HarnessBuilder, TestRenderer};
use image::RgbaImage;
use std::collections::HashMap;
use std::sync::Arc;

pub fn builder<State>() -> HarnessBuilder<State> {
    let builder = Harness::builder();
    if std::env::var("JIYI_TEST_RENDERER").as_deref() == Ok("wgpu") {
        builder.wgpu()
    } else {
        builder.renderer(CpuRenderer::default())
    }
}

#[derive(Default)]
struct CpuRenderer {
    textures: HashMap<TextureId, Arc<ColorImage>>,
    release_next_frame: Vec<TextureId>,
}

impl TestRenderer for CpuRenderer {
    // 中间帧仅更新纹理，调用 Harness::render 时才进行光栅化。
    fn handle_delta(&mut self, delta: &TexturesDelta) {
        for id in self.release_next_frame.drain(..) {
            self.textures.remove(&id);
        }
        for (id, update) in &delta.set {
            let image = match &update.image {
                ImageData::Color(image) => image.clone(),
                ImageData::Font(font) => Arc::new(ColorImage {
                    size: font.size,
                    pixels: font.srgba_pixels(None).collect(),
                }),
            };
            if let Some([x, y]) = update.pos {
                let dest = Arc::make_mut(self.textures.get_mut(id).expect("未初始化的纹理"));
                let width = image.width();
                for (row, source) in image.pixels.chunks_exact(width).enumerate() {
                    let start = (y + row) * dest.width() + x;
                    dest.pixels[start..start + width].copy_from_slice(source);
                }
            } else {
                self.textures.insert(*id, image);
            }
        }
        // 最后一帧仍有可能引用刚刚释放的纹理。
        self.release_next_frame.extend_from_slice(&delta.free);
    }

    fn render(&mut self, ctx: &Context, output: &FullOutput) -> Result<RgbaImage, String> {
        let scale = ctx.pixels_per_point();
        let size = ctx.screen_rect().size() * scale;
        let width = size.x.round() as usize;
        let height = size.y.round() as usize;
        let screen = Rect::from_min_size(Pos2::ZERO, size.round());
        let mut frame = ColorImage::new([width, height], Color32::TRANSPARENT);
        for item in ctx.tessellate(output.shapes.clone(), scale) {
            let Primitive::Mesh(mesh) = item.primitive else {
                return Err("自定义 GPU 回调需要 JIYI_TEST_RENDERER=wgpu".into());
            };
            let clip = Rect::from_min_max(
                (item.clip_rect.min * scale).round(),
                (item.clip_rect.max * scale).round(),
            )
            .intersect(screen);
            if !clip.is_positive() {
                continue;
            }
            let texture = self
                .textures
                .get(&mesh.texture_id)
                .ok_or_else(|| format!("缺少纹理 {:?}", mesh.texture_id))?;
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let vertices = triangle.map(|index| {
                    let mut vertex = mesh.vertices[index as usize];
                    vertex.pos = vertex.pos * scale;
                    vertex
                });
                draw_triangle(&mut frame, clip, texture, vertices);
            }
        }

        let mut rgba = RgbaImage::new(width as u32, height as u32);
        for (pixel, color) in rgba
            .as_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(frame.pixels)
        {
            *pixel = if color.a() == 255 {
                color.to_array()
            } else {
                color.to_srgba_unmultiplied()
            };
        }
        Ok(rgba)
    }
}

// 取像素中心，左、上边界包含，右、下边界排除，共享边上的透明像素只混合一次。
fn draw_triangle(
    frame: &mut ColorImage,
    clip: Rect,
    texture: &ColorImage,
    mut vertices: [Vertex; 3],
) {
    vertices.sort_unstable_by(|a, b| a.pos.y.total_cmp(&b.pos.y));
    let [top, middle, bottom] = vertices;
    let start = (top.pos.y - 0.5).ceil().max(clip.min.y) as usize;
    let end = (bottom.pos.y - 0.5).ceil().min(clip.max.y) as usize;
    for y in start..end {
        let center_y = y as f32 + 0.5;
        let mut left = edge(top, bottom, center_y);
        let mut right = if center_y < middle.pos.y {
            edge(top, middle, center_y)
        } else {
            edge(middle, bottom, center_y)
        };
        if right.pos.x < left.pos.x {
            std::mem::swap(&mut left, &mut right);
        }
        let x0 = (left.pos.x - 0.5).ceil().max(clip.min.x) as usize;
        let x1 = (right.pos.x - 0.5).ceil().min(clip.max.x) as usize;
        if x0 >= x1 {
            continue;
        }
        let offset = y * frame.width();
        let span = &mut frame.pixels[offset + x0..offset + x1];
        let solid = left.uv == WHITE_UV && right.uv == WHITE_UV;
        if solid && left.color == right.color && left.color.a() == 255 {
            span.fill(left.color);
            continue;
        }
        let inv_width = 1.0 / (right.pos.x - left.pos.x);
        for (x, pixel) in (x0..x1).zip(span) {
            let t = (x as f32 + 0.5 - left.pos.x) * inv_width;
            let mut color = left.color.lerp_to_gamma(right.color, t);
            if !solid {
                let uv = left.uv + (right.uv - left.uv) * t;
                color = color * sample(texture, uv);
            }
            *pixel = pixel.blend(color);
        }
    }
}

fn edge(a: Vertex, b: Vertex, y: f32) -> Vertex {
    let t = (y - a.pos.y) / (b.pos.y - a.pos.y);
    Vertex {
        pos: a.pos + (b.pos - a.pos) * t,
        uv: a.uv + (b.uv - a.uv) * t,
        color: a.color.lerp_to_gamma(b.color, t),
    }
}

// 字形、图标、预览都使用 LINEAR 与 ClampToEdge。
fn sample(texture: &ColorImage, uv: Pos2) -> Color32 {
    let [width, height] = texture.size;
    let u = (uv.x * width as f32 - 0.5).clamp(0.0, (width - 1) as f32);
    let v = (uv.y * height as f32 - 0.5).clamp(0.0, (height - 1) as f32);
    let x = u as usize;
    let y = v as usize;
    let next_x = (x + 1).min(width - 1);
    let next_y = (y + 1).min(height - 1);
    let row = |r| texture[(x, r)].lerp_to_gamma(texture[(next_x, r)], u - x as f32);
    row(y).lerp_to_gamma(row(next_y), v - y as f32)
}

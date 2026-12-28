//! Flat pictures placed in the room: panels, rays and the pointer's dot.

use super::PanelId;
use glam::{Mat4, Vec2, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QuadTexture {
    /// Solid colour (tinted by the quad colour).
    White,
    Panel(PanelId),
}

/// A textured quad in world space.
#[derive(Clone, Copy, Debug)]
pub struct QuadDraw {
    pub texture: QuadTexture,
    /// Top-left, top-right, bottom-right, bottom-left.
    pub corners: [Vec3; 4],
    /// Texture coordinates of the top-left and bottom-right corners.
    pub uv: [Vec2; 2],
    /// Linear, premultiplied tint.
    pub color: [f32; 4],
    /// Drawn for this eye only (0 left, 1 right); `None` for both.
    pub eye: Option<usize>,
}

impl QuadDraw {
    /// A quad centred on `transform`'s origin, `width` x `height` metres, in
    /// its local XY plane facing +Z.
    pub fn panel(
        texture: QuadTexture,
        transform: Mat4,
        width: f32,
        height: f32,
        opacity: f32,
    ) -> QuadDraw {
        let (w, h) = (width / 2.0, height / 2.0);
        let p = |x: f32, y: f32| transform.transform_point3(Vec3::new(x, y, 0.0));
        QuadDraw {
            texture,
            corners: [p(-w, h), p(w, h), p(w, -h), p(-w, -h)],
            uv: [Vec2::ZERO, Vec2::ONE],
            color: [opacity; 4],
            eye: None,
        }
    }

    /// A flat ribbon from `a` to `b`, `width` wide, facing `eye`.
    pub fn line(a: Vec3, b: Vec3, width: f32, eye: Vec3, color: [f32; 4]) -> QuadDraw {
        let dir = (b - a).normalize_or_zero();
        let to_eye = (eye - (a + b) * 0.5).normalize_or_zero();
        let side = dir.cross(to_eye).normalize_or_zero() * (width / 2.0);
        QuadDraw {
            texture: QuadTexture::White,
            corners: [a - side, a + side, b + side, b - side],
            uv: [Vec2::ZERO, Vec2::ONE],
            color,
            eye: None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct QuadVertex {
    pub(super) pos: [f32; 3],
    pub(super) uv: [f32; 2],
    pub(super) color: [f32; 4],
}

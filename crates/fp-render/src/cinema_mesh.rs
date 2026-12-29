//! The cinema rooms' meshes and textures, as build.rs embeds them from
//! `rooms/<room>` (`tools/cinema/make_cinema.py` writes them).
//!
//! The mesh file is `FPXC` version 4: meshes drawn at a list of places
//! each, such as a seat at every seat, and a tiling detail texture laid
//! over them.

use crate::film;
use crate::{CinemaRoom, Error, Result, Walls};
use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3};

#[derive(Clone, Copy)]
pub(crate) struct CinemaAsset {
    geometry: &'static [u8],
    /// How the film lights each vertex of `geometry`, in the same order
    /// ([`crate::film`]), if it does.
    pub film: Option<&'static [u8]>,
    /// How much brighter than a real screen's its light on the room is.
    pub film_gain: f32,
    /// JPEG or PNG files, in the order the mesh file counts them, each with
    /// how bright the surfaces on it are themselves if the film lights them.
    textures: &'static [(&'static [u8], Option<&'static [u8]>)],
    pub screen_width: f32,
    pub screen_height: f32,
    pub screen_center: [f32; 3],
    /// The most the screen may curve, 1 over its radius in metres.
    pub max_curvature: f32,
    /// Eye positions, one per row, in the room's metres.
    pub seats: &'static [[f32; 3]],
    /// The sizes its screen comes in, smallest first; none for a screen of
    /// one size, the one above.
    pub screens: &'static [ScreenSize],
    /// How near the screen and how far from it you may sit in a room
    /// without rows, metres; its one seat is where you start.
    pub distances: Option<[f32; 2]>,
    /// The meshes of the room file that go with you from there.
    pub yours: &'static [u32],
    /// The mesh of the room file that is the open sky over it.
    pub sky: Option<u32>,
    /// How much of its light stays with the house lights down, 0 to 1.
    pub dimmed: f32,
    /// How near the eyes it is cut off, metres.
    pub near: f32,
    /// Where its walls are; none for one in the open.
    pub walls: Option<Walls>,
}

/// One of the sizes a room's screen comes in. Its own panel, the mesh
/// `mesh` of the room file, is drawn only while it is chosen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScreenSize {
    pub width: f32,
    pub height: f32,
    pub center: [f32; 3],
    pub mesh: u32,
}

impl CinemaAsset {
    /// Where the eyes are in a room with one seat, before it moves.
    fn only_seat(&self) -> Option<Vec3> {
        match self.seats {
            [seat] => Some(Vec3::from(*seat)),
            _ => None,
        }
    }
}

include!(concat!(env!("OUT_DIR"), "/cinema_assets.rs"));

pub(crate) const fn asset(room: CinemaRoom) -> Option<CinemaAsset> {
    ASSETS[room.slot()]
}

/// What the mesh file has of a [`Vertex`]: all but its film light.
const FILE_BYTES: usize = std::mem::offset_of!(Vertex, film);

/// The shader works out where in the detail texture a vertex lies from its
/// position, which keeps it small.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct Vertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    /// Bit 0: stays lit with the house lights down (step lights, exit
    /// signs). Bits 1–2: which of the detail texture's patterns (its
    /// channels) lies on it. Bits 3–4: the axis (x, y, z) the face mostly
    /// faces, which the pattern is projected along. Bit 5: goes out with the
    /// house lights (a light by the screen). Bit 6: plain white, not from
    /// the texture (lettering, finer than its texels). Bit 7: bends with the
    /// screen (the screen and its masking).
    pub flags: u8,
    /// How strongly the pattern shows, out of 255.
    pub strength: u8,
    /// The pattern's tile, centimetres.
    pub tile: u8,
    /// How much of its light goes out altogether with the house lights, as a
    /// lantern's does, out of 255.
    pub lamp: u8,
    /// How much of the light of each part of the screen reaches it
    /// (`film_share` in cinema.wgsl), or first of the whole screen's a seat;
    /// then the red and the blue of its own colour (`own_colour`). All 0 for
    /// none.
    pub film: [u8; film::VERTEX_BYTES],
}

/// Where one copy of a mesh stands: room metres and a turn about the
/// vertical, radians.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct Placement {
    pub at: [f32; 3],
    pub yaw: f32,
}

pub(crate) struct MeshData {
    pub texture: usize,
    /// The screen size, from 1, whose panel this is: drawn only with it.
    pub screen: Option<u8>,
    /// It stands about your seat, wherever that is.
    pub yours: bool,
    /// The open sky: drawn last, with stars.
    pub sky: bool,
    /// Copies out of view are left out and the rest drawn nearest first;
    /// otherwise it is drawn whole, its triangles ordered nearest first.
    pub culled: bool,
    /// The distance from the eyes, metres, its copies are drawn from and to.
    pub near: f32,
    pub far: f32,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub placements: Vec<Placement>,
}

pub(crate) struct Texture {
    pub width: u32,
    pub height: u32,
    /// RGBA, 8 bits a channel: the baked light, then the square root of how
    /// bright the surface is itself.
    pub pixels: Vec<u8>,
}

/// A room read, opened and decoded, ready to upload.
pub(crate) struct RoomData {
    pub meshes: Vec<MeshData>,
    pub textures: Vec<Texture>,
    /// Which texture is the tiling detail texture.
    pub detail: Option<usize>,
    /// The screen's middle and size, room metres.
    pub screen: (Vec3, Vec2),
    /// [`CinemaAsset::film_gain`].
    pub film_gain: f32,
    /// It has one seat, so what is drawn whole comes nearest first whichever
    /// way you look.
    pub one_seat: bool,
}

fn damaged() -> Error {
    Error::Unsupported("damaged cinema room".into())
}

/// Everything about a room that takes time, to run off the render thread.
pub(crate) fn load(room: CinemaRoom) -> Result<RoomData> {
    let asset =
        asset(room).ok_or_else(|| Error::Unsupported("cinema assets are unavailable".into()))?;
    let textures = asset
        .textures
        .iter()
        .map(|(file, own)| {
            let open = |file| {
                image::load_from_memory(file)
                    .map_err(|error| Error::Unsupported(format!("cinema texture: {error}")))
            };
            let mut picture = open(file)?.into_rgba8();
            if let Some(own) = own {
                let own = open(own)?.into_luma8();
                if own.dimensions() != picture.dimensions() {
                    return Err(damaged());
                }
                for (texel, own) in picture.pixels_mut().zip(own.pixels()) {
                    texel[3] = own[0];
                }
            }
            Ok(Texture {
                width: picture.width(),
                height: picture.height(),
                pixels: picture.into_raw(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let geometry = asset.geometry.strip_prefix(b"FPXC").ok_or_else(damaged)?;
    let (mut meshes, detail) = placed_meshes(geometry, asset.film)?;
    if detail.is_some_and(|d| d >= textures.len()) {
        return Err(damaged());
    }
    for (size, screen) in (1..).zip(asset.screens) {
        meshes
            .get_mut(screen.mesh as usize)
            .ok_or_else(damaged)?
            .screen = Some(size);
    }
    for &mesh in asset.yours {
        meshes.get_mut(mesh as usize).ok_or_else(damaged)?.yours = true;
    }
    if let Some(sky) = asset.sky {
        meshes.get_mut(sky as usize).ok_or_else(damaged)?.sky = true;
    }
    let seat = asset.only_seat();
    for mesh in &mut meshes {
        if mesh.texture >= textures.len() || Some(mesh.texture) == detail {
            return Err(damaged());
        }
        if !mesh.culled {
            nearest_first(&mesh.vertices, &mut mesh.indices, seat);
        }
    }
    if let Some(seat) = seat {
        meshes.sort_by(|a, b| reach(a, seat).total_cmp(&reach(b, seat)));
    }
    Ok(RoomData {
        meshes,
        textures,
        detail,
        screen: (
            Vec3::from_array(asset.screen_center),
            Vec2::new(asset.screen_width, asset.screen_height),
        ),
        film_gain: asset.film_gain,
        one_seat: seat.is_some(),
    })
}

/// Little-endian fields from the front of a byte slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).ok_or_else(damaged)?;
        self.0 = rest;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("4 bytes"),
        ))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    fn items<T: Pod>(&mut self, count: usize) -> Result<Vec<T>> {
        let bytes = self.take(count.checked_mul(size_of::<T>()).ok_or_else(damaged)?)?;
        Ok(bytemuck::pod_collect_to_vec(bytes))
    }
}

/// The meshes, and the detail texture's index unless it is `u32::MAX`.
fn placed_meshes(bytes: &[u8], film: Option<&[u8]>) -> Result<(Vec<MeshData>, Option<usize>)> {
    let mut r = Reader(bytes);
    let mut film = film.map(Reader);
    if r.u32()? != 4 {
        return Err(Error::Unsupported("unknown cinema room version".into()));
    }
    let count = r.u32()?;
    let detail = Some(r.u32()?).filter(|&d| d != u32::MAX);
    let meshes = (0..count)
        .map(|_| {
            let texture = r.u32()? as usize;
            let culled = r.u32()? != 0;
            let (near, far) = (r.f32()?, r.f32()?);
            let (vertices, indices, placements) =
                (r.u32()? as usize, r.u32()? as usize, r.u32()? as usize);
            let mut vertices: Vec<Vertex> = r
                .items::<[u8; FILE_BYTES]>(vertices)?
                .into_iter()
                .map(|file| {
                    let mut vertex = Vertex::zeroed();
                    bytemuck::bytes_of_mut(&mut vertex)[..FILE_BYTES].copy_from_slice(&file);
                    vertex
                })
                .collect();
            if let Some(film) = &mut film {
                for vertex in &mut vertices {
                    vertex.film = film.items(1)?[0];
                }
            }
            let indices: Vec<u32> = r.items(indices)?;
            let placements: Vec<Placement> = r.items(placements)?;
            check(&vertices, &indices)?;
            if placements.is_empty()
                || placements
                    .iter()
                    .any(|p| p.at.iter().chain([&p.yaw]).any(|c| !c.is_finite()))
            {
                return Err(damaged());
            }
            Ok(MeshData {
                texture,
                screen: None,
                yours: false,
                sky: false,
                culled,
                near,
                far,
                vertices,
                indices,
                placements,
            })
        })
        .collect::<Result<_>>()?;
    if film.is_some_and(|film| !film.0.is_empty()) {
        return Err(damaged());
    }
    Ok((meshes, detail.map(|d| d as usize)))
}

fn check(vertices: &[Vertex], indices: &[u32]) -> Result<()> {
    if vertices.is_empty()
        || indices.is_empty()
        || !indices.len().is_multiple_of(3)
        || indices.iter().any(|&i| i as usize >= vertices.len())
        || vertices.iter().any(|v| {
            v.position.iter().any(|p| !p.is_finite())
                || v.uv.iter().any(|c| !(0.0..=1.0).contains(c))
                || (v.flags >> 3) & 3 > 2
        })
    {
        return Err(Error::Unsupported("invalid cinema mesh".into()));
    }
    Ok(())
}

/// Orders the triangles nearest first, so that the depth test skips shading
/// what nearer things hide: about 1.5 ms a frame at 3744 pixels an eye on
/// the Frame.
fn nearest_first(vertices: &[Vertex], indices: &mut Vec<u32>, seat: Option<Vec3>) {
    let triangles = indices.as_chunks::<3>().0.iter();
    let mut placed: Vec<_> = triangles
        .map(|t| (farness(vertices, t, seat), *t))
        .collect();
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    *indices = placed.into_iter().flat_map(|(_, t)| t).collect();
}

/// How late a triangle is drawn. With one seat, its farthest corner's
/// distance from it, so that a floor comes after what stands on it. With
/// rows, its place from the back of the room to the screen, which is nearest
/// first from any seat, but only looking at the screen.
fn farness(vertices: &[Vertex], triangle: &[u32; 3], seat: Option<Vec3>) -> f32 {
    let corners = triangle.map(|i| Vec3::from(vertices[i as usize].position));
    match seat {
        Some(seat) => corners
            .iter()
            .map(|c| c.distance_squared(seat))
            .fold(0.0, f32::max),
        None => -corners.iter().map(|c| c.z).sum::<f32>(),
    }
}

/// How late a mesh drawn whole comes, by its farthest corner: the sofa you
/// sit on, then the furniture, then the walls. The copies of the others keep
/// their places, before all of these.
fn reach(mesh: &MeshData, seat: Vec3) -> f32 {
    if mesh.culled {
        return 0.0;
    }
    let corners = mesh.vertices.iter().map(|v| Vec3::from(v.position));
    corners
        .map(|c| c.distance_squared(seat))
        .fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_one_seat_what_is_near_comes_first_behind_it_too() {
        let at = |x: f32, z: f32| Vertex {
            position: [x, 0.0, z],
            ..Zeroable::zeroed()
        };
        // Behind the seat at the origin: a wall, then a sofa in front of it.
        let vertices = [
            at(-1.0, 3.0),
            at(0.0, 3.0),
            at(1.0, 3.0),
            at(-1.0, 1.0),
            at(0.0, 1.0),
            at(1.0, 1.0),
        ];
        let mut indices = vec![0, 1, 2, 3, 4, 5];
        nearest_first(&vertices, &mut indices, None);
        assert_eq!(indices, [0, 1, 2, 3, 4, 5]);
        nearest_first(&vertices, &mut indices, Some(Vec3::ZERO));
        assert_eq!(indices, [3, 4, 5, 0, 1, 2]);
    }

    #[test]
    fn every_room_built_in_loads() {
        for room in CinemaRoom::ALL.into_iter().filter(|r| r.is_available()) {
            let seat = asset(room).unwrap().only_seat();
            let RoomData {
                meshes,
                textures,
                detail,
                one_seat,
                ..
            } = load(room).unwrap();
            assert_eq!(one_seat, seat.is_some());
            let lit = meshes.iter().flat_map(|m| &m.vertices);
            assert_eq!(
                lit.map(|v| v.film).any(|film| film != [0; 8]),
                room.film_light(),
                "{room:?}"
            );
            for t in &textures {
                assert_eq!(t.pixels.len(), (t.width * t.height * 4) as usize);
            }
            assert!(detail.is_none_or(|d| d < textures.len()));
            if let Some(seat) = seat {
                let reaches = meshes.iter().map(|m| reach(m, seat));
                assert!(reaches.is_sorted(), "nearest mesh first in {room:?}");
            }
            for mesh in meshes.iter().filter(|m| !m.culled) {
                let triangles = mesh.indices.as_chunks::<3>().0.iter();
                assert!(
                    triangles.is_sorted_by_key(|t| farness(&mesh.vertices, t, seat)),
                    "nearest first in {room:?}"
                );
            }
        }
    }
}

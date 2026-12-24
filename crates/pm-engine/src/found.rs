//! Maps of what was found in a photo, for masks. Whoever finds things needs a
//! small version of the photo, and hands back a map of the same size.
//!
//! A map does not hold how much is covered, but how to work it out from the colour
//! of a pixel ("Guided Image Filtering", He, Sun and Tang, 2010). So a small map
//! still follows the finest edges in the photo.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use half::f16;
use pm_edit::Find;
use rayon::prelude::*;
use wgpu::TextureUsages as Use;

use crate::photo::unturned;
use crate::{Develop, Photo, color};

/// A small upright version of a photo, as the camera saw it: before the lens and
/// anything else is corrected.
pub struct Small {
    pub width: usize,
    pub height: usize,
    /// White-balanced light in the camera's own colours.
    pub pixels: Vec<[f32; 3]>,
    /// How far each pixel has run into the sensor's limit, from 0 to 1. Its colour
    /// then says nothing.
    pub blown: Vec<f32>,
    /// Turns them into linear sRGB.
    pub to_srgb: [[f32; 3]; 3],
}

/// Where something is in a photo. The cube roots of a pixel's three colours, times
/// the first three numbers, plus the last one, is how much of it is covered.
pub struct Map {
    pub width: usize,
    pub height: usize,
    pub texels: Vec<[f16; 4]>,
    /// For distances: where a photo like this is most likely in focus.
    pub focus: f32,
}

/// The maps of one photo.
#[derive(Clone)]
pub(crate) struct Maps {
    pub all: Vec<(Find, Arc<Map>)>,
    /// One layer for each.
    pub texture: wgpu::TextureView,
    /// Tells them apart when deciding what has to be drawn again.
    pub id: u32,
}

impl Maps {
    pub fn place(&self, find: &Find) -> Option<u32> {
        self.all.iter().position(|(known, _)| known == find).map(|i| i as u32)
    }

    /// The same, or while that is being worked out, how an object was before the
    /// last clicks on it.
    pub fn nearest(&self, find: &Find) -> Option<u32> {
        let exact = self.place(find);
        let Find::Object { area, picks } = find else { return exact };
        exact.or_else(|| {
            let same = |known: &Find| match known {
                Find::Object { area: a, picks: p } => {
                    a == area && (picks.starts_with(p) || p.starts_with(picks))
                }
                _ => false,
            };
            self.all.iter().position(|(known, _)| same(known)).map(|i| i as u32)
        })
    }
}

impl Photo {
    /// Whether the photo has the map for this.
    pub fn has_map(&self, find: &Find) -> bool {
        self.maps.as_ref().is_some_and(|maps| maps.place(find).is_some())
    }

    pub(crate) fn map(&self, find: &Find) -> Option<&Map> {
        let maps = self.maps.as_ref()?;
        Some(&maps.all[maps.place(find)? as usize].1)
    }

    /// The maps it has, to give them to another version of the same photo.
    pub fn maps(&self) -> Vec<(Find, Arc<Map>)> {
        self.maps.as_ref().map(|m| m.all.clone()).unwrap_or_default()
    }
}

/// Room for a number of maps, one to a layer.
pub(crate) fn room(gpu: &crate::Gpu, (width, height): (u32, u32), layers: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("found"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: Use::TEXTURE_BINDING | Use::COPY_DST,
        view_formats: &[],
    })
}

pub(crate) fn fill_layer(
    gpu: &crate::Gpu,
    texture: &wgpu::Texture,
    layer: u32,
    texels: &[[f16; 4]],
) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
            ..texture.as_image_copy()
        },
        bytemuck::cast_slice(texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(texture.width() * 8),
            rows_per_image: None,
        },
        wgpu::Extent3d { depth_or_array_layers: 1, ..texture.size() },
    );
}

pub(crate) fn layered(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

impl Develop {
    /// Replaces the maps of a photo. All of them have the same size.
    pub fn set_maps(&self, photo: &mut Photo, maps: Vec<(Find, Arc<Map>)>) -> Result<()> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let Some((_, first)) = maps.first() else {
            photo.maps = None;
            return Ok(());
        };
        let (width, height) = (first.width, first.height);
        let fits = |map: &Map| {
            (map.width, map.height) == (width, height) && map.texels.len() == width * height
        };
        ensure!(maps.iter().all(|(_, map)| fits(map)), "the maps differ in size");
        let texture = room(&self.gpu, (width as u32, height as u32), maps.len() as u32);
        for (i, (_, map)) in maps.iter().enumerate() {
            fill_layer(&self.gpu, &texture, i as u32, &map.texels);
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        photo.maps = Some(Maps { all: maps, texture: layered(&texture), id });
        Ok(())
    }

    /// A small version of a photo with at least this many pixels on its long side,
    /// unless the photo itself has fewer. For threads in the background.
    pub fn small(&self, photo: &Photo, long_side: u32) -> Result<Small> {
        Ok(self.part(photo, [0.0, 0.0, 1.0, 1.0], long_side)?.0)
    }

    /// The same for a part of the photo: left, top, right and bottom as fractions
    /// of it. What comes back may cover a little more, which is said along with it.
    pub fn part(&self, photo: &Photo, area: [f32; 4], long_side: u32) -> Result<(Small, [f32; 4])> {
        let half = photo.half.texture();
        let turns = photo.frame.quarter_turns % 4;
        // Where its corners are in the photo as it is stored.
        let corner = |x: f32, y: f32| {
            let [u, v] = unturned([[0.0, 0.0, f64::from(x)], [0.0, 0.0, f64::from(y)]], turns);
            [u[2] as f32, v[2] as f32]
        };
        let (a, b) = (corner(area[0], area[1]), corner(area[2], area[3]));
        let (least, most) = ([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])]);
        let shown = (most[0] - least[0]) * half.width() as f32;
        let longest = shown.max((most[1] - least[1]) * half.height() as f32) as u32;
        let level = (longest / long_side.max(1)).checked_ilog2().unwrap_or(0);
        let level = level.min(half.mip_level_count() - 1);
        let whole = [half.width(), half.height()].map(|v| (v >> level).max(1));
        let start: [u32; 2] =
            std::array::from_fn(|i| ((least[i] * whole[i] as f32 + 1e-3) as u32).min(whole[i] - 1));
        let end: [u32; 2] = std::array::from_fn(|i| {
            ((most[i] * whole[i] as f32 - 1e-3).ceil() as u32).clamp(start[i] + 1, whole[i])
        });
        let size = (end[0] - start[0], end[1] - start[1]);
        let copy = self.gpu.texture("small", size, 1, half.format(), Use::COPY_DST | Use::COPY_SRC);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: level,
                origin: wgpu::Origin3d { x: start[0], y: start[1], z: 0 },
                ..half.as_image_copy()
            },
            copy.as_image_copy(),
            copy.size(),
        );
        let bytes = self.gpu.read(encoder, &copy, &self.gpu.room_for(&copy)?)?;
        let texels = bytes.as_chunks::<8>().0;
        let (w, h) = (size.0 as usize, size.1 as usize);
        ensure!(texels.len() == w * h, "an incomplete picture");
        let (width, height) = if turns % 2 == 1 { (h, w) } else { (w, h) };
        let (pixels, blown) = (0..width * height)
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i % width, i / width);
                let (x, y) = match turns {
                    1 => (y, h - 1 - x),
                    2 => (w - 1 - x, h - 1 - y),
                    3 => (w - 1 - y, x),
                    _ => (x, y),
                };
                let texel: [f16; 4] = bytemuck::pod_read_unaligned(&texels[y * w + x]);
                let [r, g, b, blown] = texel.map(f16::to_f32);
                ([r, g, b], blown)
            })
            .unzip();
        let to_srgb = color::mul(&color::work_to_srgb(), &color::camera_to_work(&photo.xyz_to_cam));
        let to_srgb = to_srgb.map(|row| row.map(|v| v as f32));
        // Back to where that is in the upright photo.
        let upright = |at: [u32; 2]| {
            let [u, v] = [0, 1].map(|i| at[i] as f32 / whole[i] as f32);
            match turns {
                1 => [1.0 - v, u],
                2 => [1.0 - u, 1.0 - v],
                3 => [v, 1.0 - u],
                _ => [u, v],
            }
        };
        let (a, b) = (upright(start), upright(end));
        let covers = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])];
        Ok((Small { width, height, pixels, blown, to_srgb }, covers))
    }
}

impl Map {
    /// Whether there is next to nothing in it.
    pub fn is_blank(&self) -> bool {
        self.texels.iter().all(|t| t.iter().all(|v| v.to_f32().abs() < 0.05))
    }

    /// How much is covered at a place, as a fraction of the photo, that has this
    /// colour.
    pub(crate) fn at(&self, place: [f32; 2], colour: [f32; 3]) -> f32 {
        let spot = |v: f32, size: usize| ((v * size as f32).max(0.0) as usize).min(size - 1);
        let (x, y) = (spot(place[0], self.width), spot(place[1], self.height));
        let [r, g, b, more] = self.texels[y * self.width + x].map(f16::to_f32);
        let [red, green, blue] = colour.map(|v| v.max(0.0).cbrt());
        (r * red + g * green + b * blue + more).clamp(0.0, 1.0)
    }

    /// The numbers one after the other, for keeping them in a file.
    pub fn to_bytes(&self) -> Vec<u8> {
        let size = [self.width as u32, self.height as u32];
        let texels = bytemuck::cast_slice::<_, u8>(&self.texels);
        [bytemuck::cast_slice(&size), bytemuck::bytes_of(&self.focus), texels].concat()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (size, rest) = bytes.split_first_chunk::<8>().context("it is too short")?;
        let (focus, texels) = rest.split_first_chunk::<4>().context("it is too short")?;
        let [width, height] = bytemuck::pod_read_unaligned::<[u32; 2]>(size).map(|v| v as usize);
        let whole = width.checked_mul(height).and_then(|n| n.checked_mul(8));
        ensure!(whole == Some(texels.len()) && width > 0 && height > 0, "it has another size");
        let read = |texel: &[u8; 8]| bytemuck::pod_read_unaligned::<[f16; 4]>(texel);
        let texels = texels.as_chunks::<8>().0.iter().map(read).collect();
        Ok(Self { width, height, texels, focus: f32::from_le_bytes(*focus) })
    }
}

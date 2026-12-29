//! Pictures in another size, for each kind of numbers that PhotoMagic keeps them in.
//!
//! This is all that uses `fast_image_resize`. That library is built again for every kind
//! of pixel in every crate that calls it, which took longer than all of our own code. So
//! nothing here is generic on the outside, and only the kinds that are needed are built.

use anyhow::{Result, anyhow};
use bytemuck::Pod;
use fast_image_resize::images::{TypedImage, TypedImageRef};
use fast_image_resize::pixels::{F32, F32x3, U8x3, U8x4, U16x3};
use fast_image_resize::{FilterType, PixelTrait, ResizeAlg, ResizeOptions, Resizer};

/// Width and height.
pub type Size = (u32, u32);

/// How pixels are weighed. Both look at all that a new pixel covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    /// Quick, and never darker or lighter than what was there.
    Bilinear,
    /// Keeps the most detail.
    Lanczos,
}

/// Which part of a picture to take, and how.
#[derive(Clone, Copy, Debug)]
pub struct How {
    pub filter: Filter,
    /// Left, top, width and height in pixels. All of it without.
    pub part: Option<[f64; 4]>,
}

impl How {
    pub fn all(filter: Filter) -> Self {
        Self { filter, part: None }
    }

    pub fn part(filter: Filter, part: [f64; 4]) -> Self {
        Self { filter, part: Some(part) }
    }
}

/// Three numbers of 8 bits for each pixel.
pub fn rgb8(numbers: &[u8], from: Size, to: Size, how: How) -> Result<Vec<u8>> {
    resized::<U8x3, _>(numbers, from, to, how)
}

/// Four numbers of 8 bits for each pixel, of which the last is like the others.
pub fn rgbx8(numbers: &[u8], from: Size, to: Size, how: How) -> Result<Vec<u8>> {
    resized::<U8x4, _>(numbers, from, to, how)
}

/// Three numbers of 16 bits for each pixel.
pub fn rgb16(numbers: &[u16], from: Size, to: Size, how: How) -> Result<Vec<u16>> {
    resized::<U16x3, _>(numbers, from, to, how)
}

/// Three numbers of any size for each pixel.
pub fn light(numbers: &[f32], from: Size, to: Size, how: How) -> Result<Vec<f32>> {
    resized::<F32x3, _>(numbers, from, to, how)
}

/// One number of any size for each pixel.
pub fn plane(numbers: &[f32], from: Size, to: Size, how: How) -> Result<Vec<f32>> {
    resized::<F32, _>(numbers, from, to, how)
}

fn resized<P: PixelTrait, T: Pod>(numbers: &[T], from: Size, to: Size, how: How) -> Result<Vec<T>> {
    let failed = |e: &dyn std::fmt::Display| anyhow!("the picture could not be resized: {e}");
    let each = size_of::<P>() / size_of::<T>();
    let mut out = vec![T::zeroed(); to.0 as usize * to.1 as usize * each];
    let source = TypedImageRef::<P>::from_buffer(from.0, from.1, bytemuck::cast_slice(numbers));
    let target = TypedImage::<P>::from_buffer(to.0, to.1, bytemuck::cast_slice_mut(&mut out));
    let (source, mut target) = (source.map_err(|e| failed(&e))?, target.map_err(|e| failed(&e))?);
    let filter = match how.filter {
        Filter::Bilinear => FilterType::Bilinear,
        Filter::Lanczos => FilterType::Lanczos3,
    };
    let mut options =
        ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter)).use_alpha(false);
    if let Some([left, top, width, height]) = how.part {
        options = options.crop(left, top, width, height);
    }
    Resizer::new().resize_typed(&source, &mut target, &options).map_err(|e| failed(&e))?;
    Ok(out)
}

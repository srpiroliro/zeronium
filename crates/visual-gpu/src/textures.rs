use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, Weak};

use zeronium_visual::TextureData;
use zeronium_visual::image::{Image, Pixels};

const BUDGET_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Space {
    Color,
    Raw,
}

#[derive(Clone)]
pub(crate) struct Loaded {
    pub(crate) view: wgpu::TextureView,
    pub(crate) mips: u32,
}

type Key = (u64, usize, Space);

struct Entry {
    key: Key,
    loaded: Result<Loaded, String>,
    size: usize,
    used: u64,
}

struct Alias {
    bytes: Weak<[u8]>,
    hash: u64,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    aliases: Vec<Alias>,
    clock: u64,
}

#[derive(Default)]
pub(crate) struct Textures {
    state: Mutex<State>,
}

fn bytes_of(data: &TextureData) -> &Arc<[u8]> {
    match data {
        TextureData::Encoded(bytes) => bytes,
        TextureData::Rgba { pixels, .. } => pixels,
    }
}

fn content_hash(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

impl Textures {
    pub(crate) fn get(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        data: &TextureData,
        space: Space,
    ) -> Result<Loaded, String> {
        let bytes = bytes_of(data);
        let known = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.aliases.retain(|a| a.bytes.strong_count() > 0);
            state
                .aliases
                .iter()
                .find(|a| std::ptr::addr_eq(a.bytes.as_ptr(), Arc::as_ptr(bytes)))
                .map(|a| a.hash)
        };
        let hash = known.unwrap_or_else(|| content_hash(bytes));
        let key = (hash, bytes.len(), space);
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let state = &mut *guard;
            if known.is_none() {
                state.aliases.push(Alias {
                    bytes: Arc::downgrade(bytes),
                    hash,
                });
            }
            state.clock += 1;
            if let Some(entry) = state.entries.iter_mut().find(|e| e.key == key) {
                entry.used = state.clock;
                return entry.loaded.clone();
            }
        }
        let loaded = zeronium_visual::image::decode_texture(data)
            .and_then(|image| upload(device, queue, &image, space));
        if let Err(error) = &loaded {
            tracing::warn!(%error, "visual texture unusable");
        }
        let size = loaded.as_ref().map_or(1024, |(_, size)| *size);
        let loaded = loaded.map(|(loaded, _)| loaded);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.clock += 1;
        if let Some(entry) = state.entries.iter_mut().find(|e| e.key == key) {
            entry.used = state.clock;
            return entry.loaded.clone();
        }
        state.entries.push(Entry {
            key,
            loaded: loaded.clone(),
            size,
            used: state.clock,
        });
        while state.entries.iter().map(|e| e.size).sum::<usize>() > BUDGET_BYTES
            && state.entries.len() > 1
        {
            let oldest = state
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.used)
                .map(|(i, _)| i)
                .expect("not empty");
            state.entries.swap_remove(oldest);
        }
        loaded
    }
}

fn half(value: f32) -> u16 {
    let value = if value.is_finite() {
        value.clamp(0.0, 65504.0)
    } else {
        0.0
    };
    let bits = value.to_bits();
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x7f_ffff;
    if exponent <= 0 {
        0
    } else {
        ((exponent as u16) << 10) | (mantissa >> 13) as u16
    }
}

fn mip_count(mut w: u32, mut h: u32) -> u32 {
    let mut mips = 1;
    while w > 1 || h > 1 {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        mips += 1;
    }
    mips
}

/// Downsample an RGBA8 image by 2× using exact integer box filtering
/// (`(a + b + c + d + 2) >> 2`, identical to `((a + b + c + d) / 4.0).round()`).
fn downsample_rgba8_into(src: &[u8], w: usize, h: usize, out: &mut Vec<u8>) -> (usize, usize) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    out.clear();
    out.reserve(nw * nh * 4);
    let row_bytes = w * 4;
    if w >= 2 {
        let pair_bytes = nw * 8;
        for y in 0..nh {
            let sy0 = y * 2;
            let sy1 = (sy0 + 1).min(h - 1);
            let row0 = &src[sy0 * row_bytes..sy0 * row_bytes + pair_bytes];
            let row1 = &src[sy1 * row_bytes..sy1 * row_bytes + pair_bytes];
            for (p0, p1) in row0.chunks_exact(8).zip(row1.chunks_exact(8)) {
                out.extend_from_slice(&[
                    ((u16::from(p0[0]) + u16::from(p0[4]) + u16::from(p1[0]) + u16::from(p1[4]) + 2)
                        >> 2) as u8,
                    ((u16::from(p0[1]) + u16::from(p0[5]) + u16::from(p1[1]) + u16::from(p1[5]) + 2)
                        >> 2) as u8,
                    ((u16::from(p0[2]) + u16::from(p0[6]) + u16::from(p1[2]) + u16::from(p1[6]) + 2)
                        >> 2) as u8,
                    ((u16::from(p0[3]) + u16::from(p0[7]) + u16::from(p1[3]) + u16::from(p1[7]) + 2)
                        >> 2) as u8,
                ]);
            }
        }
    } else {
        // w == 1: each 2x2 tap samples sx=0 twice, so (2a + 2b + 2) >> 2 == (a + b + 1) >> 1.
        for y in 0..nh {
            let sy0 = y * 2;
            let sy1 = (sy0 + 1).min(h - 1);
            let p0 = &src[sy0 * 4..sy0 * 4 + 4];
            let p1 = &src[sy1 * 4..sy1 * 4 + 4];
            out.extend_from_slice(&[
                ((u16::from(p0[0]) + u16::from(p1[0]) + 1) >> 1) as u8,
                ((u16::from(p0[1]) + u16::from(p1[1]) + 1) >> 1) as u8,
                ((u16::from(p0[2]) + u16::from(p1[2]) + 1) >> 1) as u8,
                ((u16::from(p0[3]) + u16::from(p1[3]) + 1) >> 1) as u8,
            ]);
        }
    }
    (nw, nh)
}

fn downsample_f32_into(src: &[f32], w: usize, h: usize, out: &mut Vec<f32>) -> (usize, usize) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    out.clear();
    out.reserve(nw * nh * 4);
    let row_floats = w * 4;
    if w >= 2 {
        let pair_floats = nw * 8;
        for y in 0..nh {
            let sy0 = y * 2;
            let sy1 = (sy0 + 1).min(h - 1);
            let row0 = &src[sy0 * row_floats..sy0 * row_floats + pair_floats];
            let row1 = &src[sy1 * row_floats..sy1 * row_floats + pair_floats];
            for (p0, p1) in row0.chunks_exact(8).zip(row1.chunks_exact(8)) {
                out.extend_from_slice(&[
                    (p0[0] + p0[4] + p1[0] + p1[4]) * 0.25,
                    (p0[1] + p0[5] + p1[1] + p1[5]) * 0.25,
                    (p0[2] + p0[6] + p1[2] + p1[6]) * 0.25,
                    (p0[3] + p0[7] + p1[3] + p1[7]) * 0.25,
                ]);
            }
        }
    } else {
        for y in 0..nh {
            let sy0 = y * 2;
            let sy1 = (sy0 + 1).min(h - 1);
            let p0 = &src[sy0 * 4..sy0 * 4 + 4];
            let p1 = &src[sy1 * 4..sy1 * 4 + 4];
            out.extend_from_slice(&[
                (p0[0] + p1[0]) * 0.5,
                (p0[1] + p1[1]) * 0.5,
                (p0[2] + p1[2]) * 0.5,
                (p0[3] + p1[3]) * 0.5,
            ]);
        }
    }
    (nw, nh)
}

/// Walks every mip level of an RGBA8 image, borrowing `level0` directly without cloning it
/// and reusing two small scratch buffers for levels 1..N.
fn for_each_mip_rgba8(
    level0: &[u8],
    width: u32,
    height: u32,
    mut emit: impl FnMut(u32, u32, u32, &[u8]),
) -> (u32, usize) {
    let mut w = width as usize;
    let mut h = height as usize;
    let mut mips = 1u32;
    let mut total = level0.len();
    emit(0, width, height, level0);
    if w == 1 && h == 1 {
        return (mips, total);
    }
    let mut cur = Vec::with_capacity(((w / 2).max(1)) * ((h / 2).max(1)) * 4);
    let mut next = Vec::new();
    let (nw, nh) = downsample_rgba8_into(level0, w, h, &mut cur);
    (w, h) = (nw, nh);
    total += cur.len();
    emit(mips, w as u32, h as u32, &cur);
    mips += 1;
    while w > 1 || h > 1 {
        let (nw, nh) = downsample_rgba8_into(&cur, w, h, &mut next);
        (w, h) = (nw, nh);
        total += next.len();
        emit(mips, w as u32, h as u32, &next);
        mips += 1;
        std::mem::swap(&mut cur, &mut next);
    }
    (mips, total)
}

fn encode_f16_into(pixels: &[f32], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(pixels.len() * 2);
    for &v in pixels {
        out.extend_from_slice(&half(v).to_le_bytes());
    }
}

fn for_each_mip_f32(
    level0: &[f32],
    width: u32,
    height: u32,
    mut emit: impl FnMut(u32, u32, u32, &[u8]),
) -> (u32, usize) {
    let mut w = width as usize;
    let mut h = height as usize;
    let mut mips = 1u32;
    let mut half_buf = Vec::with_capacity(level0.len() * 2);
    encode_f16_into(level0, &mut half_buf);
    let mut total = half_buf.len();
    emit(0, width, height, &half_buf);
    if w == 1 && h == 1 {
        return (mips, total);
    }
    let mut cur = Vec::with_capacity(((w / 2).max(1)) * ((h / 2).max(1)) * 4);
    let mut next = Vec::new();
    let (nw, nh) = downsample_f32_into(level0, w, h, &mut cur);
    (w, h) = (nw, nh);
    encode_f16_into(&cur, &mut half_buf);
    total += half_buf.len();
    emit(mips, w as u32, h as u32, &half_buf);
    mips += 1;
    while w > 1 || h > 1 {
        let (nw, nh) = downsample_f32_into(&cur, w, h, &mut next);
        (w, h) = (nw, nh);
        encode_f16_into(&next, &mut half_buf);
        total += half_buf.len();
        emit(mips, w as u32, h as u32, &half_buf);
        mips += 1;
        std::mem::swap(&mut cur, &mut next);
    }
    (mips, total)
}

fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    space: Space,
) -> Result<(Loaded, usize), String> {
    let largest = device.limits().max_texture_dimension_2d;
    if image.width.max(image.height) > largest {
        return Err(format!(
            "a {}x{} image is larger than this GPU's {largest}px textures",
            image.width, image.height
        ));
    }
    let flipped;
    let image = if space == Space::Raw {
        flipped = flip_rows(image);
        &flipped
    } else {
        image
    };
    let (base_format, bpp) = match &image.pixels {
        Pixels::Rgba8(_) => (wgpu::TextureFormat::Rgba8Unorm, 4u32),
        Pixels::RgbaF32(_) => (wgpu::TextureFormat::Rgba16Float, 8u32),
    };
    let format = match (base_format, space) {
        (wgpu::TextureFormat::Rgba8Unorm, Space::Color) => wgpu::TextureFormat::Rgba8UnormSrgb,
        (format, _) => format,
    };
    let mips = mip_count(image.width, image.height);
    let mut size = 0usize;
    let texture = crate::guarded(device, || {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("visual texture"),
            size: wgpu::Extent3d {
                width: image.width,
                height: image.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let write_mip = |mip_level: u32, w: u32, h: u32, bytes: &[u8]| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * bpp),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        };
        let (written_mips, total) = match &image.pixels {
            Pixels::Rgba8(pixels) => {
                for_each_mip_rgba8(pixels, image.width, image.height, write_mip)
            }
            Pixels::RgbaF32(pixels) => {
                for_each_mip_f32(pixels, image.width, image.height, write_mip)
            }
        };
        debug_assert_eq!(written_mips, mips);
        size = total;
        texture
    })?;
    Ok((
        Loaded {
            view: texture.create_view(&Default::default()),
            mips,
        },
        size,
    ))
}

fn flip_rows(image: &Image) -> Image {
    fn flip<T: Copy>(pixels: &[T], width: usize) -> Vec<T> {
        pixels
            .chunks_exact(width * 4)
            .rev()
            .flatten()
            .copied()
            .collect()
    }
    let width = image.width as usize;
    Image {
        width: image.width,
        height: image.height,
        pixels: match &image.pixels {
            Pixels::Rgba8(p) => Pixels::Rgba8(flip(p, width)),
            Pixels::RgbaF32(p) => Pixels::RgbaF32(flip(p, width)),
        },
    }
}

pub(crate) fn solid(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    rgba: [u8; 4],
) -> wgpu::TextureView {
    use wgpu::util::DeviceExt;
    device
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("visual solid texture"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &rgba,
        )
        .create_view(&Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(image: &Image) -> (Vec<u8>, u32, wgpu::TextureFormat) {
        let mut data = Vec::new();
        match &image.pixels {
            Pixels::Rgba8(pixels) => {
                let (mips, _) = for_each_mip_rgba8(pixels, image.width, image.height, |_, _, _, b| {
                    data.extend_from_slice(b);
                });
                (data, mips, wgpu::TextureFormat::Rgba8Unorm)
            }
            Pixels::RgbaF32(pixels) => {
                let (mips, _) = for_each_mip_f32(pixels, image.width, image.height, |_, _, _, b| {
                    data.extend_from_slice(b);
                });
                (data, mips, wgpu::TextureFormat::Rgba16Float)
            }
        }
    }

    fn reference_downsample_rgba8(src: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut out = Vec::with_capacity(nw * nh * 4);
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let mut sum = 0.0f32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(w - 1);
                        let sy = (y * 2 + dy).min(h - 1);
                        sum += f32::from(src[(sy * w + sx) * 4 + c]);
                    }
                    out.push((sum / 4.0).round().clamp(0.0, 255.0) as u8);
                }
            }
        }
        (out, nw, nh)
    }

    #[test]
    fn halves_round_trip_light_values() {
        assert_eq!(half(0.0), 0);
        assert_eq!(half(1.0), 0x3c00);
        assert_eq!(half(2.0), 0x4000);
        assert_eq!(half(0.5), 0x3800);
        assert_eq!(half(f32::INFINITY), 0);
        assert_eq!(half(1e9), 0x7bff);
    }

    #[test]
    fn mip_chains_reach_one_texel() {
        let image = Image {
            width: 5,
            height: 2,
            pixels: Pixels::Rgba8(vec![200; 5 * 2 * 4]),
        };
        let (data, mips, _) = levels(&image);
        assert_eq!(mips, 3);
        assert_eq!(data.len(), 5 * 2 * 4 + 2 * 4 + 4);
        assert_eq!(&data[data.len() - 4..], [200; 4]);
    }

    #[test]
    fn mipmap_downsampling_matches_reference_for_even_odd_and_1xn_dimensions() {
        let cases: [(u32, u32); 8] = [
            (4, 4),   // even x even
            (8, 6),   // even x even rectangular
            (5, 3),   // odd x odd
            (7, 4),   // odd x even
            (1, 5),   // 1 x N (odd)
            (1, 4),   // 1 x N (even)
            (5, 1),   // N x 1 (odd)
            (1, 1),   // 1 x 1
        ];
        for (w, h) in cases {
            let mut seed = 0x1234_5678u32 ^ (w << 16) ^ h;
            let pixels: Vec<u8> = (0..(w * h * 4))
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect();
            let image = Image {
                width: w,
                height: h,
                pixels: Pixels::Rgba8(pixels.clone()),
            };
            let (actual, mips, _) = levels(&image);
            assert_eq!(mips, mip_count(w, h), "mip_count for {w}x{h}");

            // Build reference mip chain with f32 box filter.
            let mut expected = pixels.clone();
            let mut prev = pixels;
            let (mut cw, mut ch) = (w as usize, h as usize);
            let mut expected_mips = 1u32;
            while cw > 1 || ch > 1 {
                let (next, nw, nh) = reference_downsample_rgba8(&prev, cw, ch);
                expected.extend_from_slice(&next);
                prev = next;
                (cw, ch) = (nw, nh);
                expected_mips += 1;
            }
            assert_eq!(mips, expected_mips, "mips for {w}x{h}");
            assert_eq!(actual, expected, "bit-exact mip chain for {w}x{h}");
        }
    }

    #[test]
    fn mipmap_level0_is_borrowed_without_cloning() {
        let pixels = vec![10u8, 20, 30, 40, 50, 60, 70, 80];
        let ptr = pixels.as_ptr();
        let mut saw_level0_ptr = None;
        for_each_mip_rgba8(&pixels, 2, 1, |mip, _, _, slice| {
            if mip == 0 {
                saw_level0_ptr = Some(slice.as_ptr());
            }
        });
        assert_eq!(saw_level0_ptr, Some(ptr));
    }

    #[test]
    fn raw_images_flip_to_bottom_row_first() {
        let image = Image {
            width: 1,
            height: 2,
            pixels: Pixels::Rgba8(vec![1, 1, 1, 1, 2, 2, 2, 2]),
        };
        let Pixels::Rgba8(pixels) = flip_rows(&image).pixels else {
            unreachable!()
        };
        assert_eq!(pixels, [2, 2, 2, 2, 1, 1, 1, 1]);
    }
}

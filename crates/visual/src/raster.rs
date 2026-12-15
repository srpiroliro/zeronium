use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Barrier, OnceLock};

use crate::scene::{Camera, Scene, V3, View, add, dot, normalize, scale, sub};
use crate::style::{Color, TextSize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quality {
    Draft,
    Final,
}

#[derive(Debug, Clone, Default)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub hints: Vec<([f32; 2], f32, String)>,
    pub labels: Vec<RasterLabel>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RasterLabel {
    pub at: [f32; 2],
    pub text: String,
    pub color: Color,
    pub size: TextSize,
}

const SAMPLE_BUDGET: f32 = 6_000_000.0;
const EDGE_DEPTH: f32 = 0.02;
const EDGE_SHADE: f32 = 0.78;
const PARALLEL_PIXEL_THRESHOLD: usize = 16_384;
const LUT_SIZE: usize = 256;

#[derive(Clone, Copy)]
struct Vertex {
    p: V3,
    c: [f32; 4],
}

#[derive(Clone, Copy)]
struct Poly<T: Copy, const N: usize> {
    buf: [T; N],
    len: usize,
}

impl<T: Copy, const N: usize> Poly<T, N> {
    #[inline]
    fn new(fill: T) -> Self {
        Self {
            buf: [fill; N],
            len: 0,
        }
    }

    #[inline]
    fn push(&mut self, item: T) {
        debug_assert!(self.len < N);
        if self.len < N {
            self.buf[self.len] = item;
            self.len += 1;
        }
    }

    #[inline]
    fn as_slice(&self) -> &[T] {
        &self.buf[..self.len]
    }
}

const _: () = assert!(std::mem::size_of::<AtomicU32>() == std::mem::size_of::<u32>());
const _: () = assert!(std::mem::align_of::<AtomicU32>() == std::mem::align_of::<u32>());

/// Reinterprets an exclusively borrowed `&mut [u32]` as `&[AtomicU32]` for the
/// duration of the borrow (identical to unstable `AtomicU32::from_mut_slice`).
#[inline]
fn as_atomic_slice(buf: &mut [u32]) -> &[AtomicU32] {
    // SAFETY: `AtomicU32` has identical size, alignment, and bit validity to `u32`,
    // and `&mut [u32]` guarantees exclusive access for the lifetime of the returned slice.
    unsafe { std::slice::from_raw_parts(buf.as_mut_ptr().cast::<AtomicU32>(), buf.len()) }
}

struct Grid {
    width: usize,
    height: usize,
    k: f32,
}

struct Band<'a> {
    y0: usize,
    y1: usize,
    width: usize,
    color: &'a mut [[f32; 4]],
    depth: &'a [AtomicU32],
}

#[derive(Clone, Copy)]
struct Dot {
    x: f32,
    y: f32,
    z: f32,
    r2: f32,
    min_x: usize,
    max_x: usize,
    min_y: usize,
    max_y: usize,
    c: [f32; 4],
}

impl Dot {
    fn new(
        x: f32,
        y: f32,
        z: f32,
        r: f32,
        c: [f32; 4],
        grid_w: usize,
        grid_h: usize,
    ) -> Option<Self> {
        let min_y = (y - r).floor().max(0.0) as usize;
        let max_y = ((y + r).ceil() as isize).min(grid_h as isize - 1);
        let min_x = (x - r).floor().max(0.0) as usize;
        let max_x = ((x + r).ceil() as isize).min(grid_w as isize - 1);
        if max_y < min_y as isize || max_x < min_x as isize {
            return None;
        }
        Some(Self {
            x,
            y,
            z,
            r2: r * r,
            min_x,
            max_x: max_x as usize,
            min_y,
            max_y: max_y as usize,
            c,
        })
    }
}

#[derive(Clone, Copy)]
struct PreparedTri {
    min_x: usize,
    max_x: usize,
    min_y: usize,
    max_y: usize,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    cx: f32,
    cy: f32,
    inv_area: f32,
    dw0_dx: f32,
    dw1_dx: f32,
    dw2_dx: f32,
    inv_z: [f32; 3],
    c0: [f32; 4],
    c1: [f32; 4],
    c2: [f32; 4],
    flat: bool,
}

impl PreparedTri {
    #[inline]
    fn new(tri: [Sample; 3], grid_w: usize, grid_h: usize) -> Option<Self> {
        let [a, b, c] = tri;
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if !area.is_finite() || area.abs() < 1e-8 {
            return None;
        }
        let min_y = a.y.min(b.y).min(c.y).floor().max(0.0) as usize;
        let max_y = (a.y.max(b.y).max(c.y).ceil() as isize).min(grid_h as isize - 1);
        if max_y < min_y as isize {
            return None;
        }
        let min_x = a.x.min(b.x).min(c.x).floor().max(0.0) as usize;
        let max_x = (a.x.max(b.x).max(c.x).ceil() as isize).min(grid_w as isize - 1);
        if max_x < min_x as isize {
            return None;
        }
        let inv_area = 1.0 / area;
        let dw0_dx = (b.y - c.y) * inv_area;
        let dw1_dx = (c.y - a.y) * inv_area;
        let dw2_dx = -(dw0_dx + dw1_dx);
        let flat = a.c == b.c && b.c == c.c;
        Some(Self {
            min_x,
            max_x: max_x as usize,
            min_y,
            max_y: max_y as usize,
            ax: a.x,
            ay: a.y,
            bx: b.x,
            by: b.y,
            cx: c.x,
            cy: c.y,
            inv_area,
            dw0_dx,
            dw1_dx,
            dw2_dx,
            inv_z: [1.0 / a.z, 1.0 / b.z, 1.0 / c.z],
            c0: a.c,
            c1: b.c,
            c2: c.c,
            flat,
        })
    }
}

struct BandBins {
    opaque: Vec<Vec<u32>>,
    translucent: Vec<Vec<u32>>,
    lines: Vec<Vec<u32>>,
    dots: Vec<Vec<u32>>,
}

fn bin_by_y(
    count: usize,
    y_range: impl Fn(usize) -> (usize, usize),
    per_row: usize,
    num_bands: usize,
) -> Vec<Vec<u32>> {
    let mut bins = vec![Vec::new(); num_bands];
    for idx in 0..count {
        let (min_y, max_y) = y_range(idx);
        let b0 = min_y / per_row;
        let b1 = (max_y / per_row).min(num_bands - 1);
        for bin in &mut bins[b0..=b1] {
            bin.push(idx as u32);
        }
    }
    bins
}

impl Scene {
    pub fn render(
        &self,
        camera: Camera,
        width: f32,
        height: f32,
        pixel_scale: f32,
        quality: Quality,
        rgba: &dyn Fn(Color) -> [f32; 4],
    ) -> Raster {
        self.render_with_workers(camera, width, height, pixel_scale, quality, rgba, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_with_workers(
        &self,
        camera: Camera,
        width: f32,
        height: f32,
        pixel_scale: f32,
        quality: Quality,
        rgba: &dyn Fn(Color) -> [f32; 4],
        worker_override: Option<usize>,
    ) -> Raster {
        let device_w = (width * pixel_scale).ceil().max(0.0) as usize;
        let device_h = (height * pixel_scale).ceil().max(0.0) as usize;
        if device_w == 0 || device_h == 0 {
            return Raster::default();
        }
        let Some(view) = self.view_for(camera, width, height) else {
            return Raster {
                width: device_w as u32,
                height: device_h as u32,
                bgra: vec![0; device_w * device_h * 4],
                ..Default::default()
            };
        };
        let ss = match quality {
            Quality::Draft => 1,
            Quality::Final if (device_w * device_h * 4) as f32 <= SAMPLE_BUDGET => 2,
            Quality::Final => 1,
        };
        let grid = Grid {
            width: device_w * ss,
            height: device_h * ss,
            k: pixel_scale * ss as f32,
        };

        let mut opaque: Vec<PreparedTri> = Vec::with_capacity(self.faces.len());
        let mut translucent_raw: Vec<(f32, PreparedTri)> = Vec::new();
        for face in &self.faces {
            let Some(polygon) = shade_face(face, &view, rgba) else {
                continue;
            };
            let verts = polygon.as_slice();
            let mut samples = [Sample {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                c: [0.0; 4],
            }; 8];
            let mut is_translucent = false;
            for (i, v) in verts.iter().enumerate() {
                samples[i] = to_sample(&grid, &view, v);
                if v.c[3] < 0.999 {
                    is_translucent = true;
                }
            }
            if is_translucent {
                let depth = verts.iter().map(|v| v.p[2]).sum::<f32>() / verts.len() as f32;
                for i in 1..verts.len() - 1 {
                    if let Some(tri) =
                        PreparedTri::new([samples[0], samples[i], samples[i + 1]], grid.width, grid.height)
                    {
                        translucent_raw.push((depth, tri));
                    }
                }
            } else {
                for i in 1..verts.len() - 1 {
                    if let Some(tri) =
                        PreparedTri::new([samples[0], samples[i], samples[i + 1]], grid.width, grid.height)
                    {
                        opaque.push(tri);
                    }
                }
            }
        }
        translucent_raw.sort_by(|a, b| b.0.total_cmp(&a.0));
        let translucent: Vec<PreparedTri> = translucent_raw.into_iter().map(|(_, t)| t).collect();

        let bias = view.radius * 2e-3;
        let mut lines: Vec<PreparedTri> = Vec::with_capacity(self.lines.len() * 2);
        for line in &self.lines {
            line_tris(
                &grid,
                &view,
                line.a,
                line.b,
                line.width,
                rgba(line.color),
                &mut lines,
            );
        }
        let (hints, labels) = self.annotations(camera, width, height);
        let mut dots = Vec::with_capacity(self.points.len());
        for point in &self.points {
            let p = view.view(point.at);
            if p[2] < view.near {
                continue;
            }
            let at = view.screen(p);
            if let Some(dot) = Dot::new(
                at[0] * grid.k,
                at[1] * grid.k,
                p[2] - bias,
                point.radius * grid.k,
                rgba(point.color),
                grid.width,
                grid.height,
            ) {
                dots.push(dot);
            }
        }

        let total_samples = grid.width * grid.height;
        let mut color = vec![[0.0f32; 4]; total_samples];
        // `0.0` represents empty/far depth (every clipped opaque triangle has `z >= view.near > 0`),
        // allowing `vec![0u32; n]` to use OS zero-filled allocation with zero sequential fill.
        let mut depth_raw = vec![0u32; total_samples];
        let depth: &[AtomicU32] = as_atomic_slice(&mut depth_raw);
        let mut bgra = vec![0u8; device_w * device_h * 4];

        let has_opaque = !opaque.is_empty();
        let has_overlay = !translucent.is_empty() || !lines.is_empty() || !dots.is_empty();

        let max_workers = match worker_override {
            Some(n) => n.max(1),
            None if total_samples < PARALLEL_PIXEL_THRESHOLD => 1,
            None => threads(),
        };
        let per_device = device_h.div_ceil(max_workers).max(1);
        let num_bands = device_h.div_ceil(per_device);

        if num_bands <= 1 {
            let mut band = Band {
                y0: 0,
                y1: grid.height,
                width: grid.width,
                color: &mut color,
                depth,
            };
            for tri in &opaque {
                fill_triangle::<true>(&mut band, tri, 0.0);
            }
            if has_opaque {
                outline_band(&grid, 0, grid.height, band.color, depth);
            }
            if has_overlay {
                for tri in &translucent {
                    fill_triangle::<false>(&mut band, tri, 0.0);
                }
                for tri in &lines {
                    fill_triangle::<false>(&mut band, tri, bias);
                }
                for dot in &dots {
                    draw_dot(&mut band, dot);
                }
            }
            resolve_band(band.color, &mut bgra, device_w, device_h, grid.width, ss);
        } else {
            let per_sample = per_device * ss;
            let bins = BandBins {
                opaque: bin_by_y(opaque.len(), |i| (opaque[i].min_y, opaque[i].max_y), per_sample, num_bands),
                translucent: bin_by_y(
                    translucent.len(),
                    |i| (translucent[i].min_y, translucent[i].max_y),
                    per_sample,
                    num_bands,
                ),
                lines: bin_by_y(lines.len(), |i| (lines[i].min_y, lines[i].max_y), per_sample, num_bands),
                dots: bin_by_y(dots.len(), |i| (dots[i].min_y, dots[i].max_y), per_sample, num_bands),
            };
            let barrier = Barrier::new(num_bands);
            let grid_ref = &grid;
            let depth_ref: &[AtomicU32] = depth;
            let opaque_ref: &[PreparedTri] = &opaque;
            let translucent_ref: &[PreparedTri] = &translucent;
            let lines_ref: &[PreparedTri] = &lines;
            let dots_ref: &[Dot] = &dots;
            let bins_ref = &bins;
            let barrier_ref = &barrier;

            let run_band = |band_idx: usize,
                            dy0: usize,
                            dy1: usize,
                            band_color: &mut [[f32; 4]],
                            band_out: &mut [u8]| {
                let y0 = dy0 * ss;
                let y1 = dy1 * ss;
                let band_depth = &depth_ref[y0 * grid_ref.width..y1 * grid_ref.width];
                let mut band = Band {
                    y0,
                    y1,
                    width: grid_ref.width,
                    color: band_color,
                    depth: band_depth,
                };
                for &idx in &bins_ref.opaque[band_idx] {
                    fill_triangle::<true>(&mut band, &opaque_ref[idx as usize], 0.0);
                }
                if has_opaque {
                    barrier_ref.wait();
                    outline_band(grid_ref, y0, y1, band.color, depth_ref);
                }
                if has_overlay {
                    for &idx in &bins_ref.translucent[band_idx] {
                        fill_triangle::<false>(&mut band, &translucent_ref[idx as usize], 0.0);
                    }
                    for &idx in &bins_ref.lines[band_idx] {
                        fill_triangle::<false>(&mut band, &lines_ref[idx as usize], bias);
                    }
                    for &idx in &bins_ref.dots[band_idx] {
                        draw_dot(&mut band, &dots_ref[idx as usize]);
                    }
                }
                resolve_band(band.color, band_out, device_w, dy1 - dy0, grid_ref.width, ss);
            };

            std::thread::scope(|scope| {
                let mut rest_color = color.as_mut_slice();
                let mut rest_out = bgra.as_mut_slice();
                let mut first = None;
                for band_idx in 0..num_bands {
                    let dy0 = band_idx * per_device;
                    let dy1 = (dy0 + per_device).min(device_h);
                    let band_rows = dy1 - dy0;
                    let (band_color, tail_color) =
                        rest_color.split_at_mut(band_rows * ss * grid_ref.width);
                    let (band_out, tail_out) = rest_out.split_at_mut(band_rows * device_w * 4);
                    rest_color = tail_color;
                    rest_out = tail_out;
                    if band_idx == 0 {
                        first = Some((dy0, dy1, band_color, band_out));
                    } else {
                        scope.spawn(move || run_band(band_idx, dy0, dy1, band_color, band_out));
                    }
                }
                if let Some((dy0, dy1, band_color, band_out)) = first {
                    run_band(0, dy0, dy1, band_color, band_out);
                }
            });
        }

        Raster {
            width: device_w as u32,
            height: device_h as u32,
            bgra,
            hints,
            labels,
        }
    }
}

impl Scene {
    #[allow(clippy::type_complexity)]
    pub fn annotations(
        &self,
        camera: Camera,
        width: f32,
        height: f32,
    ) -> (Vec<([f32; 2], f32, String)>, Vec<RasterLabel>) {
        let Some(view) = self.view_for(camera, width, height) else {
            return Default::default();
        };
        let hints = self
            .points
            .iter()
            .filter_map(|point| {
                let p = view.view(point.at);
                let hint = point.hint.as_ref()?;
                (p[2] >= view.near).then(|| (view.screen(p), point.radius.max(4.0), hint.clone()))
            })
            .collect();
        let labels = self
            .labels
            .iter()
            .filter_map(|label| {
                let p = view.view(label.at);
                (p[2] >= view.near).then(|| RasterLabel {
                    at: view.screen(p),
                    text: label.text.clone(),
                    color: label.color,
                    size: label.size,
                })
            })
            .collect();
        (hints, labels)
    }
}

fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 16)
}

fn shade_face(
    face: &crate::scene::Face,
    view: &View,
    rgba: &dyn Fn(Color) -> [f32; 4],
) -> Option<Poly<Vertex, 8>> {
    let corners = &face.v[..face.n as usize];
    if corners.len() < 3 {
        return None;
    }
    let centroid = scale(
        corners.iter().fold([0.0; 3], |acc, v| add(acc, *v)),
        1.0 / corners.len() as f32,
    );
    let toward_eye = dot(face.normal, sub(view.eye, centroid));
    if !face.two_sided && toward_eye < 0.0 {
        return None;
    }
    let mut view_pts = [[0.0f32; 3]; 4];
    let mut any_in = false;
    let mut all_in = true;
    for (i, corner) in corners.iter().enumerate() {
        let p = view.view(*corner);
        view_pts[i] = p;
        if p[2] >= view.near {
            any_in = true;
        } else {
            all_in = false;
        }
    }
    if !any_in {
        return None;
    }
    let flip = if toward_eye < 0.0 { -1.0 } else { 1.0 };
    let mut base = rgba(face.color);
    base[3] *= 1.0 - 0.7 * face.material.glass;
    let base_linear = [to_linear(base[0]), to_linear(base[1]), to_linear(base[2])];
    let glow = face.material.glow;
    let mut poly = Poly::new(Vertex {
        p: [0.0; 3],
        c: [0.0; 4],
    });
    match &face.normals {
        Some(normals) => {
            for i in 0..corners.len() {
                poly.push(Vertex {
                    p: view_pts[i],
                    c: lit_linear(
                        base_linear,
                        base[3],
                        scale(normals[i], flip),
                        view.light,
                        glow,
                    ),
                });
            }
        }
        None => {
            let c = lit_linear(
                base_linear,
                base[3],
                scale(face.normal, flip),
                view.light,
                glow,
            );
            for p in &view_pts[..corners.len()] {
                poly.push(Vertex { p: *p, c });
            }
        }
    }
    if all_in {
        return Some(poly);
    }
    let clipped = clip_near(poly.as_slice(), view.near);
    (clipped.len >= 3).then_some(clipped)
}

#[inline]
fn lit_linear(base_linear: [f32; 3], alpha: f32, normal: V3, key: V3, glow: f32) -> [f32; 4] {
    let n = normalize(normal);
    let sky = 0.5 + 0.5 * n[1];
    let ambient = 0.34 + 0.2 * sky;
    let ndotk = dot(n, key);
    let key_light = ndotk.max(0.0) * 0.6;
    let fill = (-ndotk).max(0.0) * 0.14;
    let light = ambient + key_light + fill + glow;
    [
        to_srgb((base_linear[0] * light).min(1.0)),
        to_srgb((base_linear[1] * light).min(1.0)),
        to_srgb((base_linear[2] * light).min(1.0)),
        alpha,
    ]
}

fn linear_lut() -> &'static [f32; LUT_SIZE + 1] {
    static LUT: OnceLock<[f32; LUT_SIZE + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; LUT_SIZE + 1];
        for (i, slot) in table.iter_mut().enumerate() {
            let c = i as f32 / LUT_SIZE as f32;
            *slot = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
        }
        table
    })
}

fn srgb_sqrt_lut() -> &'static [f32; LUT_SIZE + 1] {
    static LUT: OnceLock<[f32; LUT_SIZE + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; LUT_SIZE + 1];
        for (i, slot) in table.iter_mut().enumerate() {
            let u = i as f32 / LUT_SIZE as f32;
            let c = u * u;
            *slot = if c <= 0.0031308 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
        }
        table
    })
}

#[inline]
fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    if c >= 1.0 {
        return ((c + 0.055) / 1.055).powf(2.4);
    }
    let lut = linear_lut();
    let pos = c * LUT_SIZE as f32;
    let idx = (pos as usize).min(LUT_SIZE - 1);
    let frac = pos - idx as f32;
    lut[idx] + (lut[idx + 1] - lut[idx]) * frac
}

#[inline]
fn to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        return c * 12.92;
    }
    if c >= 1.0 {
        return 1.0;
    }
    let lut = srgb_sqrt_lut();
    let pos = c.sqrt() * LUT_SIZE as f32;
    let idx = (pos as usize).min(LUT_SIZE - 1);
    let frac = pos - idx as f32;
    lut[idx] + (lut[idx + 1] - lut[idx]) * frac
}

fn clip_near(polygon: &[Vertex], near: f32) -> Poly<Vertex, 8> {
    let mut out = Poly::new(Vertex {
        p: [0.0; 3],
        c: [0.0; 4],
    });
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let (a_in, b_in) = (a.p[2] >= near, b.p[2] >= near);
        if a_in {
            out.push(a);
        }
        if a_in != b_in {
            let t = (near - a.p[2]) / (b.p[2] - a.p[2]);
            out.push(Vertex {
                p: add(a.p, scale(sub(b.p, a.p), t)),
                c: lerp4(a.c, b.c, t),
            });
        }
    }
    out
}

#[inline]
fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

#[derive(Clone, Copy)]
struct Sample {
    x: f32,
    y: f32,
    z: f32,
    c: [f32; 4],
}

#[inline]
fn to_sample(grid: &Grid, view: &View, v: &Vertex) -> Sample {
    let [x, y] = view.screen(v.p);
    Sample {
        x: x * grid.k,
        y: y * grid.k,
        z: v.p[2],
        c: v.c,
    }
}

fn fill_triangle<const OPAQUE: bool>(band: &mut Band, tri: &PreparedTri, bias: f32) {
    let y_start = tri.min_y.max(band.y0);
    let y_end = tri.max_y.min(band.y1 - 1);
    if y_start > y_end {
        return;
    }
    let min_x = tri.min_x;
    let max_x = tri.max_x;
    let x0 = min_x as f32 + 0.5;
    let bx_x0 = tri.bx - x0;
    let cx_x0 = tri.cx - x0;
    let ax_x0 = tri.ax - x0;
    let flat_opaque = [tri.c0[0], tri.c0[1], tri.c0[2], 1.0];

    for y in y_start..=y_end {
        let py = y as f32 + 0.5;
        let mut w0 = (bx_x0 * (tri.cy - py) - (tri.by - py) * cx_x0) * tri.inv_area;
        let mut w1 = (cx_x0 * (tri.ay - py) - (tri.cy - py) * ax_x0) * tri.inv_area;
        let mut w2 = 1.0 - w0 - w1;
        let row = (y - band.y0) * band.width;
        let mut entered = false;

        for x in min_x..=max_x {
            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                entered = true;
                let p0 = w0 * tri.inv_z[0];
                let p1 = w1 * tri.inv_z[1];
                let p2 = w2 * tri.inv_z[2];
                let one_over_z = p0 + p1 + p2;
                let inv_ooz = 1.0 / one_over_z;
                let z = inv_ooz - bias;
                let i = row + x;
                let cur_z = f32::from_bits(band.depth[i].load(Ordering::Relaxed));
                if cur_z == 0.0 || z < cur_z {
                    if OPAQUE {
                        band.depth[i].store(z.to_bits(), Ordering::Relaxed);
                        if tri.flat {
                            band.color[i] = flat_opaque;
                        } else {
                            band.color[i] = [
                                (p0 * tri.c0[0] + p1 * tri.c1[0] + p2 * tri.c2[0]) * inv_ooz,
                                (p0 * tri.c0[1] + p1 * tri.c1[1] + p2 * tri.c2[1]) * inv_ooz,
                                (p0 * tri.c0[2] + p1 * tri.c1[2] + p2 * tri.c2[2]) * inv_ooz,
                                1.0,
                            ];
                        }
                    } else {
                        let color = if tri.flat {
                            tri.c0
                        } else {
                            [
                                (p0 * tri.c0[0] + p1 * tri.c1[0] + p2 * tri.c2[0]) * inv_ooz,
                                (p0 * tri.c0[1] + p1 * tri.c1[1] + p2 * tri.c2[1]) * inv_ooz,
                                (p0 * tri.c0[2] + p1 * tri.c1[2] + p2 * tri.c2[2]) * inv_ooz,
                                (p0 * tri.c0[3] + p1 * tri.c1[3] + p2 * tri.c2[3]) * inv_ooz,
                            ]
                        };
                        blend(&mut band.color[i], color);
                    }
                }
            } else if entered {
                break;
            }
            w0 += tri.dw0_dx;
            w1 += tri.dw1_dx;
            w2 += tri.dw2_dx;
        }
    }
}

#[inline]
fn blend(under: &mut [f32; 4], over: [f32; 4]) {
    let a = over[3].clamp(0.0, 1.0);
    let inv = 1.0 - a;
    under[0] = over[0] * a + under[0] * inv;
    under[1] = over[1] * a + under[1] * inv;
    under[2] = over[2] * a + under[2] * inv;
    under[3] = a + under[3] * inv;
}

fn outline_band(
    grid: &Grid,
    y0: usize,
    y1: usize,
    band_color: &mut [[f32; 4]],
    depth: &[AtomicU32],
) {
    let (w, h) = (grid.width, grid.height);
    for y in y0..y1 {
        let row = y * w;
        let band_row = (y - y0) * w;
        for x in 0..w {
            let i = row + x;
            let z = f32::from_bits(depth[i].load(Ordering::Relaxed));
            if z == 0.0 {
                continue;
            }
            let jump = |j: usize| {
                let other = f32::from_bits(depth[j].load(Ordering::Relaxed));
                other == 0.0 || (other - z).abs() > EDGE_DEPTH * z.min(other)
            };
            let edge = (x + 1 < w && jump(i + 1))
                || (x > 0 && jump(i - 1))
                || (y + 1 < h && jump(i + w))
                || (y > 0 && jump(i - w));
            if edge {
                let pixel = &mut band_color[band_row + x];
                pixel[0] *= EDGE_SHADE;
                pixel[1] *= EDGE_SHADE;
                pixel[2] *= EDGE_SHADE;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn line_tris(
    grid: &Grid,
    view: &View,
    a: V3,
    b: V3,
    width: f32,
    color: [f32; 4],
    out: &mut Vec<PreparedTri>,
) {
    let (mut a, mut b) = (view.view(a), view.view(b));
    if a[2] < view.near && b[2] < view.near {
        return;
    }
    if a[2] < view.near || b[2] < view.near {
        let t = (view.near - a[2]) / (b[2] - a[2]);
        let cut = add(a, scale(sub(b, a), t));
        if a[2] < view.near {
            a = cut;
        } else {
            b = cut;
        }
    }
    let to = |p: V3| {
        let [x, y] = view.screen(p);
        (x * grid.k, y * grid.k, p[2])
    };
    let (ax, ay, az) = to(a);
    let (bx, by, bz) = to(b);
    let (dx, dy) = (bx - ax, by - ay);
    let len = dx.hypot(dy);
    if len < 1e-4 {
        return;
    }
    let half = (width * grid.k).max(1.0) / 2.0;
    let (nx, ny) = (-dy / len * half, dx / len * half);
    let corner = |x: f32, y: f32, z: f32| Sample { x, y, z, c: color };
    let quad = [
        corner(ax + nx, ay + ny, az),
        corner(bx + nx, by + ny, bz),
        corner(bx - nx, by - ny, bz),
        corner(ax - nx, ay - ny, az),
    ];
    if let Some(t) = PreparedTri::new([quad[0], quad[1], quad[2]], grid.width, grid.height) {
        out.push(t);
    }
    if let Some(t) = PreparedTri::new([quad[0], quad[2], quad[3]], grid.width, grid.height) {
        out.push(t);
    }
}

fn draw_dot(band: &mut Band, dot: &Dot) {
    let y_start = dot.min_y.max(band.y0);
    let y_end = dot.max_y.min(band.y1 - 1);
    if y_start > y_end {
        return;
    }
    for y in y_start..=y_end {
        let py = y as f32 + 0.5 - dot.y;
        let py2 = py * py;
        let row = (y - band.y0) * band.width;
        for x in dot.min_x..=dot.max_x {
            let px = x as f32 + 0.5 - dot.x;
            if px * px + py2 > dot.r2 {
                continue;
            }
            let i = row + x;
            let cur_z = f32::from_bits(band.depth[i].load(Ordering::Relaxed));
            if cur_z == 0.0 || dot.z < cur_z {
                blend(&mut band.color[i], dot.c);
            }
        }
    }
}

fn resolve_band(
    band_color: &[[f32; 4]],
    band_out: &mut [u8],
    device_w: usize,
    band_device_h: usize,
    grid_w: usize,
    ss: usize,
) {
    if ss == 1 {
        for dy in 0..band_device_h {
            let src_row = &band_color[dy * grid_w..dy * grid_w + device_w];
            let dst_row = &mut band_out[dy * device_w * 4..(dy + 1) * device_w * 4];
            for (x, sample) in src_row.iter().enumerate() {
                let alpha = sample[3];
                if alpha <= 0.0 {
                    continue;
                }
                let inv_a = 1.0 / alpha;
                let o = x * 4;
                dst_row[o] = ((sample[2] * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 1] = ((sample[1] * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 2] = ((sample[0] * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        return;
    }

    if ss == 2 {
        for dy in 0..band_device_h {
            let r0 = &band_color[(dy * 2) * grid_w..(dy * 2 + 1) * grid_w];
            let r1 = &band_color[(dy * 2 + 1) * grid_w..(dy * 2 + 2) * grid_w];
            let dst_row = &mut band_out[dy * device_w * 4..(dy + 1) * device_w * 4];
            for x in 0..device_w {
                let s00 = r0[x * 2];
                let s01 = r0[x * 2 + 1];
                let s10 = r1[x * 2];
                let s11 = r1[x * 2 + 1];
                let sum_a = s00[3] + s01[3] + s10[3] + s11[3];
                if sum_a <= 0.0 {
                    continue;
                }
                let alpha = sum_a * 0.25;
                let inv_sum_a = 1.0 / sum_a;
                let o = x * 4;
                dst_row[o] = (((s00[2] + s01[2] + s10[2] + s11[2]) * inv_sum_a).clamp(0.0, 1.0)
                    * 255.0)
                    .round() as u8;
                dst_row[o + 1] = (((s00[1] + s01[1] + s10[1] + s11[1]) * inv_sum_a).clamp(0.0, 1.0)
                    * 255.0)
                    .round() as u8;
                dst_row[o + 2] = (((s00[0] + s01[0] + s10[0] + s11[0]) * inv_sum_a).clamp(0.0, 1.0)
                    * 255.0)
                    .round() as u8;
                dst_row[o + 3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        return;
    }

    let inv_n = 1.0 / (ss * ss) as f32;
    for dy in 0..band_device_h {
        let dst_row = &mut band_out[dy * device_w * 4..(dy + 1) * device_w * 4];
        for x in 0..device_w {
            let mut sum = [0.0f32; 4];
            for sy in 0..ss {
                let base = (dy * ss + sy) * grid_w + x * ss;
                for sample in &band_color[base..base + ss] {
                    for ch in 0..4 {
                        sum[ch] += sample[ch];
                    }
                }
            }
            if sum[3] <= 0.0 {
                continue;
            }
            let alpha = sum[3] * inv_n;
            let inv_sum_a = 1.0 / sum[3];
            let o = x * 4;
            dst_row[o] = ((sum[2] * inv_sum_a).clamp(0.0, 1.0) * 255.0).round() as u8;
            dst_row[o + 1] = ((sum[1] * inv_sum_a).clamp(0.0, 1.0) * 255.0).round() as u8;
            dst_row[o + 2] = ((sum[0] * inv_sum_a).clamp(0.0, 1.0) * 255.0).round() as u8;
            dst_row[o + 3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Token;

    fn camera() -> Camera {
        Camera {
            yaw: 0.0,
            pitch: 0.0,
            zoom: 1.0,
        }
    }

    fn colors(color: Color) -> [f32; 4] {
        match color.token {
            Token::Chart(0) => [1.0, 0.0, 0.0, 1.0],
            Token::Chart(1) => [0.0, 0.0, 1.0, 1.0],
            Token::Chart(2) => [0.0, 1.0, 0.0, 0.5],
            _ => [0.5, 0.5, 0.5, 1.0],
        }
    }

    fn pixel(raster: &Raster, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * raster.width + x) * 4) as usize;
        let p = &raster.bgra[o..o + 4];
        [p[2], p[1], p[0], p[3]]
    }

    #[test]
    fn srgb_luts_match_powf_within_sub_pixel_tolerance() {
        for i in 0..=10_000 {
            let c = i as f32 / 10_000.0;
            let exact_lin = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
            let exact_srgb = if c <= 0.0031308 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            assert!(
                (to_linear(c) - exact_lin).abs() < 1e-4,
                "to_linear({c}): got {}, expected {exact_lin}",
                to_linear(c)
            );
            assert!(
                (to_srgb(c) - exact_srgb).abs() < 1e-4,
                "to_srgb({c}): got {}, expected {exact_srgb}",
                to_srgb(c)
            );
        }
    }

    #[test]
    fn nearer_surfaces_hide_farther_ones_whatever_their_order() {
        for near_first in [true, false] {
            let mut s = Scene::default();
            let far = [
                [-2., -2., -1.],
                [2., -2., -1.],
                [2., 2., -1.],
                [-2., 2., -1.],
            ];
            let near = [
                [-0.5, -0.5, 1.],
                [0.5, -0.5, 1.],
                [0.5, 0.5, 1.],
                [-0.5, 0.5, 1.],
            ];
            let faces = [(near, 0), (far, 1)];
            let order: Vec<_> = if near_first {
                faces.to_vec()
            } else {
                faces.iter().rev().copied().collect()
            };
            for (quad, chart) in order {
                s.face(
                    &quad,
                    Color::token(Token::Chart(chart)),
                    Some([0., 0., 1.]),
                    true,
                )
                .unwrap();
            }
            let raster = s.render(camera(), 200.0, 200.0, 1.0, Quality::Draft, &colors);
            let center = pixel(&raster, 100, 100);
            assert!(
                center[0] > 100 && center[2] < 60,
                "near red wins: {center:?}"
            );
            let corner = pixel(&raster, 100, 30);
            assert!(
                corner[2] > 100 && corner[0] < 60,
                "far blue shows around it: {corner:?}"
            );
            assert_eq!(pixel(&raster, 1, 1)[3], 0);
        }
    }

    #[test]
    fn faces_crossing_the_camera_are_clipped_not_dropped() {
        let mut s = Scene::default();
        let floor = [
            [-1., -1., -40.],
            [1., -1., -40.],
            [1., -1., 40.],
            [-1., -1., 40.],
        ];
        s.face(
            &floor,
            Color::token(Token::Chart(0)),
            Some([0., 1., 0.]),
            true,
        )
        .unwrap();
        s.face(
            &[[-0.2, 0., 0.], [0.2, 0., 0.], [0., 0.3, 0.]],
            Color::token(Token::Chart(1)),
            Some([0., 0., 1.]),
            true,
        )
        .unwrap();
        let zoomed = Camera {
            zoom: 6.0,
            ..camera()
        };
        let raster = s.render(zoomed, 200.0, 200.0, 1.0, Quality::Draft, &colors);
        let drawn = raster.bgra.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(drawn > 0, "the floor still shows");
    }

    #[test]
    fn final_quality_supersamples_within_its_budget() {
        let mut s = Scene::default();
        s.face(
            &[[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
            Color::token(Token::Chart(0)),
            Some([0., 0., 1.]),
            true,
        )
        .unwrap();
        let draft = s.render(camera(), 100.0, 80.0, 2.0, Quality::Draft, &colors);
        let fine = s.render(camera(), 100.0, 80.0, 2.0, Quality::Final, &colors);
        assert_eq!((draft.width, draft.height), (200, 160));
        assert_eq!((fine.width, fine.height), (200, 160));
        let partial = |r: &Raster| r.bgra.chunks_exact(4).any(|p| p[3] > 0 && p[3] < 255);
        assert!(!partial(&draft));
        assert!(partial(&fine));
    }

    #[test]
    fn renders_opaque_translucent_lines_dots_outlines_and_clipped_consistently() {
        let mut s = Scene::default();
        // Opaque background quad (blue)
        s.face(
            &[
                [-2., -2., -1.],
                [2., -2., -1.],
                [2., 2., -1.],
                [-2., 2., -1.],
            ],
            Color::token(Token::Chart(1)),
            Some([0., 0., 1.]),
            true,
        )
        .unwrap();
        // Opaque smooth foreground triangle (red) to trigger outline + smooth color interpolation
        s.smooth_face(
            &[[-0.7, -0.7, 0.5], [0.7, -0.7, 0.5], [0.0, 0.7, 0.5]],
            &[[-0.4, -0.2, 0.9], [0.4, -0.2, 0.9], [0.0, 0.5, 0.85]],
            Color::token(Token::Chart(0)),
        )
        .unwrap();
        // Translucent green overlay in front
        s.face(
            &[
                [-1.0, -0.3, 1.0],
                [1.0, -0.3, 1.0],
                [1.0, 0.3, 1.0],
                [-1.0, 0.3, 1.0],
            ],
            Color::token(Token::Chart(2)),
            Some([0., 0., 1.]),
            true,
        )
        .unwrap();
        // Floor quad in lower portion (clipped when zoomed in below)
        s.face(
            &[
                [-1.2, -1.6, -2.],
                [1.2, -1.6, -2.],
                [1.2, -1.6, 2.],
                [-1.2, -1.6, 2.],
            ],
            Color::token(Token::Chart(3)),
            Some([0., 1., 0.]),
            true,
        )
        .unwrap();
        // Line and point off-center in front
        s.lines.push(crate::scene::Line3 {
            a: [-1.5, 1.4, 1.2],
            b: [1.5, 1.4, 1.2],
            color: Color::token(Token::Chart(0)),
            width: 3.0,
        });
        s.points.push(crate::scene::Point3 {
            at: [1.3, -1.3, 1.2],
            radius: 5.0,
            color: Color::token(Token::Chart(0)),
            hint: Some("dot".into()),
        });

        // Exercise both single-threaded (< 16384 pixels) and multi-threaded (>= 16384 pixels)
        // plus Draft (ss=1) and Final (ss=2).
        for (w, h, quality) in [
            (80.0, 80.0, Quality::Draft),
            (240.0, 240.0, Quality::Draft),
            (240.0, 240.0, Quality::Final),
        ] {
            let r = s.render(camera(), w, h, 1.0, quality, &colors);
            assert_eq!((r.width, r.height), (w as u32, h as u32));
            // Center pixel sees red triangle blended under translucent green -> both R and G > 40
            let c = pixel(&r, r.width / 2, r.height / 2);
            assert!(
                c[0] > 40 && c[1] > 40 && c[3] == 255,
                "{w}x{h} {quality:?} center={c:?}"
            );
            // Upper-left blue background (away from center triangle, translucent band, line, and dot)
            let bg = pixel(&r, r.width / 4, r.height / 3);
            assert!(bg[2] > 80 && bg[0] < 40 && bg[3] == 255, "{w}x{h} {quality:?} bg={bg:?}");
            // Red line across upper region is drawn over the blue quad
            let has_line = (0..r.height / 3)
                .map(|y| pixel(&r, r.width / 2, y))
                .any(|p| p[0] > 180 && p[2] < 40 && p[3] == 255);
            assert!(has_line, "{w}x{h} {quality:?}: missing line");
            // Corner outside geometry is transparent
            assert_eq!(pixel(&r, 1, 1)[3], 0);
            // Dot hint recorded
            assert_eq!(r.hints.len(), 1);
            // Check outline darkening exists along silhouette edge of the blue quad
            let has_darkened = r.bgra.chunks_exact(4).any(|p| p[3] == 255 && p[0] > 100 && p[0] < 210);
            assert!(has_darkened, "{w}x{h} {quality:?}: missing silhouette outline");
        }

        // Verify single-threaded and multi-threaded band rendering produce byte-identical pixels
        // across Draft (ss=1) and Final (ss=2), including across band seams and near-plane clips.
        for (cam, quality) in [
            (camera(), Quality::Draft),
            (camera(), Quality::Final),
            (
                Camera {
                    zoom: 5.0,
                    ..camera()
                },
                Quality::Draft,
            ),
        ] {
            let single = s.render_with_workers(cam, 181.0, 173.0, 1.0, quality, &colors, Some(1));
            let multi = s.render_with_workers(cam, 181.0, 173.0, 1.0, quality, &colors, Some(7));
            assert_eq!(
                single.bgra, multi.bgra,
                "band mismatch between 1 and 7 workers ({quality:?}, zoom={})",
                cam.zoom
            );
        }
    }
}

#[cfg(test)]
mod timing {
    use super::*;
    use crate::style::Token;

    #[test]
    fn timing_a_furnished_room() {
        let mut s = Scene::default();
        let quad = |s: &mut Scene, q: [V3; 4], c: u8| {
            s.face(&q, Color::token(Token::Chart(c)), None, true)
                .unwrap();
        };
        quad(
            &mut s,
            [[-4., 0., -3.], [4., 0., -3.], [4., 0., 3.], [-4., 0., 3.]],
            0,
        );
        quad(
            &mut s,
            [[-4., 0., -3.], [4., 0., -3.], [4., 3., -3.], [-4., 3., -3.]],
            1,
        );
        quad(
            &mut s,
            [[-4., 0., -3.], [-4., 0., 3.], [-4., 3., 3.], [-4., 3., -3.]],
            2,
        );
        for k in 0..8 {
            let at = [-3.0 + k as f32 * 0.8, 0.6, 1.0];
            let (lon, lat) = (36, 18);
            for j in 0..lat {
                for i in 0..lon {
                    let p = |i: u32, j: u32| {
                        let t = std::f32::consts::TAU * i as f32 / lon as f32;
                        let f = std::f32::consts::PI * j as f32 / lat as f32;
                        [
                            at[0] + 0.4 * f.sin() * t.cos(),
                            at[1] + 0.4 * f.cos(),
                            at[2] + 0.4 * f.sin() * t.sin(),
                        ]
                    };
                    let q = [p(i, j), p(i + 1, j), p(i + 1, j + 1), p(i, j + 1)];
                    let n: Vec<V3> = q.iter().map(|c| sub(*c, at)).collect();
                    s.smooth_face(&q, &n, Color::token(Token::Chart(3)))
                        .unwrap();
                }
            }
        }
        let colors = |_: Color| [0.6, 0.6, 0.6, 1.0];
        let camera = Camera {
            yaw: 0.7,
            pitch: 0.4,
            zoom: 1.0,
        };
        for quality in [Quality::Draft, Quality::Final] {
            let start = std::time::Instant::now();
            let raster = s.render(camera, 736.0, 420.0, 2.0, quality, &colors);
            println!(
                "{quality:?}: {} faces, {}x{} in {:?}",
                s.face_count(),
                raster.width,
                raster.height,
                start.elapsed()
            );
        }
    }
}

use image::{DynamicImage, GrayImage, RgbImage};

use crate::bilevel::Bilevel;

// ---------------------------------------------------------------- tunables
// Starting points. Print `Stats` for ~20 real scans and adjust.
const INK_LUMA: f32 = 200.0; // normalized luma <= this counts as ink (raise to ~225 for pale ink)
const CHROMA: f32 = 40.0; // max(rgb)-min(rgb) above this counts as "colored"
const MIN_COLOR_INK: f64 = 0.01; // below this share of colored ink, page is effectively mono
const MAX_PALETTE_COLOR_INK: f64 = 0.5; // mostly-colored pages go straight to Raster
const COMPACT_TILES: f64 = 0.06; // colored pixels in < 6% of tiles = logo/stamp-like
const MAX_FLAT_MIDTONE: f64 = 0.03; // share of ink that is flat midtone before bilevel is unsafe
const PALETTE_SIZES: [usize; 4] = [4, 8, 16, 32];
const PALETTE_ERR_BUDGET: f64 = 0.02; // max share of ink pixels reconstructed off by > 40 RGB distance

const PAPER_SNAP_LUMA: f32 = 225.0;
const PAPER_SNAP_CHROMA: f32 = 25.0;

// ------------------------------------------------------------------- types
pub struct Policy {
    /// false: compact color (logos, stamps) may be dropped to gray/bilevel.
    /// true: any meaningful color forces the Palette/Raster path.
    pub keep_decorative_color: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            keep_decorative_color: false,
        }
    }
}

pub enum Classified {
    Raster(DynamicImage),
    Gray(GrayImage),
    Palette(PaletteImage),
    Bilevel(Bilevel),
}

pub struct PaletteImage {
    pub width: u32,
    pub height: u32,
    /// 1, 2, 4 or 8. Smallest of those that fits `palette.len()`.
    pub bits: u8,
    pub palette: Vec<[u8; 3]>,
    /// One index per pixel, unpacked, row-major.
    pub indices: Vec<u8>,
}

impl PaletteImage {
    pub fn to_rgb(&self) -> RgbImage {
        let mut buf = Vec::with_capacity(self.indices.len() * 3);
        for &i in &self.indices {
            buf.extend_from_slice(&self.palette[i as usize]);
        }
        RgbImage::from_raw(self.width, self.height, buf).expect("size matches")
    }

    pub fn to_webp_bytes(&self) -> eyre::Result<Vec<u8>> {
        let rgb = self.to_rgb();
        Ok(
            webp::Encoder::from_rgb(rgb.as_raw(), self.width, self.height)
                .encode(80.0)
                .to_vec(),
        )
    }

    /// Indices packed at `bits` per pixel, MSB-first, rows padded to a byte.
    /// This is the layout a TIFF Palette strip expects.
    pub fn pack_indices(&self) -> Vec<u8> {
        let (w, h, bits) = (
            self.width as usize,
            self.height as usize,
            self.bits as usize,
        );
        let row_bytes = (w * bits + 7) / 8;
        let mut out = vec![0u8; row_bytes * h];
        for y in 0..h {
            for x in 0..w {
                let v = self.indices[y * w + x];
                let bit_pos = x * bits;
                let shift = 8 - bits - (bit_pos % 8);
                out[y * row_bytes + bit_pos / 8] |= v << shift;
            }
        }
        out
    }

    /// TIFF ColorMap (tag 320): all reds, then greens, then blues,
    /// each 2^bits entries, u16 (0..=65535).
    pub fn color_map_u16(&self) -> Vec<u16> {
        let n = 1usize << self.bits;
        let mut cm = vec![0u16; 3 * n];
        for (i, c) in self.palette.iter().enumerate() {
            for ch in 0..3 {
                cm[ch * n + i] = c[ch] as u16 * 257;
            }
        }
        cm
    }
}

// ------------------------------------------------------------ entry points
pub fn classify(img: DynamicImage) -> Classified {
    classify_with(img, &Policy::default())
}

pub fn classify_with(img: DynamicImage, policy: &Policy) -> Classified {
    let rgb = to_flat_rgb(&img);
    let gain = paper_gain(&rgb);
    let gray = normalized_gray(&rgb, gain);
    let s = analyze(&rgb, &gray, gain);

    let has_color = s.colored_ink >= MIN_COLOR_INK;
    let drop_color = !has_color || (s.tiles_hit < COMPACT_TILES && !policy.keep_decorative_color);

    if drop_color {
        // Mono path: bilevel if there is no real gray content, else Gray8.
        if s.flat_midtone <= MAX_FLAT_MIDTONE
            && let Some(b) = Bilevel::from_gray_auto(&gray)
        {
            return Classified::Bilevel(b);
        }
        return Classified::Gray(gray);
    }

    // Color matters. Try the smallest palette that keeps ink faithful.
    if s.colored_ink <= MAX_PALETTE_COLOR_INK {
        let clean = snap_paper(&rgb, gain);
        let hist = build_hist(&clean);
        for &n in &PALETTE_SIZES {
            if let Some(p) = try_palette(&clean, &hist, gain, n) {
                return Classified::Palette(p);
            }
        }
    }
    Classified::Raster(img)
}

// ------------------------------------------------------------- preprocessing
fn to_flat_rgb(img: &DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    RgbImage::from_fn(w, h, |x, y| {
        let p = rgba.get_pixel(x, y);
        let a = p[3] as u32;
        let f = |c: u8| ((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
        image::Rgb([f(p[0]), f(p[1]), f(p[2])])
    })
}

/// Per-channel gain that maps the paper color to white.
fn paper_gain(rgb: &RgbImage) -> [f32; 3] {
    let mut s: Vec<[u8; 3]> = rgb.pixels().step_by(7).map(|p| p.0).collect();
    if s.is_empty() {
        return [1.0; 3];
    }
    s.sort_by_key(|p| p[0] as u32 + p[1] as u32 + p[2] as u32);
    let top = &s[s.len() * 7 / 10..];
    let med = |c: usize| {
        let mut v: Vec<u8> = top.iter().map(|p| p[c]).collect();
        v.sort_unstable();
        v[v.len() / 2].max(1) as f32
    };
    [255.0 / med(0), 255.0 / med(1), 255.0 / med(2)]
}

fn norm(p: &[u8; 3], g: [f32; 3]) -> [f32; 3] {
    [
        (p[0] as f32 * g[0]).min(255.0),
        (p[1] as f32 * g[1]).min(255.0),
        (p[2] as f32 * g[2]).min(255.0),
    ]
}

fn luma_f(c: [f32; 3]) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

/// Gray image with paper normalized to white.
fn normalized_gray(rgb: &RgbImage, g: [f32; 3]) -> GrayImage {
    GrayImage::from_fn(rgb.width(), rgb.height(), |x, y| {
        let p = rgb.get_pixel(x, y);
        image::Luma([luma_f(norm(&p.0, g)).round() as u8])
    })
}

/// Force near-paper pixels to one flat paper color so the background
/// compresses as long runs. Ink pixels are untouched.
fn snap_paper(rgb: &RgbImage, g: [f32; 3]) -> RgbImage {
    let paper = [
        (255.0 / g[0]).round() as u8,
        (255.0 / g[1]).round() as u8,
        (255.0 / g[2]).round() as u8,
    ];
    let mut out = rgb.clone();
    for p in out.pixels_mut() {
        let c = norm(&p.0, g);
        let chroma = c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
        if luma_f(c) > PAPER_SNAP_LUMA && chroma < PAPER_SNAP_CHROMA {
            p.0 = paper;
        }
    }
    out
}

// ----------------------------------------------------------------- analysis
#[derive(Debug)]
pub struct Stats {
    /// colored ink pixels / ink pixels
    pub colored_ink: f64,
    /// fraction of 32x32 tiles containing colored ink
    pub tiles_hit: f64,
    /// flat (non-edge) midtone pixels / ink pixels
    pub flat_midtone: f64,
}

fn analyze(rgb: &RgbImage, gray: &GrayImage, g: [f32; 3]) -> Stats {
    let (w, h) = rgb.dimensions();
    let mut tiles = [false; 32 * 32];
    let (mut ink, mut col, mut flat_mid) = (0u64, 0u64, 0u64);

    for (x, y, p) in rgb.enumerate_pixels() {
        // stride that is not a power of two, avoids column aliasing
        if (x + y * 3) % 5 != 0 {
            continue;
        }
        let c = norm(&p.0, g);
        let luma = luma_f(c);
        if luma > INK_LUMA {
            continue;
        }
        ink += 1;

        let chroma = c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
        if chroma > CHROMA {
            col += 1;
            let t = (y * 32 / h) * 32 + (x * 32 / w);
            tiles[t as usize] = true;
        }

        // Midtone with all four neighbours (2px away) at similar luma = flat gray
        // area, not an anti-aliased edge.
        if (64.0..192.0).contains(&luma) && x >= 2 && y >= 2 && x + 2 < w && y + 2 < h {
            let l = gray.get_pixel(x, y).0[0] as i32;
            let flat = [(x - 2, y), (x + 2, y), (x, y - 2), (x, y + 2)]
                .iter()
                .all(|&(nx, ny)| (gray.get_pixel(nx, ny).0[0] as i32 - l).abs() <= 12);
            if flat {
                flat_mid += 1;
            }
        }
    }

    let ink_n = ink.max(1) as f64;
    Stats {
        colored_ink: col as f64 / ink_n,
        tiles_hit: tiles.iter().filter(|&&t| t).count() as f64 / 1024.0,
        flat_midtone: flat_mid as f64 / ink_n,
    }
}

// ------------------------------------------------------------ quantization
// Median cut over a 5-bit/channel histogram. Box choice is by color extent
// (not population) and splits use sqrt(count) weights, so a rare color such
// as pen ink still gets its own palette entry instead of being swallowed by
// paper noise. Palette entries are the true weighted mean of their pixels.

struct Hist {
    sum: Vec<[u64; 3]>,
    cnt: Vec<u32>,
}

fn key(p: &[u8; 3]) -> usize {
    ((p[0] >> 3) as usize) << 10 | ((p[1] >> 3) as usize) << 5 | (p[2] >> 3) as usize
}

fn build_hist(rgb: &RgbImage) -> Hist {
    let mut sum = vec![[0u64; 3]; 32768];
    let mut cnt = vec![0u32; 32768];
    for p in rgb.pixels() {
        let k = key(&p.0);
        cnt[k] += 1;
        for c in 0..3 {
            sum[k][c] += p.0[c] as u64;
        }
    }
    Hist { sum, cnt }
}

fn extent(b: &[([u8; 3], u64)]) -> (u8, usize) {
    let mut best = (0u8, 0usize);
    for axis in 0..3 {
        let (mut lo, mut hi) = (255u8, 0u8);
        for (c, _) in b {
            lo = lo.min(c[axis]);
            hi = hi.max(c[axis]);
        }
        if hi - lo >= best.0 {
            best = (hi - lo, axis);
        }
    }
    best
}

fn median_cut(bins: Vec<([u8; 3], u64)>, k: usize) -> Vec<[u8; 3]> {
    let mut boxes = vec![bins];
    while boxes.len() < k {
        let pick = boxes
            .iter()
            .enumerate()
            .filter(|(_, b)| b.len() > 1)
            .map(|(i, b)| (i, extent(b)))
            .filter(|(_, (range, _))| *range > 0)
            .max_by_key(|(_, (range, _))| *range);
        let Some((i, (_, axis))) = pick else { break };

        let mut b = boxes.swap_remove(i);
        b.sort_unstable_by_key(|(c, _)| c[axis]);
        let total: f64 = b.iter().map(|(_, n)| (*n as f64).sqrt()).sum();
        let (mut acc, mut cut) = (0.0, 1);
        for (j, (_, n)) in b.iter().enumerate() {
            acc += (*n as f64).sqrt();
            if acc >= total / 2.0 {
                cut = (j + 1).clamp(1, b.len() - 1);
                break;
            }
        }
        let hi = b.split_off(cut);
        boxes.push(b);
        boxes.push(hi);
    }

    boxes
        .iter()
        .map(|b| {
            let total: u64 = b.iter().map(|(_, n)| n).sum::<u64>().max(1);
            let mut acc = [0u64; 3];
            for (c, n) in b {
                for i in 0..3 {
                    acc[i] += c[i] as u64 * n;
                }
            }
            [
                (acc[0] / total) as u8,
                (acc[1] / total) as u8,
                (acc[2] / total) as u8,
            ]
        })
        .collect()
}

fn dist2(a: &[u8; 3], b: &[u8; 3]) -> i32 {
    (0..3).map(|i| (a[i] as i32 - b[i] as i32).pow(2)).sum()
}

fn bits_for(len: usize) -> u8 {
    match len {
        0..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => 8,
    }
}

/// Quantize to `n` colors; accept only if ink pixels survive.
fn try_palette(rgb: &RgbImage, hist: &Hist, gain: [f32; 3], n: usize) -> Option<PaletteImage> {
    // non-empty bins -> (average color, count)
    let mut keys = Vec::new();
    let mut bins = Vec::new();
    for k in 0..32768 {
        let c = hist.cnt[k] as u64;
        if c == 0 {
            continue;
        }
        let s = hist.sum[k];
        keys.push(k);
        bins.push(([(s[0] / c) as u8, (s[1] / c) as u8, (s[2] / c) as u8], c));
    }

    let palette = median_cut(bins.clone(), n);

    let mut lut = vec![0u8; 32768];
    for (k, (avg, _)) in keys.iter().zip(bins.iter()) {
        lut[*k] = palette
            .iter()
            .enumerate()
            .min_by_key(|(_, pc)| dist2(avg, pc))
            .map(|(i, _)| i as u8)
            .unwrap_or(0);
    }

    let mut indices = Vec::with_capacity((rgb.width() * rgb.height()) as usize);
    let (mut ink, mut bad) = (0u64, 0u64);
    for p in rgb.pixels() {
        let idx = lut[key(&p.0)];
        indices.push(idx);
        if luma_f(norm(&p.0, gain)) <= INK_LUMA {
            ink += 1;
            if dist2(&p.0, &palette[idx as usize]) > 1600 {
                bad += 1;
            }
        }
    }

    if ink > 0 && bad as f64 / ink as f64 > PALETTE_ERR_BUDGET {
        return None;
    }

    Some(PaletteImage {
        width: rgb.width(),
        height: rgb.height(),
        bits: bits_for(palette.len()),
        palette,
        indices,
    })
}

pub struct Bilevel {
    pub width: u32,
    pub height: u32,
    /// 1 bit/pixel, MSB-first, rows padded to a byte. 1 = black.
    pub data: Vec<u8>,
}

impl Bilevel {
    /// mask[y * width + x] == true means black.
    pub fn from_mask(width: u32, height: u32, mask: &[bool]) -> Self {
        let (w, h) = (width as usize, height as usize);
        let row_bytes = (w + 7) / 8;
        let mut data = vec![0u8; row_bytes * h];
        for y in 0..h {
            for x in 0..w {
                if mask[y * w + x] {
                    data[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        Self {
            width,
            height,
            data,
        }
    }

    /// Global threshold: pixels below `threshold` become black.
    pub fn from_gray_auto(gray: &image::GrayImage) -> Option<Self> {
        to_bilevel_auto(gray)
    }
}

fn to_bilevel_auto(gray: &image::GrayImage) -> Option<Bilevel> {
    let (w, h) = gray.dimensions();

    let radius = (w.max(h) / 32).max(8);

    let binary = imageproc::contrast::adaptive_threshold(gray, radius, 10);
    let black: Vec<bool> = binary.pixels().map(|p| p.0[0] == 0).collect();
    // let threshold = imageproc::contrast::otsu_level(gray);
    // let black: Vec<bool> = gray.pixels().map(|p| p.0[0] < threshold).collect();

    let ink = black.iter().filter(|&&b| b).count() as f64 / black.len() as f64;
    if !(0.001..0.5).contains(&ink) {
        return None;
    }
    Some(Bilevel::from_mask(w, h, &black))
}

use oxiarc_tiff::writer::Compression;
use oxiarc_tiff::{ColorType, Encoder, ImageSpec, PhotometricInterpretation};
use std::io::{Cursor, Seek, Write};

impl Bilevel {
    /// Write as a single-page CCITT Group 4 TIFF.
    pub fn write_tiff<W: Write + Seek>(&self, out: W) -> eyre::Result<()> {
        let spec = ImageSpec::new(self.width, self.height, ColorType::Gray(1))
            .with_photometric(PhotometricInterpretation::WhiteIsZero)
            .with_compression(Compression::CcittGroup4)
            .with_layout(crate::archive::strips(self.height));

        let row_bytes = ((self.width + 7) / 8) as usize;
        let mut unpacked = Vec::with_capacity((self.width * self.height) as usize);
        for y in 0..self.height {
            for x in 0..self.width {
                let bit =
                    (self.data[y as usize * row_bytes + (x as usize) / 8] >> (7 - (x % 8))) & 1;
                unpacked.push(if bit == 1 { 255 } else { 0 });
            }
        }

        let mut encoder = Encoder::new(out)?;
        encoder.write_image(&spec, &unpacked)?;
        encoder.finish()?;
        Ok(())
    }

    pub fn to_tiff_bytes(&self) -> eyre::Result<Vec<u8>> {
        let mut buf = Cursor::new(Vec::new());
        self.write_tiff(&mut buf)?;
        Ok(buf.into_inner())
    }

    pub fn to_webp_bytes(&self) -> eyre::Result<Vec<u8>> {
        let row_bytes = ((self.width + 7) / 8) as usize;
        let mut rgb = Vec::with_capacity((self.width * self.height * 3) as usize);
        for y in 0..self.height {
            for x in 0..self.width {
                let bit =
                    (self.data[y as usize * row_bytes + (x as usize) / 8] >> (7 - (x % 8))) & 1;
                let val = if bit == 1 { 0 } else { 255 };
                rgb.extend_from_slice(&[val, val, val]);
            }
        }
        Ok(webp::Encoder::from_rgb(&rgb, self.width, self.height)
            .encode(80.0)
            .to_vec())
    }
}

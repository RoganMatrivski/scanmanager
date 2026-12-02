use std::io::{Cursor, Seek, Write};

use image::GrayImage;
use oxiarc_tiff::tags::Predictor;
use oxiarc_tiff::writer::{Compression, Layout};
use oxiarc_tiff::{ColorType, Encoder, ImageSpec, Rational, ResolutionUnit};

use crate::classifier::PaletteImage;

/// Rows per strip. Each strip is compressed independently, so bigger strips
/// compress better. 256 rows is past the point of diminishing returns.
pub const STRIP_ROWS: u32 = 256;

pub fn strips(height: u32) -> Layout {
    Layout::Strips {
        rows_per_strip: STRIP_ROWS.min(height.max(1)),
    }
}

/// Records `dpi` in the TIFF. Without it Paperless reads the page as 1 dpi
/// and its OCR finds nothing.
pub fn with_dpi(spec: ImageSpec, dpi: u32) -> ImageSpec {
    let r = Rational { num: dpi, den: 1 };
    spec.with_resolution(r, r, ResolutionUnit::Inch)
}

impl PaletteImage {
    pub fn write_tiff<W: Write + Seek>(&self, out: W, dpi: u32) -> eyre::Result<()> {
        let spec = ImageSpec::new(self.width, self.height, ColorType::Palette(self.bits))
            .with_color_map(self.color_map_u16()) // also sets photometric = Palette
            .with_compression(Compression::Deflate { level: 9 })
            .with_layout(strips(self.height))
            // Index differences are meaningless, so no predictor here.
            .with_predictor(Predictor::None);
        let spec = with_dpi(spec, dpi);

        let mut enc = Encoder::new(out)?;
        // Native sample buffer: one byte per pixel holding the index
        // (same convention as your Bilevel writer, which passes one byte per 1-bit pixel).
        enc.write_image(&spec, &self.indices)?;
        enc.finish()?;
        Ok(())
    }

    pub fn to_tiff_bytes(&self, dpi: u32) -> eyre::Result<Vec<u8>> {
        let mut buf = Cursor::new(Vec::new());
        self.write_tiff(&mut buf, dpi)?;
        Ok(buf.into_inner())
    }
}

pub fn gray_to_tiff_bytes(gray: &GrayImage, dpi: u32) -> eyre::Result<Vec<u8>> {
    let spec = ImageSpec::new(gray.width(), gray.height(), ColorType::Gray(8))
        // BlackIsZero is what ColorType::Gray should record by default; set it
        // explicitly if you want to be sure:
        // .with_photometric(PhotometricInterpretation::BlackIsZero)
        .with_compression(Compression::Deflate { level: 9 })
        .with_layout(strips(gray.height()))
        .with_predictor(Predictor::Horizontal); // helps on gray scans
    let spec = with_dpi(spec, dpi);

    let mut buf = Cursor::new(Vec::new());
    let mut enc = Encoder::new(&mut buf)?;
    enc.write_image(&spec, gray.as_raw())?;
    enc.finish()?;
    Ok(buf.into_inner())
}

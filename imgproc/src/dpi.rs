//! Physical resolution of a scan.
//!
//! Decoding drops it, so it is read from the original file and written into
//! every copy that can hold it. Paperless needs it: an image without a DPI
//! is laid out as if its width were 210 mm (A4 portrait), so landscape pages
//! come out too small, and a TIFF without one is read as 1 dpi and gets no
//! OCR at all.

/// Where a [`resolve`]d DPI came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The original file's own metadata.
    File,
    /// Not in the file; estimated as an A4 page (see [`estimate`]).
    EstimatedA4,
}

/// Values outside this range are treated as missing (some writers put 1 or
/// 72 placeholders; 72 is let through since it can be real).
const PLAUSIBLE: std::ops::RangeInclusive<f64> = 50.0..=4800.0;

/// The original's DPI, or an A4 estimate for a `width`×`height` image.
pub fn resolve(original: &[u8], width: u32, height: u32) -> (u32, Source) {
    match read(original) {
        Some(dpi) => (dpi, Source::File),
        None => (estimate(width, height), Source::EstimatedA4),
    }
}

/// DPI an A4 page would have at this size, from the long side (297 mm), so
/// it fits portrait and landscape alike.
pub fn estimate(width: u32, height: u32) -> u32 {
    let long_side_in = 297.0 / 25.4;
    ((width.max(height) as f64 / long_side_in).round() as u32).max(1)
}

/// Horizontal DPI stored in a JPEG (JFIF or EXIF), PNG (`pHYs`) or TIFF.
pub fn read(bytes: &[u8]) -> Option<u32> {
    let dpi = if bytes.starts_with(&[0xFF, 0xD8]) {
        jpeg(bytes)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        tiff(bytes)
    } else {
        None
    }?;
    PLAUSIBLE.contains(&dpi).then(|| dpi.round() as u32)
}

fn jpeg(bytes: &[u8]) -> Option<f64> {
    let mut exif = None;
    let mut i = 2;
    // segments up to the image data
    while i + 4 <= bytes.len() && bytes[i] == 0xFF {
        let marker = bytes[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        let data = bytes.get(i + 4..i + 2 + len)?;
        match marker {
            0xE0 if data.starts_with(b"JFIF\0") && data.len() >= 12 => {
                let density = u16::from_be_bytes([data[8], data[9]]) as f64;
                match data[7] {
                    1 => return Some(density),
                    2 => return Some(density * 2.54),
                    _ => {} // 0: only an aspect ratio
                }
            }
            0xE1 if data.starts_with(b"Exif\0\0") => exif = tiff(&data[6..]),
            _ => {}
        }
        i += 2 + len;
    }
    exif
}

fn png(bytes: &[u8]) -> Option<f64> {
    let mut i = 8;
    while i + 8 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[i..i + 4].try_into().ok()?) as usize;
        let kind = &bytes[i + 4..i + 8];
        let data = bytes.get(i + 8..i + 8 + len)?;
        match kind {
            b"pHYs" if data.len() == 9 && data[8] == 1 => {
                let per_metre = u32::from_be_bytes(data[0..4].try_into().ok()?) as f64;
                return Some(per_metre * 0.0254);
            }
            b"IDAT" | b"IEND" => return None,
            _ => {}
        }
        i += 12 + len;
    }
    None
}

/// XResolution/ResolutionUnit from IFD 0 of a TIFF structure (a TIFF file,
/// or the payload of a JPEG's EXIF segment).
fn tiff(t: &[u8]) -> Option<f64> {
    let le = match t.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b: [u8; 2] = t.get(o..o + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b: [u8; 4] = t.get(o..o + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };

    let ifd = u32_at(4)? as usize;
    let mut x_res = None;
    let mut unit = 2; // TIFF default: inches
    for n in 0..u16_at(ifd)? as usize {
        let entry = ifd + 2 + n * 12;
        match u16_at(entry)? {
            // RATIONAL, stored at an offset
            0x011A => {
                let at = u32_at(entry + 8)? as usize;
                let (num, den) = (u32_at(at)?, u32_at(at + 4)?);
                x_res = (den != 0).then(|| num as f64 / den as f64);
            }
            // SHORT, stored inline
            0x0128 => unit = u16_at(entry + 8)?,
            _ => {}
        }
    }
    match unit {
        2 => x_res,
        3 => x_res.map(|r| r * 2.54),
        _ => None, // 1: no absolute unit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(w: u32, h: u32) -> image::GrayImage {
        image::GrayImage::from_fn(w, h, |x, y| image::Luma([((x * 7 + y * 3) % 256) as u8]))
    }

    #[test]
    fn estimates_a4_from_the_long_side() {
        assert_eq!(estimate(7016, 4961), 600); // landscape A4 at 600 dpi
        assert_eq!(estimate(4961, 7016), 600);
        assert_eq!(estimate(1396, 1920), 164);
    }

    #[test]
    fn reads_what_our_jpeg_and_tiff_writers_store() {
        let img = image::DynamicImage::ImageLuma8(gray(40, 30));
        assert_eq!(read(&crate::encode_jpeg(&img, 300).unwrap()), Some(300));
        assert_eq!(read(&crate::archive::gray_to_tiff_bytes(&gray(40, 30), 600).unwrap()), Some(600));
        let bilevel = crate::Bilevel::from_mask(16, 8, &[true; 128]);
        assert_eq!(read(&bilevel.to_tiff_bytes(200).unwrap()), Some(200));
    }

    #[test]
    fn jfif_aspect_ratio_only_is_no_dpi() {
        use image::codecs::jpeg::{JpegEncoder, PixelDensity, PixelDensityUnit};
        let mut buf = Vec::new();
        let mut enc = JpegEncoder::new(&mut buf);
        enc.set_pixel_density(PixelDensity {
            density: (1, 1),
            unit: PixelDensityUnit::PixelAspectRatio,
        });
        enc.encode_image(&gray(16, 16)).unwrap();
        assert_eq!(read(&buf), None);
        assert_eq!(resolve(&buf, 1396, 1920), (164, Source::EstimatedA4));
    }

    #[test]
    fn reads_exif_when_jfif_has_none() {
        use image::codecs::jpeg::{JpegEncoder, PixelDensity, PixelDensityUnit};
        let mut jpeg = Vec::new();
        let mut enc = JpegEncoder::new(&mut jpeg);
        enc.set_pixel_density(PixelDensity {
            density: (1, 1),
            unit: PixelDensityUnit::PixelAspectRatio,
        });
        enc.encode_image(&gray(16, 16)).unwrap();
        // an EXIF segment is a TIFF structure; borrow one from our writer
        let tiff = crate::archive::gray_to_tiff_bytes(&gray(2, 2), 400).unwrap();
        let mut app1 = vec![0xFF, 0xE1];
        app1.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
        app1.extend_from_slice(b"Exif\0\0");
        app1.extend_from_slice(&tiff);
        jpeg.splice(2..2, app1);
        assert_eq!(read(&jpeg), Some(400));
    }

    #[test]
    fn reads_png_phys() {
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, 4, 4);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_pixel_dims(Some(png::PixelDimensions {
                xppu: 11811, // 300 dpi
                yppu: 11811,
                unit: png::Unit::Meter,
            }));
            enc.write_header().unwrap().write_image_data(&[0; 16]).unwrap();
        }
        assert_eq!(read(&buf), Some(300));
    }

    #[test]
    fn placeholders_and_unknown_formats_are_no_dpi() {
        let tiff_1dpi = crate::archive::gray_to_tiff_bytes(&gray(2, 2), 1).unwrap();
        assert_eq!(read(&tiff_1dpi), None);
        assert_eq!(read(b"RIFF\0\0\0\0WEBP"), None);
        assert_eq!(read(&[]), None);
    }
}

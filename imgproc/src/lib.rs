pub mod archive;
pub mod bilevel;
pub mod classifier;
pub mod orient;
pub mod statics;

pub use orient::detect_orientation;

pub use bilevel::Bilevel;
pub use classifier::{Classified, PaletteImage, Policy, classify, classify_with};

use eyre::Result;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Images {
    pub archive: Vec<u8>,
    pub archive_ext: String,
    pub ocr: Vec<u8>,
    pub ocr_ext: String,
}

pub fn encode_avif(img: &image::DynamicImage) -> eyre::Result<Vec<u8>> {
    let mut archive = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut archive),
        image::ImageFormat::Avif,
    )?;
    Ok(archive)
}

pub fn encode_webp(img: &image::DynamicImage) -> eyre::Result<Vec<u8>> {
    let converted;
    let img_ref = match img {
        image::DynamicImage::ImageRgb8(_) | image::DynamicImage::ImageRgba8(_) => img,
        _ => {
            converted = if img.color().has_alpha() {
                image::DynamicImage::ImageRgba8(img.to_rgba8())
            } else {
                image::DynamicImage::ImageRgb8(img.to_rgb8())
            };
            &converted
        }
    };
    let encoder = webp::Encoder::from_image(img_ref)
        .map_err(|e| eyre::eyre!("Failed to create WebP encoder: {e}"))?;
    Ok(encoder.encode(80f32).to_vec())
}

/// Decode an encoded image and run [`process_dynamic`] on it.
pub fn process_image(img_buf: &[u8]) -> Result<Images> {
    process_dynamic(image::load_from_memory(img_buf)?)
}

/// Classify an already-decoded image and encode its archive + OCR copies.
pub fn process_dynamic(img: image::DynamicImage) -> Result<Images> {
    let (archive, archive_ext, ocr, ocr_ext) = match classify(img) {
        classifier::Classified::Raster(i) => (encode_avif(&i)?, "avif", encode_webp(&i)?, "webp"),
        classifier::Classified::Bilevel(b) => {
            let t = b.to_tiff_bytes()?;
            let w = b.to_webp_bytes()?;
            (t, "tif", w, "webp")
        }
        classifier::Classified::Gray(g) => {
            let t = archive::gray_to_tiff_bytes(&g)?;
            let w = encode_webp(&image::DynamicImage::ImageLuma8(g))?;
            (t, "tif", w, "webp")
        }
        classifier::Classified::Palette(p) => {
            let t = p.to_tiff_bytes()?;
            let w = p.to_webp_bytes()?;
            (t, "tif", w, "webp")
        }
    };

    Ok(Images {
        archive,
        archive_ext: archive_ext.into(),
        ocr,
        ocr_ext: ocr_ext.into(),
    })
}

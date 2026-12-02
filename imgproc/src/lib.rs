pub mod archive;
pub mod bilevel;
pub mod classifier;
pub mod dpi;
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

/// JPEG quality of the copy sent to Paperless. Higher only grows the file;
/// below ~80 artefacts around text start to show.
pub const JPEG_QUALITY: u8 = 85;

/// JPEG with `dpi` recorded (JFIF), for colour pages sent to Paperless.
/// Paperless reads the DPI from it and embeds the JPEG in the PDF as is.
pub fn encode_jpeg(img: &image::DynamicImage, dpi: u32) -> eyre::Result<Vec<u8>> {
    use image::codecs::jpeg::{JpegEncoder, PixelDensity};
    let mut buf = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, JPEG_QUALITY);
    encoder.set_pixel_density(PixelDensity::dpi(dpi.min(u16::MAX as u32) as u16));
    match img {
        image::DynamicImage::ImageLuma8(gray) => encoder.encode_image(gray)?,
        _ => encoder.encode_image(&img.to_rgb8())?,
    }
    Ok(buf)
}

/// Decode an encoded image and run [`process_dynamic`] on it, with the DPI
/// from its metadata (or an A4 estimate).
pub fn process_image(img_buf: &[u8]) -> Result<Images> {
    let img = image::load_from_memory(img_buf)?;
    let (dpi, _) = dpi::resolve(img_buf, img.width(), img.height());
    process_dynamic(img, dpi)
}

/// Classify an already-decoded image and encode its archive + OCR copies,
/// both recording `dpi` where the format can hold it.
///
/// Colour pages: AVIF archive (no DPI field), JPEG for OCR. Everything else
/// is archived as TIFF, and the same file goes to OCR: lossless, smaller
/// than any alternative Paperless accepts (G4 for black and white), and it
/// carries the DPI.
pub fn process_dynamic(img: image::DynamicImage, dpi: u32) -> Result<Images> {
    let tiff = |bytes: Vec<u8>| (bytes.clone(), "tif", bytes, "tif");
    let (archive, archive_ext, ocr, ocr_ext) = match classify(img) {
        classifier::Classified::Raster(i) => (encode_avif(&i)?, "avif", encode_jpeg(&i, dpi)?, "jpg"),
        classifier::Classified::Bilevel(b) => tiff(b.to_tiff_bytes(dpi)?),
        classifier::Classified::Gray(g) => tiff(archive::gray_to_tiff_bytes(&g, dpi)?),
        classifier::Classified::Palette(p) => tiff(p.to_tiff_bytes(dpi)?),
    };

    Ok(Images {
        archive,
        archive_ext: archive_ext.into(),
        ocr,
        ocr_ext: ocr_ext.into(),
    })
}

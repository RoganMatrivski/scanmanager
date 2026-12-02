use tract_onnx::prelude::*;

/// The classifier's input for `img`: resized, centre-cropped to 224×224 and
/// normalised, as a [1, 3, 224, 224] tensor.
pub fn preprocess(img: &image::DynamicImage) -> Result<Tensor, image::ImageError> {
    use image::imageops::{self, FilterType};

    // 1. Convert to RGB8 (the image crate is already RGB, no BGR swap needed)
    let img = img.to_rgb8();
    let (w, h) = img.dimensions();

    // 2. Resize short side to 256, keep aspect ratio
    let s = 256.0 / w.min(h) as f32;
    let nw = ((w as f32 * s).round() as u32).max(224);
    let nh = ((h as f32 * s).round() as u32).max(224);
    let img = imageops::resize(&img, nw, nh, FilterType::Triangle); // bilinear

    // 3. Center crop 224x224
    let left = (nw - 224) / 2;
    let top = (nh - 224) / 2;
    let crop = imageops::crop_imm(&img, left, top, 224, 224).to_image();

    // 4 + 5 + 6. Scale to 0-1, normalize, write as CHW with batch dim
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];
    let mut out = tract_ndarray::Array4::<f32>::zeros((1, 3, 224, 224));
    for (x, y, p) in crop.enumerate_pixels() {
        for c in 0..3 {
            out[[0, c, y as usize, x as usize]] = (p[c] as f32 / 255.0 - mean[c]) / std[c];
        }
    }

    Ok(out.into())
}

#[derive(Clone, Copy, Debug)]
pub enum Orientation {
    None = 0,
    Clockwise = 90,
    HalfTurn = 180,
    CounterClockwise = 270,
}

impl Orientation {
    pub fn degrees(self) -> usize {
        self as usize
    }

    pub fn correct(&self, image: image::DynamicImage) -> image::DynamicImage {
        match self {
            Orientation::None => image,
            Orientation::Clockwise => image.rotate270(),
            Orientation::HalfTurn => image.rotate180(),
            Orientation::CounterClockwise => image.rotate90(),
        }
    }
}

pub fn detect_orientation(img: &image::DynamicImage) -> eyre::Result<Orientation> {
    let input = preprocess(img)?;
    let outputs = crate::statics::DOC_ORIENT
        .run(tvec!(input.into()))
        .map_err(|e| eyre::eyre!("orientation model: {e:#}"))?;

    // [1, 4] scores for 0°, 90°, 180°, 270°
    let scores = outputs[0]
        .to_plain_array_view::<f32>()
        .map_err(|e| eyre::eyre!("orientation model output: {e:#}"))?;
    let best = scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
        .ok_or(eyre::eyre!("orientation model returned no scores"))?;

    Ok([
        Orientation::None,
        Orientation::Clockwise,
        Orientation::HalfTurn,
        Orientation::CounterClockwise,
    ][best])
}

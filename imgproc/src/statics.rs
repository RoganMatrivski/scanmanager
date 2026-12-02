//! Models, loaded once on first use.
//!
//! Inference runs on tract (pure Rust), which reads ONNX directly, any opset.
//! To add a model, convert it to ONNX once and embed it like the one below:
//!
//! - TensorFlow (SavedModel, checkpoint + `.meta`, frozen graph):
//!   `python -m tf2onnx.convert --saved-model <dir> --output model.onnx`
//! - PaddlePaddle: `paddle2onnx` (how `doc_orient` was made)
//! - PyTorch: `torch.onnx.export`

use std::sync::{Arc, LazyLock};

use tract_onnx::prelude::*;

/// Input size of the orientation classifier: one 224×224 RGB image, NCHW.
pub const DOC_ORIENT_INPUT: [usize; 4] = [1, 3, 224, 224];

/// PaddleOCR's document orientation classifier (PP-LCNet), output: scores
/// for 0°, 90°, 180°, 270°.
pub static DOC_ORIENT: LazyLock<Arc<TypedRunnableModel>> = LazyLock::new(|| {
    let model = include_bytes!("../models/doc_orient/inference.onnx");
    tract_onnx::onnx()
        .model_for_read(&mut &model[..])
        .and_then(|m| m.with_input_fact(0, f32::fact(DOC_ORIENT_INPUT).into()))
        .and_then(|m| m.into_optimized())
        .and_then(|m| m.into_runnable())
        .expect("load the embedded orientation model")
});

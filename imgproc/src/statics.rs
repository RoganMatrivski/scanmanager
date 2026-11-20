use ort::session::Session;
use std::sync::{LazyLock, Mutex};

pub static ORT_ENV: LazyLock<ort::environment::Environment> =
    LazyLock::new(|| ort::init().build().expect("Failed to init ort"));

pub static DOC_ORIENT_SESSION: LazyLock<Mutex<Session>> = LazyLock::new(|| {
    let model = include_bytes!("../models/doc_orient/inference.onnx");

    let session = Session::builder(&ORT_ENV)
        .expect("create session builder")
        .commit_from_memory(model)
        .expect("load ONNX model");

    Mutex::new(session)
});

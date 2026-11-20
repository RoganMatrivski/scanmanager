use std::path::{Path, PathBuf};

use crate::statics;
use apalis::prelude::*;
use apalis_workflow::WorkflowSink;
use eyre::Context;
use image::DynamicImage;
use scanmanager_imgproc as imgproc;
use scanmanager_imgproc::Images;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileData {
    pub file_key: String,
}

impl FileData {
    pub async fn from_image(image: image::DynamicImage) -> eyre::Result<Self> {
        let bytes = Payload::encode(image)?;
        Self::upload(bytes, "image.png").await
    }
}

/// How a payload type is decoded from / encoded to stored bytes.
/// The closure's parameter type decides which one is used:
/// `|b: Vec<u8>|` = raw bytes, `|img: DynamicImage|` = decoded image.
pub trait Payload: Sized + Send + 'static {
    fn decode(bytes: Vec<u8>) -> eyre::Result<Self>;
    fn encode(self) -> eyre::Result<Vec<u8>>;
}

impl Payload for Vec<u8> {
    fn decode(bytes: Vec<u8>) -> eyre::Result<Self> {
        Ok(bytes)
    }
    fn encode(self) -> eyre::Result<Vec<u8>> {
        Ok(self)
    }
}

impl Payload for DynamicImage {
    fn decode(bytes: Vec<u8>) -> eyre::Result<Self> {
        Ok(image::load_from_memory(&bytes)?)
    }

    /// Always PNG (lossless). Note: stored bytes PNG even if key
    /// another extension.
    fn encode(self) -> eyre::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)?;
        Ok(out)
    }
}

impl Payload for imgproc::Images {
    fn decode(bytes: Vec<u8>) -> eyre::Result<Self> {
        postcard::from_bytes(&bytes).map_err(eyre::Error::from)
    }

    fn encode(self) -> eyre::Result<Vec<u8>> {
        postcard::to_stdvec(&self).map_err(eyre::Error::from)
    }
}

impl FileData {
    /// Uploads `bytes` under a fresh unique key (UUID + original extension, if any).
    pub async fn upload(bytes: Vec<u8>, path: impl AsRef<Path>) -> eyre::Result<Self> {
        let id = Uuid::new_v4();
        let file_key = match path.as_ref().extension().and_then(|e| e.to_str()) {
            Some(ext) => format!("{id}.{ext}"),
            None => id.to_string(),
        };

        statics::APP_STORAGE
            .create(&file_key, bytes, None)
            .await
            .wrap_err("Failed to upload file to storage")?;

        Ok(Self { file_key })
    }

    pub async fn read(&self) -> eyre::Result<Vec<u8>> {
        statics::APP_STORAGE
            .read(&self.file_key)
            .await
            .wrap_err("Failed to read file from storage")
    }

    /// Creates or overwrites stored file.
    pub async fn write(&self, bytes: Vec<u8>) -> eyre::Result<()> {
        statics::APP_STORAGE
            .create(&self.file_key, bytes, None)
            .await
            .wrap_err("Failed to write file to storage")
    }

    // ---------------------------------------------------------------------
    // Shared helpers
    // ---------------------------------------------------------------------

    /// Core: read all inputs -> decode -> run `func` -> encode, with the heavy
    /// work done on the blocking pool.
    async fn run<In, Out, F>(inputs: &[Self], func: F) -> eyre::Result<Vec<Vec<u8>>>
    where
        In: Payload,
        Out: Payload,
        F: FnOnce(Vec<In>) -> eyre::Result<Vec<Out>> + Send + 'static,
    {
        let mut raw = Vec::with_capacity(inputs.len());
        for input in inputs {
            raw.push(input.read().await?);
        }

        tokio::task::spawn_blocking(move || {
            let decoded = raw
                .into_iter()
                .map(In::decode)
                .collect::<eyre::Result<Vec<_>>>()?;
            func(decoded)?.into_iter().map(Out::encode).collect()
        })
        .await?
    }

    /// Uploads each output new file, named like `sample_path`.
    async fn upload_all(outputs: Vec<Vec<u8>>, sample_path: &Path) -> eyre::Result<Vec<Self>> {
        let mut results = Vec::with_capacity(outputs.len());
        for bytes in outputs {
            results.push(Self::upload(bytes, sample_path).await?);
        }
        Ok(results)
    }

    // ---------------------------------------------------------------------
    // The 4 transforms
    // ---------------------------------------------------------------------

    /// 1 -> 1, written back to the same key.
    pub async fn transform<In, Out>(
        self,
        func: impl FnOnce(In) -> eyre::Result<Out> + Send + 'static,
    ) -> eyre::Result<Self>
    where
        In: Payload,
        Out: Payload,
    {
        let mut out = Self::run::<In, Out, _>(std::slice::from_ref(&self), move |mut v| {
            let input = v.pop().expect("exactly one input");
            Ok(vec![func(input)?])
        })
        .await?;

        self.write(out.pop().expect("exactly one output")).await?;
        Ok(self)
    }

    /// 1 -> N, each output uploaded as a new file.
    pub async fn transform_one_to_many<In, Out, I>(
        self,
        func: impl FnOnce(In) -> eyre::Result<I> + Send + 'static,
    ) -> eyre::Result<Vec<Self>>
    where
        In: Payload,
        Out: Payload,
        I: IntoIterator<Item = Out>,
    {
        let out = Self::run::<In, Out, _>(std::slice::from_ref(&self), move |mut v| {
            let input = v.pop().expect("exactly one input");
            Ok(func(input)?.into_iter().collect())
        })
        .await?;

        Self::upload_all(out, Path::new(&self.file_key)).await
    }

    /// N -> 1, result written into `self`.
    pub async fn transform_many_to_one<In, Out>(
        self,
        inputs: Vec<Self>,
        func: impl FnOnce(Vec<In>) -> eyre::Result<Out> + Send + 'static,
    ) -> eyre::Result<Self>
    where
        In: Payload,
        Out: Payload,
    {
        let mut out = Self::run::<In, Out, _>(&inputs, move |v| Ok(vec![func(v)?])).await?;

        self.write(out.pop().expect("exactly one output")).await?;
        Ok(self)
    }

    /// N -> M, each output uploaded as a new file named like `sample_path`.
    pub async fn transform_many_to_many<In, Out, I>(
        inputs: Vec<Self>,
        sample_path: impl AsRef<Path> + Send,
        func: impl FnOnce(Vec<In>) -> eyre::Result<I> + Send + 'static,
    ) -> eyre::Result<Vec<Self>>
    where
        In: Payload,
        Out: Payload,
        I: IntoIterator<Item = Out>,
    {
        let sample: PathBuf = sample_path.as_ref().to_path_buf();

        let out =
            Self::run::<In, Out, _>(&inputs, move |v| Ok(func(v)?.into_iter().collect())).await?;

        Self::upload_all(out, &sample).await
    }

    // ---------------------------------------------------------------------
    // Read-only "tap" variants: nothing is written or uploaded
    // ---------------------------------------------------------------------

    /// Reads one file and lets `func` look at it by reference, returning
    /// whatever `func` computes (dimensions, hash, a validation result, ...).
    /// The stored file is never changed, and `self` is only borrowed.
    pub async fn inspect<In, R>(
        &self,
        func: impl FnOnce(&In) -> eyre::Result<R> + Send + 'static,
    ) -> eyre::Result<R>
    where
        In: Payload,
        R: Send + 'static,
    {
        let bytes = self.read().await?;

        tokio::task::spawn_blocking(move || {
            let input = In::decode(bytes)?;
            func(&input)
        })
        .await?
    }

    /// Same as `inspect`, but for several files at once.
    pub async fn inspect_many<In, R>(
        inputs: &[Self],
        func: impl FnOnce(&[In]) -> eyre::Result<R> + Send + 'static,
    ) -> eyre::Result<R>
    where
        In: Payload,
        R: Send + 'static,
    {
        let mut raw = Vec::with_capacity(inputs.len());
        for input in inputs {
            raw.push(input.read().await?);
        }

        tokio::task::spawn_blocking(move || {
            let decoded = raw
                .into_iter()
                .map(In::decode)
                .collect::<eyre::Result<Vec<_>>>()?;
            func(&decoded)
        })
        .await?
    }
}

impl FileData {
    pub async fn enqueue<B>(self, backend: &mut B) -> Result<(), TaskSinkError<B::Error>>
    where
        B: WorkflowSink<Self>,
        B::Codec: Codec<Self, Compact = B::Compact>,
    {
        backend.push_start(self).await
    }
}

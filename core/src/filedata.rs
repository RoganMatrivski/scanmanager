use apalis::prelude::*;
use apalis_workflow::WorkflowSink;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileData {
    pub file_key: String,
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

impl FileData {
    pub async fn enqueue<B>(self, backend: &mut B) -> Result<(), TaskSinkError<B::Error>>
    where
        B: WorkflowSink<Self>,
        B::Codec: Codec<Self, Compact = B::Compact>,
    {
        backend.push_start(self).await
    }
}

use apalis::prelude::*;
use apalis_file_storage::JsonStorage;
use apalis_workflow::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataStuff {
    pub filekey: String,
}

impl DataStuff {
    pub async fn new(bin: Vec<u8>, path: impl AsRef<std::path::Path>) -> Self {
        let p = path.as_ref();
        let name = if let Some(name) = p.file_name() {
            name.to_string_lossy().into_owned()
        } else {
            uuid::Uuid::new_v4().to_string()
        };

        crate::statics::APP_STORAGE
            .create(&name, bin, None)
            .await
            .expect("Failed to upload file to storage");

        Self { filekey: name }
    }

    /// Detect the orientation of the image.
    pub async fn detect_orient(self) -> Result<u32, BoxDynError> {
        let filestorage = crate::statics::APP_STORAGE.clone();
        let key = self.filekey.clone();
        let imgfile = filestorage.read(&key).await?;

        let img = image::load_from_memory(&imgfile)?;

        let orient = scanmanager_imgproc::detect_orientation(&img)?;

        println!("{key} orient: {orient:?}");

        Ok(orient.degrees() as u32)
    }
}

pub async fn test_doc_orient2() -> eyre::Result<()> {
    let workflow = SteppedFlow::new("test_doc").and_then(DataStuff::detect_orient);

    let mut storage = JsonStorage::new_temp()?;

    let path = std::path::PathBuf::from("tmp/images/bilevel.jpg");
    let imgfile = std::fs::read(&path)?;

    storage
        .push_start(DataStuff::new(imgfile, path).await)
        .await?;

    let worker = WorkerBuilder::new("smtn-idk")
        .backend(storage)
        .on_event(|ctx, ev| println!("Event: {:?}", ev))
        .build(workflow);

    worker.run().await?;

    Ok(())
}

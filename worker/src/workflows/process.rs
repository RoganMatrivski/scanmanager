use apalis::prelude::BoxDynError;
use scanmanager_imgproc as imgproc;

use crate::workflows::FileData;

pub async fn process(file: FileData) -> Result<FileData, BoxDynError> {
    file.transform(|img: Vec<u8>| {
        let images = imgproc::process_image(&img)?;

        // TODO: Upload to S3 with crate::statics::ARCHIVE_STORAGE

        Ok(images.ocr)
    })
    .await
    .map_err(BoxDynError::from)
}

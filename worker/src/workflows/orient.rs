use apalis::prelude::BoxDynError;
use scanmanager_imgproc as imgproc;

use crate::workflows::FileData;

pub async fn orient(file: FileData) -> Result<FileData, BoxDynError> {
    file.transform(|img| {
        let orient = imgproc::detect_orientation(&img)?;
        let oriented_image = orient.correct(img);
        Ok(oriented_image)
    })
    .await
    .map_err(BoxDynError::from)
}

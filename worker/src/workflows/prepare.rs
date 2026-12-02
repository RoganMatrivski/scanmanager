use apalis::prelude::BoxDynError;
use scanmanager_imgproc as imgproc;
use uuid::Uuid;

use crate::statics::ARCHIVE_STORAGE;
use crate::workflows::{FileData, fatal};

/// Orient + classify + encode in one step, so the image never round-trips
/// through storage between the two.
///
/// Archive copy goes to `ARCHIVE_STORAGE` as `<original stem>.<ext>`, and the
/// OCR copy becomes the new working file (`<original stem>.jpg` or `.tif`).
/// Both record the scan's DPI where the format allows: from the original's
/// metadata, or estimated as A4 when it has none (see `imgproc::dpi`).
pub async fn prepare(file: FileData) -> Result<FileData, BoxDynError> {
    if file.already_done {
        return Ok(file);
    }
    let bytes = file.read().await?;

    // Decoding and processing only depend on the bytes, so if they fail once
    // they fail every time: fatal. Reading/writing storage stays retryable.
    let images = tokio::task::spawn_blocking(move || -> eyre::Result<imgproc::Images> {
        let img = image::load_from_memory(&bytes)?;
        let (dpi, dpi_source) = imgproc::dpi::resolve(&bytes, img.width(), img.height());
        let orient = imgproc::detect_orientation(&img)?;
        tracing::debug!(?orient, dpi, ?dpi_source, "Detected orientation and DPI");
        imgproc::process_dynamic(orient.correct(img), dpi)
    })
    .await?;
    let images = match images {
        Ok(images) => images,
        Err(e) => {
            // the job ends here (finish won't run), so drop the working copy
            if let Err(del) = file.delete().await {
                tracing::warn!(name = %file.name, "Couldn't delete working file: {del:#}");
            }
            return Err(fatal(e.wrap_err(format!("can't process {}", file.name))));
        }
    };

    let archive_key = archive(&file, &images.archive, &images.archive_ext).await?;
    tracing::info!(name = %file.name, %archive_key, "Archived");

    let ocr_name = file.name_with_ext(&images.ocr_ext);
    let mut ocr = FileData::upload(images.ocr, &ocr_name).await?;
    ocr.source = file.source.clone();
    ocr.archive_key = Some(archive_key);
    file.delete().await?;

    Ok(ocr)
}

/// Writes the archive copy under the original name, never overwriting a
/// different file: an identical existing copy (e.g. this step being retried)
/// is reused, and a different one gets a short random suffix.
async fn archive(file: &FileData, bytes: &[u8], ext: &str) -> eyre::Result<String> {
    let key = file.name_with_ext(ext);

    let key = if !ARCHIVE_STORAGE.exists(&key).await? {
        key
    } else if ARCHIVE_STORAGE.read(&key).await? == bytes {
        return Ok(key);
    } else {
        let suffix = &Uuid::new_v4().simple().to_string()[..8];
        format!("{}-{suffix}.{ext}", file.stem())
    };

    ARCHIVE_STORAGE.create(&key, bytes.to_vec(), None).await?;
    Ok(key)
}

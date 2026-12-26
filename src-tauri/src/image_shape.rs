//! The size of an image as the window shows it, read from the file. The grid plans its tall cells
//! for portrait images from this, before any of them is on screen.

use std::path::Path;

use image::{metadata::Orientation, ImageDecoder, ImageReader};
use serde::Serialize;
use tauri::{AppHandle, Manager};

#[derive(Serialize)]
pub struct Shape {
    path: String,
    w: u32,
    h: u32,
}

/// `None` for a file that cannot be read, AVIF, SVG and ICO among them.
fn shown_size(path: &Path) -> Option<(u32, u32)> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    // The webview turns a photo the way its EXIF tag says; the header has the sensor's way up.
    let turned = matches!(
        decoder.orientation(),
        Ok(Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH)
    );
    Some(if turned { (h, w) } else { (w, h) })
}

/// One answer per path, 0x0 where the size cannot be told.
#[tauri::command]
pub async fn image_shapes(app: AppHandle, paths: Vec<String>) -> Result<Vec<Shape>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = app.asset_protocol_scope();
        paths
            .into_iter()
            .map(|path| {
                // The same limit as the grid: only folders the user opened in this session.
                let size = scope.is_allowed(&path).then(|| shown_size(Path::new(&path))).flatten();
                let (w, h) = size.unwrap_or((0, 0));
                Shape { path, w, h }
            })
            .collect()
    })
    .await
    .map_err(|error| format!("Reading image sizes failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_size_from_the_file_whatever_its_name_says() {
        let path = std::env::temp_dir().join(format!("siv-shape-{}.jpg", std::process::id()));
        image::RgbImage::new(3, 7)
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(shown_size(&path), Some((3, 7)));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(shown_size(&path), None);
    }
}

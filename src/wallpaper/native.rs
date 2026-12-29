use anyhow::{Context, Result, ensure};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CFURL,
};
use objc2_foundation::{NSDictionary, NSURL};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize,
};
use std::path::{Path, PathBuf};

fn source(path: &Path) -> Option<CFRetained<CGImageSource>> {
    let url = CFURL::from_file_path(path)?;
    // SAFETY: Valid file URL, no untyped options.
    unsafe { CGImageSource::with_url(&url, None) }
}

pub(super) fn readable(path: &Path) -> bool {
    // SAFETY: ImageIO owns the retained source throughout the call.
    source(path).is_some_and(|image| unsafe { image.count() > 0 })
}

/// Decode only a small, oriented preview off the main thread. Never pass a
/// collection of full-resolution desktop images to the GPUI image cache.
pub fn thumbnail(path: &Path) -> Option<Vec<u8>> {
    let source = source(path)?;
    let size = CFNumber::new_i32(360);
    let yes = CFBoolean::new(true);
    // SAFETY: Each ImageIO key is paired with its documented CF value type.
    // The destination is a private buffer, read only after finalization.
    unsafe {
        let options = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[yes, yes, &size],
        );
        let image = source.thumbnail_at_index(0, Some(options.as_ref()))?;
        let data = CFMutableData::new(None, 0)?;
        let dest =
            CGImageDestination::with_data(&data, &CFString::from_str("public.jpeg"), 1, None)?;
        dest.add_image(&image, None);
        dest.finalize().then(|| data.to_vec())
    }
}

pub fn current() -> Option<PathBuf> {
    let screens = NSScreen::screens(MainThreadMarker::new()?);
    let screen = screens.firstObject()?;
    NSWorkspace::sharedWorkspace()
        .desktopImageURLForScreen(&screen)?
        .to_file_path()
}

pub fn apply(path: &Path) -> Result<()> {
    let main = MainThreadMarker::new().context("请在主线程设置桌面壁纸")?;
    ensure!(readable(path), "壁纸已移除或无法读取，请刷新壁纸库");
    let url = NSURL::from_file_path(path).context("无效的壁纸路径")?;
    let workspace = NSWorkspace::sharedWorkspace();
    let screens = NSScreen::screens(main);
    ensure!(!screens.is_empty(), "没有可用的显示器");
    let options = NSDictionary::new();
    for (i, screen) in screens.iter().enumerate() {
        // SAFETY: On the AppKit main thread. An empty dictionary requests
        // the system defaults and contains no incorrectly typed option values.
        unsafe { workspace.setDesktopImageURL_forScreen_options_error(&url, &screen, &options) }
            .map_err(|e| {
                anyhow::anyhow!(
                    "无法设置显示器 {} 的壁纸：{}",
                    i + 1,
                    e.localizedDescription()
                )
            })?;
    }
    Ok(())
}

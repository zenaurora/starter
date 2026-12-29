//! Local stills are grouped by their parent directory. The system desktop URL
//! is the cursor, so a restart or an external change cannot leave a stale index.
mod native;
pub use native::{apply, current, thumbnail};

use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Previous,
    Next,
    Random,
}

#[derive(Default)]
pub struct Library {
    pub collections: BTreeMap<String, Vec<PathBuf>>,
}

impl Library {
    pub fn scan(root: &Path) -> Result<Self> {
        let mut library = Self::default();
        if !root.try_exists()? {
            return Ok(library);
        }
        library.scan_folder(root, Path::new(""), 2)?;
        for images in library.collections.values_mut() {
            images.sort_unstable();
        }
        Ok(library)
    }

    // Direct additions, user albums, and Omarchy's <provider>/<theme> layout.
    // Never follow symlinks, hidden source files or arbitrary directory trees.
    fn scan_folder(&mut self, root: &Path, folder: &Path, depth: u8) -> Result<()> {
        let directory = root.join(folder);
        for entry in fs::read_dir(&directory)
            .with_context(|| format!("无法读取壁纸目录 {}", directory.display()))?
        {
            let entry = entry?;
            let name = entry.file_name();
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let ty = entry.file_type()?;
            if ty.is_dir() && depth > 0 {
                self.scan_folder(root, &folder.join(name), depth - 1)?;
            } else if ty.is_file() && is_image(&entry.path()) {
                let key = if folder.as_os_str().is_empty() {
                    ".".to_string()
                } else {
                    folder.to_string_lossy().into_owned()
                };
                self.collections.entry(key).or_default().push(entry.path());
            }
        }
        Ok(())
    }

    pub fn images(&self, collection: &str) -> Vec<PathBuf> {
        if collection.is_empty() {
            self.collections.values().flatten().cloned().collect()
        } else {
            self.collections
                .get(collection)
                .cloned()
                .unwrap_or_default()
        }
    }
}

fn is_image(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "heic" | "tif" | "tiff" | "bmp"
        )
    })
}

/// Wrap in filename order. If the current desktop is outside the collection,
/// start at the corresponding end. Random rotation avoids consecutive repeats.
pub fn pick<'a>(images: &'a [PathBuf], current: Option<&Path>, step: Step) -> Option<&'a Path> {
    let n = images.len();
    if n == 0 {
        return None;
    }
    let selected = images.iter().position(|p| Some(p.as_path()) == current);
    let start = match step {
        Step::Next => selected.map_or(0, |i| (i + 1) % n),
        Step::Previous => selected.map_or(n - 1, |i| (i + n - 1) % n),
        Step::Random => match selected {
            Some(i) if n > 1 => (i + fastrand::usize(1..n)) % n,
            _ => fastrand::usize(0..n),
        },
    };
    // A damaged or recently deleted file must not stall the rotation.
    (0..n)
        .map(|offset| match step {
            Step::Previous => (start + n - offset) % n,
            _ => (start + offset) % n,
        })
        .filter(|&i| Some(i) != selected)
        .chain(selected)
        .map(|i| images[i].as_path())
        .find(|path| native::readable(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Config, WallpaperConfig},
        hotkeys,
    };
    use std::os::unix::fs::symlink;

    fn picture(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::DynamicImage::new_rgb8(32, 18).save(path).unwrap();
    }

    #[test]
    fn only_visible_stills_in_the_library_are_addressable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("wallpapers");
        assert!(Library::scan(&root).unwrap().images("").is_empty());
        for name in [
            "omarchy/nord/02.webp",
            "omarchy/nord/01.JPG",
            "own.png",
            "custom/snow.png",
            ".upstream/ignore.png",
            "omarchy/nord/.hidden.png",
            "omarchy/nord/deep/ignore.png",
        ] {
            picture(&root.join(name));
        }
        fs::write(root.join("movie.mp4"), b"not a still").unwrap();
        symlink(temp.path(), root.join("loop")).unwrap();
        symlink(root.join("own.png"), root.join("copy.jpg")).unwrap();
        let library = Library::scan(&root).unwrap();
        assert_eq!(library.images("").len(), 4);
        assert_eq!(library.images("."), [root.join("own.png")]);
        assert_eq!(library.images("custom"), [root.join("custom/snow.png")]);
        assert_eq!(
            library.images("omarchy/nord"),
            [
                root.join("omarchy/nord/01.JPG"),
                root.join("omarchy/nord/02.webp")
            ]
        );
        assert!(library.images("../elsewhere").is_empty());
        assert!(library.images("missing").is_empty());
    }

    #[test]
    fn steps_wrap_around_skip_broken_images_and_handle_external_desktops() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["a.webp", "b.jpg", "c.png", "d.png"].map(|file| dir.path().join(file));
        picture(&paths[0]);
        fs::write(&paths[1], b"bad data").unwrap();
        picture(&paths[3]);
        let first = Some(paths[0].as_path());
        let last = Some(paths[3].as_path());
        assert_eq!(pick(&paths, None, Step::Next), first);
        assert_eq!(
            pick(&paths, Some(Path::new("/external")), Step::Previous),
            last
        );
        assert_eq!(pick(&paths, first, Step::Next), last);
        assert_eq!(pick(&paths, last, Step::Next), first);
        assert_eq!(pick(&paths, first, Step::Previous), last);
        assert_eq!(pick(&paths, last, Step::Previous), first);
        assert_eq!(pick(&[], None, Step::Random), None);
        assert_eq!(pick(&paths[1..3], None, Step::Next), None);
        assert_eq!(pick(&paths[..1], first, Step::Random), first);
        for _ in 0..20 {
            assert_eq!(pick(&paths, first, Step::Random), last);
            assert_eq!(pick(&paths, last, Step::Random), first);
        }
        assert_eq!(
            image::load_from_memory(&thumbnail(&paths[0]).unwrap())
                .unwrap()
                .width(),
            32
        );
        assert!(thumbnail(&paths[1]).is_none());
    }

    #[test]
    fn wallpaper_config_is_opt_in_and_hotkeys_use_existing_conflict_checks() {
        let mut config: Config = toml::from_str("theme='everforest'").unwrap();
        assert_eq!(config.wallpaper, WallpaperConfig::default());
        assert!(!config.wallpaper.rotate);
        assert_eq!(hotkeys::bindings(&config).unwrap().len(), 1);
        config.wallpaper = toml::from_str(
            "collection='omarchy/nord'\nrotate=true\nshuffle=true\ninterval_minutes=45\nnext_hotkey='Cmd+Ctrl+W'",
        ).unwrap();
        let encoded = toml::to_string_pretty(&config).unwrap();
        assert_eq!(
            toml::from_str::<Config>(&encoded).unwrap().wallpaper,
            config.wallpaper
        );
        assert_eq!(
            hotkeys::bindings(&config).unwrap()[1].1,
            hotkeys::Action::NextWallpaper
        );
        config.wallpaper.next_hotkey = config.launcher_hotkey.clone();
        assert!(hotkeys::bindings(&config).is_err());
        for invalid in [
            "interval_minutes=0",
            "interval_minutes=-1",
            "interval_minutes=65536",
            "extra=true",
        ] {
            assert!(toml::from_str::<WallpaperConfig>(invalid).is_err());
        }
    }
}

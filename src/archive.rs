//! Moving processed source files out of the input folder.

use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// Archive folder for one batch.
///
/// Remembers the batch's input root so archived files keep their sub-folder
/// layout: `inbox/a/b.md` processed from `inbox` is stored as `<archive>/a/b.md`.
pub struct Archive {
    dir: PathBuf,
    input_root: PathBuf,
}

impl Archive {
    /// Create the archive folder (if missing) for files collected from `input_root`.
    /// `input_root` may be a folder or, in single-file mode, the file itself.
    pub fn new(dir: &Path, input_root: &Path) -> Result<Self> {
        fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create archive folder {:?}", dir))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            input_root: input_root.to_path_buf(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Compute where `file` goes inside the archive folder.
    ///
    /// * Input root is a folder: the file keeps its path relative to it.
    /// * Input root is the file itself (single-file mode): `strip_prefix`
    ///   gives an empty path, so the bare file name is used instead.
    /// * `file` is not under the input root (should not happen): bare file
    ///   name too, so we never write outside the archive folder.
    pub fn destination(&self, file: &Path) -> PathBuf {
        let rel = file
            .strip_prefix(&self.input_root)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(file.file_name().unwrap_or_default()));
        self.dir.join(rel)
    }

    /// Move `file` into the archive and return its new path.
    pub fn store(&self, file: &Path) -> Result<PathBuf> {
        let dest = self.destination(file);
        move_file(file, &dest)?;
        Ok(dest)
    }
}

/// Move `src` to `dest`, creating `dest`'s parent folders as needed.
///
/// Tries `fs::rename` first: atomic and cheap on the same filesystem. If
/// that fails because `dest` is on a different mount (Linux `EXDEV`, reported
/// as `ErrorKind::CrossesDevices`), it falls back to [`copy_then_remove`].
/// Any other rename error (permissions, missing source...) is returned
/// unchanged; a copy would not fix it.
pub fn move_file(src: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create archive folder {:?}", parent))?;
    }
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => copy_then_remove(src, dest),
        Err(e) => Err(e).with_context(|| format!("Failed to move {:?} to {:?}", src, dest)),
    }
}

/// Fallback for a move across filesystems: copy, then delete the source.
///
/// Not atomic. If the delete fails, the file exists in both places: the
/// error says so and the source is NOT lost. That beats deleting first and
/// risking data loss.
pub fn copy_then_remove(src: &Path, dest: &Path) -> Result<()> {
    fs::copy(src, dest).with_context(|| format!("Failed to copy {:?} to {:?}", src, dest))?;
    fs::remove_file(src).with_context(|| {
        format!(
            "Copied {:?} to {:?} but failed to remove the original (file now exists in both places)",
            src, dest
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    fn archive(input_root: &str) -> Archive {
        // `destination` is pure path math; no folder is needed for these tests.
        Archive {
            dir: PathBuf::from("archive"),
            input_root: PathBuf::from(input_root),
        }
    }

    #[test]
    fn destination_keeps_relative_path_for_folder_input() {
        let dest = archive("inbox").destination(Path::new("inbox/a/b.md"));
        assert_eq!(dest, Path::new("archive/a/b.md"));
    }

    #[test]
    fn destination_uses_file_name_for_single_file_input() {
        let dest = archive("inbox/a/b.md").destination(Path::new("inbox/a/b.md"));
        assert_eq!(dest, Path::new("archive/b.md"));
    }

    #[test]
    fn destination_never_escapes_archive_for_foreign_path() {
        let dest = archive("inbox").destination(Path::new("/elsewhere/x.md"));
        assert_eq!(dest, Path::new("archive/x.md"));
    }

    #[test]
    fn store_moves_file_into_nested_archive_path() {
        let tmp = TempDir::new("archive-store");
        let input = tmp.path().join("inbox");
        let src = tmp.write("inbox/sub/note.md", "hello");
        let arch = Archive::new(&tmp.path().join("archive"), &input).unwrap();

        let dest = arch.store(&src).unwrap();

        assert_eq!(dest, tmp.path().join("archive/sub/note.md"));
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "hello");
    }

    #[test]
    fn move_file_reports_error_instead_of_panicking() {
        let tmp = TempDir::new("move-missing");
        let err =
            move_file(&tmp.path().join("missing.md"), &tmp.path().join("out/x.md")).unwrap_err();
        assert!(err.to_string().contains("Failed to move"), "{err:#}");
    }

    #[test]
    fn copy_then_remove_moves_content() {
        // The cross-device fallback path, tested directly. A real EXDEV needs
        // two mounts, which a unit test cannot rely on.
        let tmp = TempDir::new("copy");
        let src = tmp.write("a.md", "data");
        let dest = tmp.path().join("b.md");

        copy_then_remove(&src, &dest).unwrap();

        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "data");
    }
}

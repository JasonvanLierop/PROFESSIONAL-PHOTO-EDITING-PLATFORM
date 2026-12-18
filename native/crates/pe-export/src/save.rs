//! Writing exported files: output paths and safe writes (no silent overwrites, never the
//! original photo, no half-written files left behind).

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::naming::{apply_naming_template, NamingContext};
use crate::settings::ExportFormat;
use crate::ExportError;

/// Where an export goes: `target` itself, or, when `target` is a folder, a file in it named by
/// the template plus the format's extension.
pub fn output_path(target: &Path, format: ExportFormat, template: &str, ctx: &NamingContext) -> PathBuf {
    if target.is_dir() {
        target.join(format!("{}.{}", apply_naming_template(template, ctx), format.extension()))
    } else {
        target.to_path_buf()
    }
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Writes `bytes` to `path`. An existing file is only replaced with `overwrite` (atomically,
/// through a temporary file in the same folder); files in `protected` are never replaced.
pub fn write_file(path: &Path, bytes: &[u8], overwrite: bool, protected: &[&Path]) -> Result<(), ExportError> {
    if protected.iter().any(|p| is_same_file(path, p)) {
        return Err(ExportError::InvalidInput(format!("{} is the photo being exported; it is never overwritten", path.display())));
    }
    if !overwrite {
        // `create_new` fails if the file exists, also when it appears after any check.
        let mut file = OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => ExportError::Exists(path.to_path_buf()),
            _ => ExportError::Io(e),
        })?;
        return file.write_all(bytes).and_then(|_| file.sync_all()).map_err(|e| {
            let _ = fs::remove_file(path);
            ExportError::Io(e)
        });
    }
    let name = path.file_name().ok_or_else(|| ExportError::InvalidInput(format!("{} is not a file path", path.display())))?;
    let temp = path.with_file_name(format!(".{}.{}.tmp", name.to_string_lossy(), std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    result.map_err(|e| {
        let _ = fs::remove_file(&temp);
        ExportError::Io(e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pe-export-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn never_overwrites_unless_asked_and_never_the_original() {
        let dir = temp_dir("save");
        let path = dir.join("out.jpg");
        write_file(&path, b"one", false, &[]).unwrap();
        assert!(matches!(write_file(&path, b"two", false, &[]), Err(ExportError::Exists(_))));
        assert_eq!(fs::read(&path).unwrap(), b"one");
        write_file(&path, b"two", true, &[]).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(matches!(write_file(&path, b"three", true, &[&path]), Err(ExportError::InvalidInput(_))));
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary files left");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_get_a_file_named_by_the_template() {
        let dir = temp_dir("naming");
        let ctx = NamingContext { file_name: "IMG_1.CR3".into(), ..Default::default() };
        assert_eq!(output_path(&dir, ExportFormat::Tiff, "{name}-print", &ctx), dir.join("IMG_1-print.tif"));
        assert_eq!(output_path(&dir.join("x.png"), ExportFormat::Png, "{name}", &ctx), dir.join("x.png"));
        fs::remove_dir_all(dir).unwrap();
    }
}

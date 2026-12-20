//! Finding originals that were moved or renamed outside the app: check which paths are gone,
//! then look for files with the same quick hash in a folder the user points at.
//!
//! A relinked original takes its photos along: the photo and its virtual copies move to the
//! library folder that importing the new path afresh would give them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::Transaction;
use serde::Serialize;

use crate::hash::{sample_file, FileSample};
use crate::import::{scan, single_file_folder, ImportFailure, ImportProgress};
use crate::photos::{file_name_of, path_text};
use crate::{savepoint, Catalog, Error, Result};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingFile {
    pub path: String,
    pub photo_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelinkReport {
    /// (old path, new path) of every original found again.
    pub relinked: Vec<(String, String)>,
    /// Originals still not found.
    pub missing: usize,
    /// Files that match several missing originals of the same name or none of their names.
    pub ambiguous: Vec<PathBuf>,
    pub failed: Vec<ImportFailure>,
}

/// Points a file record at its new path and moves all its photos (the photo and its virtual
/// copies) to the library `folder` of that path; the search index follows by trigger. A sidecar
/// the catalogue knew is written again at the new place (unless one with the same content is
/// already there, which the sidecar code sees).
pub(crate) fn move_file(tx: &Transaction, file_id: i64, new_path: &str, folder: &str, sample: &FileSample) -> Result<()> {
    tx.prepare_cached(
        "UPDATE files SET path = ?, modified_ms = ?, missing = 0, sidecar_dirty = sidecar_dirty + (sidecar_hash IS NOT NULL) WHERE id = ?",
    )?
    .execute(rusqlite::params![new_path, sample.modified_ms, file_id])
    .map_err(|e| match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::ConstraintViolation) => Error::InvalidInput(format!("{new_path} is already in the catalogue as another photo")),
        _ => e.into(),
    })?;
    tx.prepare_cached("UPDATE photos SET folder = ? WHERE file_id = ?")?.execute(rusqlite::params![folder, file_id])?;
    Ok(())
}

struct Lost {
    file_id: i64,
    path: String,
    quick_hash: String,
}

/// A file with the content of one or more missing originals.
struct Hit {
    path: PathBuf,
    /// Its library folder, as importing the searched folder would give it.
    folder: String,
    sample: FileSample,
}

/// Which hit each missing original gets, given the hits with its content (`matches`): the one
/// hit with its file name, else the only hit no other original takes. A hit two originals
/// could take goes to neither; the user picks.
fn assign(lost_names: &[String], hit_names: &[String], matches: &[Vec<usize>]) -> Vec<Option<usize>> {
    let mut chosen = vec![None; lost_names.len()];
    let by_name = matches.iter().zip(lost_names).map(|(hits, name)| single(hits.iter().copied().filter(|&hit| hit_names[hit] == *name))).collect();
    claim(by_name, &mut chosen, hit_names.len());
    let taken: HashSet<usize> = chosen.iter().flatten().copied().collect();
    let by_content = matches
        .iter()
        .zip(&chosen)
        .map(|(hits, done)| if done.is_some() { None } else { single(hits.iter().copied().filter(|hit| !taken.contains(hit))) })
        .collect();
    claim(by_content, &mut chosen, hit_names.len());
    chosen
}

/// The only item, if there is exactly one.
fn single(mut items: impl Iterator<Item = usize>) -> Option<usize> {
    match (items.next(), items.next()) {
        (Some(item), None) => Some(item),
        _ => None,
    }
}

/// Gives each original the hit it wants, unless another original wants that hit too.
fn claim(wanted: Vec<Option<usize>>, chosen: &mut [Option<usize>], hits: usize) {
    let mut claims = vec![0usize; hits];
    wanted.iter().flatten().for_each(|&hit| claims[hit] += 1);
    for (index, hit) in wanted.into_iter().enumerate() {
        if let Some(hit) = hit.filter(|&hit| claims[hit] == 1) {
            chosen[index] = Some(hit);
        }
    }
}

impl Catalog {
    /// Checks that every original is still where the catalogue says, marks the ones that are
    /// gone (and the ones that are back), and lists the missing ones.
    pub fn check_originals(&self) -> Result<Vec<MissingFile>> {
        let files: Vec<(i64, String, bool)> = self.read(|conn| {
            let files = conn.prepare("SELECT id, path, missing FROM files")?.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(files)
        })?;
        let changed: Vec<(i64, bool)> =
            files.into_iter().filter_map(|(id, path, was_missing)| (Path::new(&path).is_file() == was_missing).then_some((id, !was_missing))).collect();
        self.write(|tx| {
            for (id, missing) in &changed {
                tx.prepare_cached("UPDATE files SET missing = ? WHERE id = ?")?.execute(rusqlite::params![missing, id])?;
            }
            let mut statement = tx.prepare(
                "SELECT f.path, json_group_array(p.id ORDER BY p.pk) FROM files f JOIN photos p ON p.file_id = f.id WHERE f.missing GROUP BY f.id ORDER BY f.path",
            )?;
            let missing = statement
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                .map(|row| {
                    let (path, ids) = row?;
                    Ok(MissingFile { path, photo_ids: serde_json::from_str(&ids).map_err(|e| Error::Corrupt(e.to_string()))? })
                })
                .collect::<Result<_>>()?;
            Ok(missing)
        })
    }

    /// Looks for the missing originals in `folder` (recursively) by content and points the
    /// catalogue at the files found. Only files whose size matches a missing original are
    /// read. Where several files or originals share a content, file names decide; files that
    /// still fit more than one original are listed as ambiguous. A relinked photo moves to the
    /// library folder that importing `folder` would give its file.
    pub fn relink_folder(&self, folder: &Path, progress: &mut dyn FnMut(&ImportProgress)) -> Result<RelinkReport> {
        self.check_originals()?;
        let lost: Vec<(u64, Lost)> = self.read(|conn| {
            let lost = conn
                .prepare("SELECT id, path, size, quick_hash FROM files WHERE missing ORDER BY path")?
                .query_map([], |row| Ok((row.get(2)?, Lost { file_id: row.get(0)?, path: row.get(1)?, quick_hash: row.get(3)? })))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(lost)
        })?;
        let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
        for (index, (size, _)) in lost.iter().enumerate() {
            by_size.entry(*size).or_default().push(index);
        }
        let lost: Vec<Lost> = lost.into_iter().map(|(_, file)| file).collect();
        let mut report = RelinkReport::default();
        let candidates = scan(&[folder.to_path_buf()], &mut report.failed);
        let total = candidates.len();
        let mut hits: Vec<Hit> = Vec::new();
        let mut matches: Vec<Vec<usize>> = vec![Vec::new(); lost.len()];
        for (done, candidate) in candidates.iter().enumerate() {
            progress(&ImportProgress { done, total, current: file_name_of(&candidate.path) });
            let Ok(metadata) = std::fs::metadata(&candidate.path) else { continue };
            let Some(same_size) = by_size.get(&metadata.len()) else { continue };
            let sample = match sample_file(&candidate.path) {
                Ok(sample) => sample,
                Err(e) => {
                    report.failed.push(ImportFailure::new(&candidate.path, &Error::io(&candidate.path, e)));
                    continue;
                }
            };
            let same_content: Vec<usize> = same_size.iter().copied().filter(|&index| lost[index].quick_hash == sample.quick_hash).collect();
            if same_content.is_empty() {
                continue;
            }
            for index in same_content {
                matches[index].push(hits.len());
            }
            hits.push(Hit { path: candidate.path.clone(), folder: candidate.folder.clone(), sample });
        }
        progress(&ImportProgress { done: total, total, current: String::new() });

        let lost_names: Vec<String> = lost.iter().map(|file| file_name_of(Path::new(&file.path))).collect();
        let hit_names: Vec<String> = hits.iter().map(|hit| file_name_of(&hit.path)).collect();
        let chosen = assign(&lost_names, &hit_names, &matches);
        let used: HashSet<usize> = chosen.iter().flatten().copied().collect();
        report.ambiguous = hits.iter().enumerate().filter(|(index, _)| !used.contains(index)).map(|(_, hit)| hit.path.clone()).collect();
        let results = self.write(|tx| {
            Ok(lost
                .iter()
                .zip(&chosen)
                .filter_map(|(file, hit)| hit.map(|hit| (file, &hits[hit])))
                .map(|(file, hit)| {
                    let result = path_text(&hit.path).and_then(|new_path| savepoint(tx, || move_file(tx, file.file_id, &new_path, &hit.folder, &hit.sample)).map(|_| new_path));
                    (file.path.clone(), hit.path.clone(), result)
                })
                .collect::<Vec<_>>())
        })?;
        for (old_path, path, result) in results {
            match result {
                Ok(new_path) => report.relinked.push((old_path, new_path)),
                Err(error) => report.failed.push(ImportFailure::new(&path, &error)),
            }
        }
        report.missing = self.read(|conn| Ok(conn.query_row("SELECT count(*) FROM files WHERE missing", [], |row| row.get(0))?))?;
        Ok(report)
    }

    /// Points a photo's original at `new_path` by hand. The file there must have the same
    /// content (quick hash) as the original. Its photos move to the library folder that
    /// importing `new_path` on its own gives: the name of the folder it is in.
    pub fn relink(&self, id: &str, new_path: &Path) -> Result<()> {
        let path = path_text(new_path)?;
        let folder = single_file_folder(Path::new(&path));
        let sample = sample_file(new_path).map_err(|e| Error::io(new_path, e))?;
        self.write(|tx| {
            let pk = crate::photos::photo_pk(tx, id)?;
            let (file_id, hash): (i64, String) =
                tx.query_row("SELECT f.id, f.quick_hash FROM photos p JOIN files f ON f.id = p.file_id WHERE p.pk = ?", [pk], |row| Ok((row.get(0)?, row.get(1)?)))?;
            if hash != sample.quick_hash {
                return Err(Error::InvalidInput(format!("{} is not the same photo (its content differs)", new_path.display())));
            }
            move_file(tx, file_id, &path, &folder, &sample)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn names_decide_between_equal_files_and_doubt_leaves_files_alone() {
        // a.jpg moved and renamed: its only match is taken.
        assert_eq!(assign(&names(&["a.jpg"]), &names(&["b.jpg"]), &[vec![0]]), [Some(0)]);
        // Two equal originals, three equal files: names first, the third file is left over.
        let lost = names(&["one.jpg", "two.jpg"]);
        let hits = names(&["one.jpg", "three.jpg", "two.jpg"]);
        assert_eq!(assign(&lost, &hits, &[vec![0, 1, 2], vec![0, 1, 2]]), [Some(0), Some(2)]);
        // One file, two equal originals of other names: either could be meant.
        assert_eq!(assign(&lost, &names(&["three.jpg"]), &[vec![0], vec![0]]), [None, None]);
        // The name settles one; the other takes what is left.
        assert_eq!(assign(&lost, &names(&["one.jpg", "x.jpg"]), &[vec![0, 1], vec![0, 1]]), [Some(0), Some(1)]);
        // A file of one name that two originals of that name (in other folders) share.
        assert_eq!(assign(&names(&["a.jpg", "a.jpg"]), &names(&["a.jpg"]), &[vec![0], vec![0]]), [None, None]);
    }
}

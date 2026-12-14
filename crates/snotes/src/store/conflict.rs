//! Preserve incoming edits before an open session replaces a synced file.
//! Explicit merges are conservative unions. Originals remain recoverable.
use super::{fsio, read_versioned, InkFile, PageBody, PageDir, PageFile, StoreError};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn nonce() -> String {
    format!(
        "{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    )
}

fn preserve(path: &Path) -> Result<(), StoreError> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let backup = path.with_file_name(format!("{stem}.sync-conflict-{}.json", nonce()));
    fsio::write_bytes_atomic(&backup, &fs::read(path)?)
}

impl PageDir {
    pub fn checked_ink(
        &self,
        slide: Option<u32>,
        previous: Option<&InkFile>,
        next: &InkFile,
    ) -> Result<(), StoreError> {
        next.validate()?;
        let file = slide.map_or_else(|| self.free_ink(), |n| self.row_ink(n));
        if file.try_exists()? {
            let disk: InkFile = read_versioned(&file)?;
            if &disk == next {
                return Ok(());
            }
            if previous != Some(&disk) {
                preserve(&file)?;
            }
        }
        fsio::write_json_atomic(&file, next)
    }

    pub fn checked_page(&self, previous: &PageBody, next: &PageFile) -> Result<(), StoreError> {
        let disk = self.load_page()?;
        if &disk == next {
            return Ok(());
        }
        if &disk.body != previous && disk.body != next.body {
            preserve(&self.page_json())?;
        }
        // A rename in the navigator or on another machine wins over stale
        // titles in a queued layout-only save.
        let mut page = next.clone();
        page.title = disk.title;
        self.save_page(&page)
    }
}

fn unsupported() -> StoreError {
    StoreError::Invalid("These versions need manual review".into())
}

pub fn target(file: &Path) -> Option<(PathBuf, PathBuf)> {
    let name = file.file_name()?.to_str()?.strip_suffix(".json")?;
    let (stem, tag) = name.split_once(".sync-conflict-")?;
    if tag.is_empty() {
        return None;
    }
    let dir = file.parent()?;
    let page = if stem == "page" {
        dir
    } else if dir.file_name()? == "ink"
        && (stem == "free"
            || stem
                .strip_prefix("row-")
                .is_some_and(|s| s.parse::<u32>().is_ok_and(|n| n > 0)))
    {
        dir.parent()?
    } else {
        return None;
    };
    Some((page.to_owned(), dir.join(format!("{stem}.json"))))
}

/// Merge a recognized pair, keeping both source files under .resolved.
/// A newer, incomplete or incompatible file is never interpreted as empty.
pub fn merge(file: &Path) -> Result<(), StoreError> {
    let (page, main) = target(file).ok_or_else(unsupported)?;
    let dir = PageDir::new(&page);
    let mut layout = dir.load_page()?;
    let before = fs::read(&main)?;
    let incoming = fs::read(file)?;
    let result = if main == dir.page_json() {
        let other: PageFile = read_versioned(file)?;
        other.validate()?;
        match (&mut layout.body, other.body) {
            (PageBody::Deck { deck, rows }, PageBody::Deck { deck: d, rows: r })
                if *deck == d && rows.iter().map(|s| s.slide).eq(r.iter().map(|s| s.slide)) =>
            {
                for (ours, theirs) in rows.iter_mut().zip(r) {
                    ours.extra_height = ours.extra_height.max(theirs.extra_height);
                    ours.reserved = ours.reserved.max(theirs.reserved);
                }
            }
            (PageBody::Free { objects }, PageBody::Free { objects: other }) => {
                for mut obj in other {
                    if objects.contains(&obj) {
                        continue;
                    }
                    if objects.iter().any(|o| o.id == obj.id) {
                        obj.id = format!("merged-{}", nonce());
                    }
                    objects.push(obj);
                }
            }
            _ => return Err(unsupported()),
        }
        layout.validate()?;
        serde_json::to_vec_pretty(&layout)?
    } else {
        let valid = match layout.body {
            PageBody::Free { .. } => main == dir.free_ink(),
            PageBody::Deck { rows, .. } => rows.iter().any(|r| main == dir.row_ink(r.slide)),
        };
        if !valid {
            return Err(unsupported());
        }
        let mut ours: InkFile = read_versioned(&main)?;
        let theirs: InkFile = read_versioned(file)?;
        ours.validate()?;
        theirs.validate()?;
        // Multiset union preserves deliberately repeated marks.
        let mut counts = std::collections::HashMap::new();
        for stroke in &ours.strokes {
            *counts.entry(serde_json::to_vec(stroke)?).or_insert(0usize) += 1;
        }
        for stroke in theirs.strokes {
            let n = counts.entry(serde_json::to_vec(&stroke)?).or_default();
            if *n > 0 {
                *n -= 1;
            } else {
                ours.strokes.push(stroke);
            }
        }
        serde_json::to_vec_pretty(&ours)?
    };
    let archive = page.join(".resolved").join(nonce());
    fsio::write_bytes_atomic(&archive.join("original.json"), &before)?;
    fsio::write_bytes_atomic(&archive.join("incoming.json"), &incoming)?;
    if fs::read(&main)? != before || fs::read(file)? != incoming {
        return Err(StoreError::Invalid(
            "Files changed during review. Retry the merge".into(),
        ));
    }
    fsio::write_bytes_atomic(&main, &result)?;
    if fs::read(file)? == incoming {
        fs::remove_file(file)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Stroke, StrokeTool};
    #[test]
    fn incoming_changes_are_saved_and_mergeable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = PageDir::new(tmp.path());
        dir.save_page(&PageFile::new_free()).unwrap();
        let make = |x| Stroke {
            text: None,
            tool: StrokeTool::Pen,
            colour: [0.; 4],
            width: 1.,
            points: vec![[x, 1., 0.5, 0.]],
        };
        let mut prior = InkFile::empty();
        prior.strokes.push(make(1.));
        let mut remote = prior.clone();
        remote.strokes.extend([make(2.), make(2.)]);
        dir.save_free_ink(&remote).unwrap();
        let mut local = prior.clone();
        local.strokes.push(make(3.));
        dir.checked_ink(None, Some(&prior), &local).unwrap();
        let conflicts = crate::library::Library::new(tmp.path()).find_conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(dir.load_free_ink().unwrap(), local);
        merge(&conflicts[0]).unwrap();
        assert_eq!(
            dir.load_free_ink().unwrap().strokes,
            [make(1.), make(3.), make(2.), make(2.)]
        );
        assert!(tmp.path().join(".resolved").is_dir());
        assert!(!conflicts[0].exists());
    }
    #[test]
    fn unknown_and_incompatible_files_are_left_alone() {
        assert!(target(Path::new("a/section.sync-conflict-x.json")).is_none());
        let tmp = tempfile::tempdir().unwrap();
        let dir = PageDir::new(tmp.path());
        dir.save_page(&PageFile::new_free()).unwrap();
        let file = tmp.path().join("page.sync-conflict-x.json");
        fs::write(&file, r#"{"schema":900}"#).unwrap();
        assert!(merge(&file).is_err());
        assert!(file.exists());
        assert_eq!(dir.load_page().unwrap(), PageFile::new_free());
    }
}

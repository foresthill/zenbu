//! Reading directories. Only metadata is read, never file contents.

use crate::index::{Index, Meta};
use rayon::prelude::*;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub struct Excludes {
    paths: Vec<PathBuf>,
    names: Vec<String>,
}

impl Excludes {
    /// `/a/b` excludes that path; `node_modules` excludes every directory of that name.
    pub fn new(list: &[String]) -> Self {
        let (paths, names): (Vec<_>, Vec<_>) = list.iter().filter(|s| !s.is_empty()).cloned().partition(|s| s.starts_with('/'));
        Excludes { paths: paths.into_iter().map(PathBuf::from).collect(), names }
    }

    /// Is this entry itself excluded (its ancestors are assumed not to be)?
    fn entry(&self, path: &Path, name: &str) -> bool {
        self.names.iter().any(|n| n == name) || self.paths.iter().any(|p| p == path)
    }

    pub fn covers(&self, path: &Path, root: &Path) -> bool {
        self.paths.iter().any(|p| path.starts_with(p))
            || path
                .strip_prefix(root)
                .is_ok_and(|r| r.iter().any(|c| self.names.iter().any(|n| c.to_str() == Some(n))))
    }
}

pub fn meta(path: &Path) -> io::Result<Meta> {
    path.symlink_metadata().map(|m| Meta { dir: m.is_dir(), size: m.len(), mtime: m.mtime() })
}

pub fn list_names(dir: &Path, ex: &Excludes) -> io::Result<Vec<String>> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if !ex.entry(&e.path(), &name) {
            out.push(name);
        }
    }
    Ok(out)
}

fn list(dir: &Path, ex: &Excludes) -> io::Result<Vec<(String, Meta)>> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir)? {
        // One bad entry must not hide its siblings.
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if ex.entry(&e.path(), &name) {
            continue;
        }
        // lstat: symlinks are listed, never followed, so there are no cycles.
        if let Ok(m) = e.metadata() {
            out.push((name, Meta { dir: m.is_dir(), size: m.len(), mtime: m.mtime() }));
        }
    }
    Ok(out)
}

pub struct Progress {
    pub seen: AtomicUsize,
    pub cancel: AtomicBool,
}

/// Scans `roots` breadth-first. Directories we may not read stay in the index,
/// without children. Fails only if a root itself is unreadable.
pub fn scan(roots: &[PathBuf], ex: &Excludes, pool: &rayon::ThreadPool, progress: &Progress) -> io::Result<Index> {
    let mut ix = Index::new();
    let mut frontier: Vec<(u32, PathBuf)> = vec![];
    for r in roots {
        std::fs::read_dir(r)?;
        let id = ix.add_root(&r.to_string_lossy())?;
        ix.update(id, meta(r)?);
        frontier.push((id, r.clone()));
    }
    while !frontier.is_empty() {
        let mut next = vec![];
        for batch in frontier.chunks(2048) {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "scan cancelled"));
            }
            let lists: Vec<_> = pool.install(|| batch.par_iter().map(|(_, p)| list(p, ex).unwrap_or_default()).collect());
            for ((id, path), entries) in batch.iter().zip(lists) {
                progress.seen.fetch_add(entries.len(), Ordering::Relaxed);
                for (name, m) in entries {
                    let child = ix.insert(*id, &name, m)?;
                    if m.dir {
                        next.push((child, path.join(&name)));
                    }
                }
            }
        }
        frontier = next;
    }
    Ok(ix)
}

/// Listing an evicted iCloud folder or reading its metadata would normally
/// download it. An indexer must never cause that.
pub fn never_download_cloud_files() {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn setiopolicy_np(iotype: libc::c_int, scope: libc::c_int, policy: libc::c_int) -> libc::c_int;
        }
        const VFS_MATERIALIZE_DATALESS_FILES: libc::c_int = 3;
        const SCOPE_PROCESS: libc::c_int = 0;
        const MATERIALIZE_OFF: libc::c_int = 1;
        // SAFETY: plain libc call without pointers.
        if unsafe { setiopolicy_np(VFS_MATERIALIZE_DATALESS_FILES, SCOPE_PROCESS, MATERIALIZE_OFF) } != 0 {
            eprintln!("zenbu: setiopolicy_np failed: {}", io::Error::last_os_error());
        }
    }
}

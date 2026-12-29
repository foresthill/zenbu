//! In-memory index: struct-of-arrays plus two string arenas.
//!
//! Invariant: a parent's id is always smaller than its children's ids. Search
//! relies on this to propagate path matches in one forward pass.

use crate::fold::fold_into;
use std::io::{self, Read, Write};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

pub const NONE: u32 = u32::MAX;
pub const DIR: u8 = 1;
pub const DEAD: u8 = 2;
/// Inside a place people rarely search on purpose; ranked last, never hidden.
pub const NOISE: u8 = 4;

const MAGIC: &[u8; 8] = b"ZENBU\x00\x00\x01";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    pub dir: bool,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub mtime: i64,
}

pub struct Index {
    names: Vec<u8>,
    name_off: Vec<u32>,
    /// Folded names, each terminated by NUL, so one substring scan covers all of them.
    pub(crate) folded: Vec<u8>,
    pub(crate) fold_off: Vec<u32>,
    pub(crate) parent: Vec<u32>,
    first_child: Vec<u32>,
    next_sibling: Vec<u32>,
    pub(crate) size: Vec<u64>,
    pub(crate) mtime: Vec<i64>,
    pub(crate) flags: Vec<u8>,
    dead: usize,
}

impl Default for Index {
    fn default() -> Self {
        Self::new()
    }
}

impl Index {
    pub fn new() -> Self {
        Index {
            names: vec![],
            name_off: vec![0],
            folded: vec![],
            fold_off: vec![0],
            parent: vec![],
            first_child: vec![],
            next_sibling: vec![],
            size: vec![],
            mtime: vec![],
            flags: vec![],
            dead: 0,
        }
    }

    /// Slots, including deleted ones.
    pub fn slots(&self) -> usize {
        self.parent.len()
    }

    pub fn len(&self) -> usize {
        self.slots() - self.dead
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn memory_bytes(&self) -> usize {
        self.names.capacity()
            + self.folded.capacity()
            + 4 * (self.name_off.capacity()
                + self.fold_off.capacity()
                + self.parent.capacity()
                + self.first_child.capacity()
                + self.next_sibling.capacity())
            + 8 * (self.size.capacity() + self.mtime.capacity())
            + self.flags.capacity()
    }

    pub fn name(&self, id: u32) -> &str {
        let i = id as usize;
        let b = &self.names[self.name_off[i] as usize..self.name_off[i + 1] as usize];
        std::str::from_utf8(b).unwrap_or("")
    }

    pub(crate) fn folded_name(&self, id: u32) -> &[u8] {
        let i = id as usize;
        &self.folded[self.fold_off[i] as usize..self.fold_off[i + 1] as usize - 1]
    }

    pub fn meta(&self, id: u32) -> Meta {
        let i = id as usize;
        Meta { dir: self.flags[i] & DIR != 0, size: self.size[i], mtime: self.mtime[i] }
    }

    pub fn is_dir(&self, id: u32) -> bool {
        self.flags[id as usize] & DIR != 0
    }

    /// Adds a root whose name is an absolute path.
    pub fn add_root(&mut self, path: &str) -> io::Result<u32> {
        self.push(NONE, path, Meta { dir: true, size: 0, mtime: 0 }, 0)
    }

    pub fn insert(&mut self, parent: u32, name: &str, meta: Meta) -> io::Result<u32> {
        let noise = self.flags[parent as usize] & NOISE != 0 || is_noise(self.name(parent), name);
        let id = self.push(parent, name, meta, if noise { NOISE } else { 0 })?;
        self.next_sibling[id as usize] = self.first_child[parent as usize];
        self.first_child[parent as usize] = id;
        Ok(id)
    }

    fn push(&mut self, parent: u32, name: &str, m: Meta, extra: u8) -> io::Result<u32> {
        // Offsets are u32. Folding grows a name by at most 18x (U+FDFA), so this is ample.
        let limit = u32::MAX as usize - 64 * 1024;
        if self.names.len() > limit || self.folded.len() > limit || self.slots() > limit {
            return Err(io::Error::other("index is full (4 GiB of names)"));
        }
        let id = self.slots() as u32;
        self.names.extend_from_slice(name.as_bytes());
        self.name_off.push(self.names.len() as u32);
        let mut f = String::new();
        fold_into(name, &mut f);
        self.folded.extend(f.bytes().filter(|b| *b != 0));
        self.folded.push(0);
        self.fold_off.push(self.folded.len() as u32);
        self.parent.push(parent);
        self.first_child.push(NONE);
        self.next_sibling.push(NONE);
        self.size.push(if m.dir { 0 } else { m.size });
        self.mtime.push(m.mtime);
        self.flags.push(extra | if m.dir { DIR } else { 0 });
        Ok(id)
    }

    pub fn update(&mut self, id: u32, m: Meta) {
        self.size[id as usize] = if m.dir { 0 } else { m.size };
        self.mtime[id as usize] = m.mtime;
    }

    /// Removes an entry and everything below it.
    pub fn remove(&mut self, id: u32) {
        let p = self.parent[id as usize];
        if p != NONE {
            let next = self.next_sibling[id as usize];
            if self.first_child[p as usize] == id {
                self.first_child[p as usize] = next;
            } else {
                let mut c = self.first_child[p as usize];
                while c != NONE {
                    if self.next_sibling[c as usize] == id {
                        self.next_sibling[c as usize] = next;
                        break;
                    }
                    c = self.next_sibling[c as usize];
                }
            }
        }
        let mut stack = vec![id];
        while let Some(i) = stack.pop() {
            if self.flags[i as usize] & DEAD == 0 {
                self.flags[i as usize] |= DEAD;
                self.dead += 1;
            }
            stack.extend(self.children(i));
        }
    }

    pub fn children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let mut c = self.first_child[id as usize];
        std::iter::from_fn(move || {
            (c != NONE).then(|| {
                let r = c;
                c = self.next_sibling[c as usize];
                r
            })
        })
    }

    fn find_child(&self, dir: u32, name: &str) -> Option<u32> {
        // File events may spell a name in another normal form than readdir did.
        self.children(dir).find(|c| self.name(*c) == name).or_else(|| {
            (!name.is_ascii())
                .then(|| self.children(dir).find(|c| self.name(*c).nfc().eq(name.nfc())))
                .flatten()
        })
    }

    pub fn roots(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.slots() as u32)
            .filter(|i| self.parent[*i as usize] == NONE && self.flags[*i as usize] & DEAD == 0)
    }

    pub fn lookup(&self, path: &Path) -> Option<u32> {
        self.roots().find_map(|r| {
            let rest = path.strip_prefix(self.name(r)).ok()?;
            rest.components().try_fold(r, |dir, c| self.find_child(dir, &c.as_os_str().to_string_lossy()))
        })
    }

    pub fn path(&self, id: u32) -> String {
        let mut parts = vec![];
        let mut i = id;
        while i != NONE {
            parts.push(self.name(i));
            i = self.parent[i as usize];
        }
        join(parts.into_iter().rev())
    }

    pub(crate) fn folded_path(&self, id: u32) -> Vec<u8> {
        let mut parts = vec![];
        let mut i = id;
        while i != NONE {
            parts.push(self.folded_name(i));
            i = self.parent[i as usize];
        }
        let mut out = vec![];
        for p in parts.into_iter().rev() {
            if !out.is_empty() && out.last() != Some(&b'/') {
                out.push(b'/');
            }
            out.extend_from_slice(p);
        }
        out
    }

    /// Copies everything below root 0 of `sub` under `dir`.
    pub fn graft(&mut self, dir: u32, sub: &Index) -> io::Result<()> {
        let mut map = vec![NONE; sub.slots()];
        map[0] = dir;
        for id in 1..sub.slots() as u32 {
            let p = map[sub.parent[id as usize] as usize];
            map[id as usize] = self.insert(p, sub.name(id), sub.meta(id))?;
        }
        Ok(())
    }

    /// Reclaims deleted slots once they are a sizeable share of the index.
    pub fn compact_if_needed(&mut self) -> io::Result<()> {
        if self.dead > 50_000 && self.dead * 4 > self.slots() {
            *self = self.compacted()?;
        }
        Ok(())
    }

    fn compacted(&self) -> io::Result<Index> {
        let mut out = Index::new();
        let mut map = vec![NONE; self.slots()];
        for id in 0..self.slots() as u32 {
            if self.flags[id as usize] & DEAD != 0 {
                continue;
            }
            let p = self.parent[id as usize];
            map[id as usize] = if p == NONE {
                let r = out.add_root(self.name(id))?;
                out.update(r, self.meta(id));
                r
            } else {
                out.insert(map[p as usize], self.name(id), self.meta(id))?
            };
        }
        Ok(out)
    }

    /// Writes atomically; the file is readable by the owner only.
    pub fn save(&self, file: &Path) -> io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = file.with_extension("tmp");
        let _ = std::fs::remove_file(&tmp);
        let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        let mut w = CrcWriter { inner: io::BufWriter::with_capacity(1 << 20, f), crc: crc32fast::Hasher::new() };
        w.write_all(MAGIC)?;
        for n in [self.slots(), self.names.len(), self.folded.len()] {
            w.write_all(&(n as u64).to_le_bytes())?;
        }
        w.write_all(&self.names)?;
        w.write_all(&self.folded)?;
        w.write_all(&self.flags)?;
        for v in [&self.name_off, &self.fold_off, &self.parent] {
            for x in v {
                w.write_all(&x.to_le_bytes())?;
            }
        }
        for x in &self.size {
            w.write_all(&x.to_le_bytes())?;
        }
        for x in &self.mtime {
            w.write_all(&x.to_le_bytes())?;
        }
        let crc = w.crc.clone().finalize();
        w.inner.write_all(&crc.to_le_bytes())?;
        w.inner.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(&tmp, file)
    }

    /// Reads a snapshot. Every offset is validated, so a damaged file is an
    /// error (and the caller rescans), never a panic later on.
    pub fn load(file: &Path) -> io::Result<Index> {
        let mut data = vec![];
        std::fs::File::open(file)?.read_to_end(&mut data)?;
        Self::parse(&data).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "damaged index file"))
    }

    fn parse(data: &[u8]) -> Option<Index> {
        let (body, crc) = data.split_at_checked(data.len().checked_sub(4)?)?;
        if crc32fast::hash(body).to_le_bytes() != crc {
            return None;
        }
        let mut rest = body.strip_prefix(MAGIC)?;
        let mut take = |n: usize| -> Option<&[u8]> {
            let (a, b) = rest.split_at_checked(n)?;
            rest = b;
            Some(a)
        };
        let mut len = || -> Option<usize> { u64::from_le_bytes(take(8)?.try_into().ok()?).try_into().ok() };
        let (n, names_len, folded_len) = (len()?, len()?, len()?);
        if n >= NONE as usize {
            return None;
        }
        let names = take(names_len)?.to_vec();
        let folded = take(folded_len)?.to_vec();
        let flags = take(n)?.to_vec();
        let u32s = |b: &[u8]| -> Vec<u32> {
            b.as_chunks().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
        };
        let name_off = u32s(take((n + 1) * 4)?);
        let fold_off = u32s(take((n + 1) * 4)?);
        let parent = u32s(take(n * 4)?);
        let u64s = |b: &[u8]| -> Vec<u64> {
            b.as_chunks().0.iter().map(|c| u64::from_le_bytes(*c)).collect()
        };
        let size = u64s(take(n * 8)?);
        let mtime = u64s(take(n * 8)?).into_iter().map(|x| x as i64).collect();
        if !rest.is_empty() {
            return None;
        }

        let names_str = std::str::from_utf8(&names).ok()?;
        let ok = name_off[0] == 0
            && fold_off[0] == 0
            && name_off[n] as usize == names.len()
            && fold_off[n] as usize == folded.len()
            && name_off.windows(2).all(|w| w[0] <= w[1])
            && name_off.iter().all(|o| names_str.is_char_boundary(*o as usize))
            && fold_off.windows(2).all(|w| w[0] < w[1] && folded.get(w[1] as usize - 1) == Some(&0))
            && parent.iter().enumerate().all(|(i, p)| *p == NONE || (*p as usize) < i);
        if !ok {
            return None;
        }

        let mut first_child = vec![NONE; n];
        let mut next_sibling = vec![NONE; n];
        let mut dead = 0;
        for i in 0..n {
            if flags[i] & DEAD != 0 {
                dead += 1;
            } else if parent[i] != NONE {
                let p = parent[i] as usize;
                next_sibling[i] = first_child[p];
                first_child[p] = i as u32;
            }
        }
        Some(Index { names, name_off, folded, fold_off, parent, first_child, next_sibling, size, mtime, flags, dead })
    }
}

struct CrcWriter<W> {
    inner: W,
    crc: crc32fast::Hasher,
}

impl<W: Write> Write for CrcWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.crc.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn join<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for p in parts {
        if !out.is_empty() && !out.ends_with('/') {
            out.push('/');
        }
        out.push_str(p);
    }
    out
}

fn is_noise(parent: &str, name: &str) -> bool {
    name.starts_with('.')
        || matches!(name, "Library" | "node_modules" | "__pycache__" | "DerivedData")
        || (parent == "/" && !matches!(name, "Users" | "Applications" | "Volumes" | "home"))
        || [".app", ".framework", ".bundle", ".photoslibrary", ".xcodeproj"].iter().any(|e| parent.ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Index {
        let f = Meta { dir: false, size: 5, mtime: 7 };
        let d = Meta { dir: true, size: 0, mtime: 1 };
        let mut ix = Index::new();
        let r = ix.add_root("/").unwrap();
        let a = ix.insert(r, "Users", d).unwrap();
        let b = ix.insert(a, "見積", d).unwrap();
        ix.insert(b, "か\u{3099}.pdf", f).unwrap();
        ix.insert(a, "x.txt", f).unwrap();
        ix
    }

    #[test]
    fn paths_and_lookup() {
        let ix = sample();
        assert_eq!(ix.path(2), "/Users/見積");
        // Looked up in NFC although stored in NFD.
        assert_eq!(ix.lookup(Path::new("/Users/見積/が.pdf")), Some(3));
        assert_eq!(ix.lookup(Path::new("/")), Some(0));
        assert_eq!(ix.lookup(Path::new("/nope")), None);
    }

    #[test]
    fn remove_and_compact() {
        let mut ix = sample();
        ix.remove(2);
        assert_eq!(ix.len(), 3);
        assert_eq!(ix.lookup(Path::new("/Users/見積")), None);
        let c = ix.compacted().unwrap();
        assert_eq!((c.slots(), c.len()), (3, 3));
        assert!(c.lookup(Path::new("/Users/x.txt")).is_some());
    }

    #[test]
    fn snapshot_roundtrip_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("i.bin");
        let mut ix = sample();
        ix.remove(4);
        ix.save(&file).unwrap();
        let back = Index::load(&file).unwrap();
        assert_eq!(back.len(), ix.len());
        assert_eq!(back.path(3), ix.path(3));
        assert_eq!(back.meta(3), ix.meta(3));

        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

        let good = std::fs::read(&file).unwrap();
        for cut in 0..good.len() {
            assert!(Index::parse(&good[..cut]).is_none());
        }
        // Flip each byte and fix up the checksum: must be rejected or safe to use.
        for i in 0..good.len() - 4 {
            let mut bad = good.clone();
            bad[i] ^= 0xff;
            let n = bad.len() - 4;
            let crc = crc32fast::hash(&bad[..n]).to_le_bytes();
            bad[n..].copy_from_slice(&crc);
            if let Some(ix) = Index::parse(&bad) {
                for id in 0..ix.slots() as u32 {
                    let _ = (ix.path(id), ix.folded_path(id), ix.children(id).count());
                }
            }
        }
    }
}

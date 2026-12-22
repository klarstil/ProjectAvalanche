//! File-backed buffers for tvOS's ~2 GiB dirty-memory (Jetsam) cap.
//!
//! tvOS kills a process by dirty `phys_footprint` (anonymous + compressed + IOKit), while clean file-backed pages can
//! be evicted from the unified buffer cache and do not count against the limit. On tvOS, [`MappedFile`] maps immutable
//! files read-only (`MAP_SHARED`) and [`PagedBytes`] backs mutable buffers with an unlinked `MAP_SHARED` temporary file
//! so their modified pages stay file-backed. On every other target both fall back to an owned `Vec<u8>`, keeping
//! desktop behavior and types unchanged.

use std::io;
use std::ops::{Deref, DerefMut};
use std::path::Path;

/// A read-only view of a file's bytes (`mmap` on tvOS, a `Vec<u8>` read elsewhere).
pub struct MappedFile {
    #[cfg(target_os = "tvos")]
    map: Option<memmap2::Mmap>,
    /// The backing when no mapping exists (always on other targets; also an in-memory constructor).
    bytes: Vec<u8>,
}

impl MappedFile {
    /// Opens `path`; an empty file maps to an empty slice.
    pub fn open(path: &Path) -> io::Result<Self> {
        #[cfg(target_os = "tvos")]
        {
            let file = std::fs::File::open(path)?;
            let map = if file.metadata()?.len() == 0 {
                None
            } else {
                // SAFETY: `path` is read-only for the duration of the map's life (game data and caches are immutable
                // hits), and the mapping is never written through.
                Some(unsafe { memmap2::Mmap::map(&file)? })
            };
            Ok(MappedFile { map, bytes: Vec::new() })
        }
        #[cfg(not(target_os = "tvos"))]
        {
            Ok(MappedFile { bytes: std::fs::read(path)? })
        }
    }

    /// An in-memory view (tests and synthetic fixtures).
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        #[cfg(target_os = "tvos")]
        {
            MappedFile { map: None, bytes }
        }
        #[cfg(not(target_os = "tvos"))]
        {
            MappedFile { bytes }
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        self
    }
}

impl Deref for MappedFile {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        #[cfg(target_os = "tvos")]
        {
            self.map.as_deref().unwrap_or(&self.bytes)
        }
        #[cfg(not(target_os = "tvos"))]
        {
            &self.bytes
        }
    }
}

/// A mutable byte buffer: an unlinked `MAP_SHARED` temporary file on tvOS (reclaimable file-backed pages), a plain
/// `Vec<u8>` elsewhere.
pub struct PagedBytes {
    #[cfg(target_os = "tvos")]
    map: Option<memmap2::MmapMut>,
    /// The backing when no mapping exists (always on other targets; the fallback if mapping fails on tvOS).
    owned: Vec<u8>,
}

#[cfg(target_os = "tvos")]
fn map_shared_zeroed(len: usize) -> io::Result<Option<memmap2::MmapMut>> {
    use std::fs::OpenOptions;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if len == 0 {
        return Ok(None);
    }
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let file = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("avalanche-paged-{pid}-{n}.bin"));
        match OpenOptions::new().read(true).write(true).create_new(true).open(&path) {
            Ok(file) => {
                // The file is unlinked at once: the mapping stays valid, the name cannot leak or collide.
                let _ = std::fs::remove_file(&path);
                break file;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    file.set_len(len as u64)?;
    // SAFETY: the temporary file is owned by this process, already unlinked, and sized by `set_len`; no other
    // reference to the file exists.
    let map = unsafe { memmap2::MmapOptions::new().len(len).map_mut(&file)? };
    Ok(Some(map))
}

impl PagedBytes {
    /// A zeroed buffer of `len` bytes; mapping failure falls back to a plain `Vec<u8>`.
    pub fn zeroed(len: usize) -> Self {
        #[cfg(target_os = "tvos")]
        {
            match map_shared_zeroed(len) {
                Ok(Some(map)) => PagedBytes { map: Some(map), owned: Vec::new() },
                _ => PagedBytes { map: None, owned: vec![0; len] },
            }
        }
        #[cfg(not(target_os = "tvos"))]
        {
            PagedBytes { owned: vec![0; len] }
        }
    }

    /// A copy of `bytes` in a new buffer.
    pub fn from_slice(bytes: &[u8]) -> Self {
        let mut out = Self::zeroed(bytes.len());
        out.copy_from_slice(bytes);
        out
    }

    /// Takes an owned `Vec`'s bytes into a file-backed buffer (tvOS) or keeps the `Vec` (elsewhere).
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        #[cfg(target_os = "tvos")]
        {
            if bytes.is_empty() {
                return PagedBytes { map: None, owned: bytes };
            }
            match map_shared_zeroed(bytes.len()) {
                Ok(Some(mut map)) => {
                    map.copy_from_slice(&bytes);
                    PagedBytes { map: Some(map), owned: Vec::new() }
                }
                _ => PagedBytes { map: None, owned: bytes },
            }
        }
        #[cfg(not(target_os = "tvos"))]
        {
            PagedBytes { owned: bytes }
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        self
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        self
    }
}

impl Deref for PagedBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        #[cfg(target_os = "tvos")]
        {
            self.map.as_deref().unwrap_or(&self.owned)
        }
        #[cfg(not(target_os = "tvos"))]
        {
            &self.owned
        }
    }
}

impl DerefMut for PagedBytes {
    fn deref_mut(&mut self) -> &mut [u8] {
        #[cfg(target_os = "tvos")]
        {
            match &mut self.map {
                Some(map) => &mut map[..],
                None => &mut self.owned,
            }
        }
        #[cfg(not(target_os = "tvos"))]
        {
            &mut self.owned
        }
    }
}

impl Clone for PagedBytes {
    fn clone(&self) -> Self {
        Self::from_slice(self)
    }
}

impl From<Vec<u8>> for PagedBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self::from_vec(bytes)
    }
}

impl PartialEq<Vec<u8>> for PagedBytes {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<const N: usize> PartialEq<[u8; N]> for PagedBytes {
    fn eq(&self, other: &[u8; N]) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl std::fmt::Debug for PagedBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PagedBytes").field("len", &self.len()).finish()
    }
}

/// A mutable `f32` buffer: an unlinked `MAP_SHARED` temporary file on tvOS (for large decoded sample caches), a plain
/// `Vec<f32>` elsewhere.
pub struct PagedFloats {
    #[cfg(target_os = "tvos")]
    map: Option<memmap2::MmapMut>,
    #[cfg(not(target_os = "tvos"))]
    values: Vec<f32>,
}

impl PagedFloats {
    /// A zeroed buffer of `len` samples.
    pub fn zeroed(len: usize) -> io::Result<Self> {
        #[cfg(target_os = "tvos")]
        {
            Ok(PagedFloats { map: map_shared_zeroed(len.checked_mul(4).ok_or(io::ErrorKind::InvalidInput)?)? })
        }
        #[cfg(not(target_os = "tvos"))]
        {
            Ok(PagedFloats { values: vec![0.0; len] })
        }
    }

    /// Takes an owned `Vec<f32>` into a file-backed buffer (tvOS) or keeps the `Vec` (elsewhere).
    pub fn from_vec(values: Vec<f32>) -> io::Result<Self> {
        #[cfg(target_os = "tvos")]
        {
            if values.is_empty() {
                return Ok(PagedFloats { map: None });
            }
            let mut map = map_shared_zeroed(values.len() * 4)?.expect("a non-empty sample buffer");
            // SAFETY: the mapping is 4-byte aligned (page-aligned), sized `values.len() * 4` and exclusively owned;
            // `f32` has no invalid bit patterns.
            let dst = unsafe { std::slice::from_raw_parts_mut(map.as_mut_ptr().cast::<f32>(), values.len()) };
            dst.copy_from_slice(&values);
            Ok(PagedFloats { map: Some(map) })
        }
        #[cfg(not(target_os = "tvos"))]
        {
            Ok(PagedFloats { values })
        }
    }

    pub fn as_slice(&self) -> &[f32] {
        self
    }

    pub fn as_mut_slice(&mut self) -> &mut [f32] {
        self
    }
}

impl Deref for PagedFloats {
    type Target = [f32];

    fn deref(&self) -> &[f32] {
        #[cfg(target_os = "tvos")]
        {
            match &self.map {
                // SAFETY: see `from_vec`: page-aligned, `len * 4` bytes, exclusively owned, valid for `len` samples.
                Some(map) => unsafe { std::slice::from_raw_parts(map.as_ptr().cast::<f32>(), map.len() / 4) },
                None => &[],
            }
        }
        #[cfg(not(target_os = "tvos"))]
        {
            &self.values
        }
    }
}

impl DerefMut for PagedFloats {
    fn deref_mut(&mut self) -> &mut [f32] {
        #[cfg(target_os = "tvos")]
        {
            match &mut self.map {
                // SAFETY: as in `deref`, with exclusive access to the mapping.
                Some(map) => unsafe { std::slice::from_raw_parts_mut(map.as_mut_ptr().cast::<f32>(), map.len() / 4) },
                None => &mut [],
            }
        }
        #[cfg(not(target_os = "tvos"))]
        {
            &mut self.values
        }
    }
}

impl From<Vec<f32>> for PagedFloats {
    fn from(values: Vec<f32>) -> Self {
        Self::from_vec(values).expect("arming a file-backed sample buffer")
    }
}

impl std::fmt::Debug for PagedFloats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PagedFloats").field("len", &self.len()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_file_reads_the_whole_file_and_empty_files_are_empty() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("ssx-mapped-test-{}.bin", std::process::id()));
        std::fs::write(&path, b"hello mapped").unwrap();
        assert_eq!(&*MappedFile::open(&path).unwrap(), b"hello mapped");
        std::fs::write(&path, b"").unwrap();
        assert_eq!(&*MappedFile::open(&path).unwrap(), b"");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn paged_bytes_round_trip_and_grow_like_a_buffer() {
        let mut b = PagedBytes::zeroed(8);
        assert_eq!(b.len(), 8);
        assert_eq!(&b[..], &[0u8; 8]);
        b.copy_from_slice(b"abcdefgh");
        assert_eq!(&b[..], b"abcdefgh");
        b[2] = b'X';
        assert_eq!(b.as_slice(), b"abXdefgh");
        assert_eq!(b, b"abXdefgh".to_vec());
        let c = PagedBytes::from_vec(b"v".to_vec());
        assert_eq!(c.as_slice(), b"v");
        let d = PagedBytes::from_slice(b"s");
        assert_eq!(d.clone().as_slice(), d.as_slice());
    }

    #[test]
    fn paged_floats_round_trip() {
        let mut f = PagedFloats::from_vec(vec![1.0, 2.5, -3.0]).unwrap();
        assert_eq!(f.as_slice(), &[1.0, 2.5, -3.0]);
        f[1] = 4.0;
        assert_eq!(&f[..], &[1.0, 4.0, -3.0]);
        let z = PagedFloats::zeroed(2).unwrap();
        assert_eq!(z.as_slice(), &[0.0, 0.0]);
    }
}

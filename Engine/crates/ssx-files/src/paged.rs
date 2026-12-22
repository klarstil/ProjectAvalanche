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
    #[cfg(not(target_os = "tvos"))]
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
            Ok(MappedFile { map })
        }
        #[cfg(not(target_os = "tvos"))]
        {
            Ok(MappedFile { bytes: std::fs::read(path)? })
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
            self.map.as_deref().unwrap_or(&[])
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
    #[cfg(not(target_os = "tvos"))]
    bytes: Vec<u8>,
}

impl PagedBytes {
    /// A zeroed buffer of `len` bytes.
    pub fn zeroed(len: usize) -> io::Result<Self> {
        #[cfg(target_os = "tvos")]
        {
            use std::fs::OpenOptions;
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            if len == 0 {
                return Ok(PagedBytes { map: None });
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
            Ok(PagedBytes { map: Some(map) })
        }
        #[cfg(not(target_os = "tvos"))]
        {
            Ok(PagedBytes { bytes: vec![0; len] })
        }
    }

    /// A copy of `bytes` in a new buffer.
    pub fn from_slice(bytes: &[u8]) -> io::Result<Self> {
        let mut out = Self::zeroed(bytes.len())?;
        out.copy_from_slice(bytes);
        Ok(out)
    }

    /// Takes an owned `Vec`'s bytes into a file-backed buffer (tvOS) or keeps the `Vec` (elsewhere).
    pub fn from_vec(bytes: Vec<u8>) -> io::Result<Self> {
        #[cfg(target_os = "tvos")]
        {
            Self::from_slice(&bytes)
        }
        #[cfg(not(target_os = "tvos"))]
        {
            Ok(PagedBytes { bytes })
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
            self.map.as_deref().unwrap_or(&[])
        }
        #[cfg(not(target_os = "tvos"))]
        {
            &self.bytes
        }
    }
}

impl DerefMut for PagedBytes {
    fn deref_mut(&mut self) -> &mut [u8] {
        #[cfg(target_os = "tvos")]
        {
            self.map.as_deref_mut().unwrap_or(&mut [])
        }
        #[cfg(not(target_os = "tvos"))]
        {
            &mut self.bytes
        }
    }
}

impl Clone for PagedBytes {
    fn clone(&self) -> Self {
        Self::from_slice(self).expect("arming a file-backed buffer")
    }
}

impl std::fmt::Debug for PagedBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PagedBytes").field("len", &self.len()).finish()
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
        let mut b = PagedBytes::zeroed(8).unwrap();
        assert_eq!(b.len(), 8);
        assert_eq!(&b[..], &[0u8; 8]);
        b.copy_from_slice(b"abcdefgh");
        assert_eq!(&b[..], b"abcdefgh");
        b[2] = b'X';
        assert_eq!(b.as_slice(), b"abXdefgh");
        let c = PagedBytes::from_vec(b"v".to_vec()).unwrap();
        assert_eq!(c.as_slice(), b"v");
        let d = PagedBytes::from_slice(b"s").unwrap();
        assert_eq!(d.clone().as_slice(), d.as_slice());
    }
}

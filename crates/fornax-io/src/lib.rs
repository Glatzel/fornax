//! Shared byte-order and read-only byte-source primitives for Fornax.

use std::fmt;
use std::fs::{self, File};
use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

#[cfg(feature = "mmap")]
use memmap2::Mmap;

/// Byte order used by binary containers and direct sample storage.
///
/// # Examples
///
/// ```
/// use fornax_io::ByteOrder;
///
/// assert_ne!(ByteOrder::Little, ByteOrder::Big);
/// ```
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ByteOrder {
    /// Least-significant byte first.
    Little,
    /// Most-significant byte first.
    Big,
}

/// Owned or memory-mapped read-only backing storage for binary inputs.
///
/// # Examples
///
/// ```
/// use fornax_io::ByteSource;
///
/// let source = ByteSource::from_vec(vec![1, 2, 3, 4]);
/// assert_eq!(source.as_slice(), &[1, 2, 3, 4]);
/// assert!(!source.is_mapped());
/// ```
#[derive(Clone)]
pub enum ByteSource {
    /// Heap-owned reference-counted byte slice.
    Owned(Arc<[u8]>),
    /// Read-only memory-mapped file.
    #[cfg(feature = "mmap")]
    Mapped(Arc<Mmap>),
}

impl ByteSource {
    /// Opens a byte source from `path`, preferring a read-only memory map when
    /// the `mmap` feature is enabled.
    ///
    /// # Errors
    ///
    /// Returns the file-open or fallback read error.
    pub fn from_path(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref();
        #[cfg(feature = "mmap")]
        {
            let file = File::open(path)?;
            // The mapping is read-only. Truncating the file while it is in use
            // can make later accesses fault, as with any memory map.
            if let Ok(mmap) = unsafe { Mmap::map(&file) } {
                return Ok(Self::from_mmap(mmap));
            }
        }
        let _ = File::open(path)?;
        fs::read(path).map(Self::from_vec)
    }

    /// Creates source storage from an owned vector without copying it.
    pub fn from_vec(bytes: Vec<u8>) -> Self { Self::Owned(Arc::from(bytes)) }

    /// Creates source storage from an arbitrary byte buffer convertible into
    /// `Arc<[u8]>`.
    pub fn from_bytes(bytes: impl Into<Arc<[u8]>>) -> Self { Self::Owned(bytes.into()) }

    /// Creates source storage from a read-only memory mapping.
    #[cfg(feature = "mmap")]
    pub fn from_mmap(mmap: Mmap) -> Self { Self::Mapped(Arc::new(mmap)) }

    /// Returns the underlying byte slice.
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            #[cfg(feature = "mmap")]
            Self::Mapped(mmap) => mmap,
        }
    }

    /// Returns `true` when backed by a memory mapping.
    pub const fn is_mapped(&self) -> bool {
        match self {
            Self::Owned(_) => false,
            #[cfg(feature = "mmap")]
            Self::Mapped(_) => true,
        }
    }
}

impl AsRef<[u8]> for ByteSource {
    fn as_ref(&self) -> &[u8] { self.as_slice() }
}

impl Deref for ByteSource {
    type Target = [u8];

    fn deref(&self) -> &Self::Target { self.as_slice() }
}

impl fmt::Debug for ByteSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ByteSource")
            .field("kind", &if self.is_mapped() { "mapped" } else { "owned" })
            .field("len", &self.len())
            .finish()
    }
}

#[cfg(all(test, unix, feature = "mmap"))]
mod source_tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::ByteSource;

    #[test]
    fn mapped_source_remains_readable_after_the_path_is_removed() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("fornax-io-map-{}-{unique}", std::process::id()));
        std::fs::write(&path, b"mapped source").unwrap();

        let source = ByteSource::from_path(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(&*source, b"mapped source");
    }
}

//! Coalesce complete page replacements within one caller-defined batch.
use std::collections::BTreeMap;
use std::io::{self, Seek, SeekFrom, Write};

/// Staged replacements are invisible until applied. Use only on an exclusively
/// owned, seekable, non-append destination. No implicit writes on drop.
/// A batch is not atomic. After an I/O error, retry against the same target.
/// Call File::sync_data or sync_all separately when durability is required.
#[must_use]
pub struct PageBatch<'a> {
    page_size: usize,
    capacity: usize,
    pages: BTreeMap<u64, &'a [u8]>,
}
impl<'a> PageBatch<'a> {
    /// Capacity is measured in distinct pages. Page data is borrowed.
    pub fn new(page_size: usize, capacity: usize) -> Self {
        assert!(page_size > 0 && capacity > 0);
        Self {
            page_size,
            capacity,
            pages: BTreeMap::new(),
        }
    }
    /// Replacing the same page twice retains just the latest contents.
    /// A full batch refuses new offsets without discarding existing entries.
    pub fn stage(&mut self, offset: u64, bytes: &'a [u8]) -> io::Result<()> {
        if bytes.len() != self.page_size
            || !offset.is_multiple_of(self.page_size as u64)
            || offset.checked_add(self.page_size as u64).is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a full aligned page",
            ));
        }
        if self.pages.len() >= self.capacity && !self.pages.contains_key(&offset) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "batch full"));
        }
        self.pages.insert(offset, bytes);
        Ok(())
    }
    /// Apply in offset order. Keeps staged data for retries and leaves the
    /// cursor immediately after the final page. Returns pages written.
    pub fn apply<W: Write + Seek>(&self, out: &mut W) -> io::Result<usize> {
        let mut next = None;
        for (&offset, bytes) in &self.pages {
            if next != Some(offset) {
                out.seek(SeekFrom::Start(offset))?;
            }
            out.write_all(bytes)?;
            next = Some(offset + self.page_size as u64);
        }
        Ok(self.pages.len())
    }

    /// Gather adjacent unique pages into caller-provided scratch space.
    /// Same retry and durability contract as apply. For direct I/O the caller
    /// must provide a suitably aligned scratch buffer and page size.
    pub fn apply_grouped<W: Write + Seek>(
        &self,
        out: &mut W,
        scratch: &mut [u8],
    ) -> io::Result<usize> {
        let capacity = scratch.len() / self.page_size;
        if capacity < 2 {
            return self.apply(out);
        }
        let mut pages = self.pages.iter().peekable();
        let mut next = None;
        while let Some((&offset, &page)) = pages.next() {
            if next != Some(offset) {
                out.seek(SeekFrom::Start(offset))?;
            }
            let mut end = offset + self.page_size as u64;
            let mut used = self.page_size;
            scratch[..used].copy_from_slice(page);
            while used / self.page_size < capacity {
                let Some((_, &data)) = pages.next_if(|(at, _)| **at == end) else {
                    break;
                };
                scratch[used..used + self.page_size].copy_from_slice(data);
                used += self.page_size;
                end += self.page_size as u64;
            }
            out.write_all(&scratch[..used])?;
            next = Some(end);
        }
        Ok(self.pages.len())
    }
}
#[test]
fn grouped_writes_preserve_gaps_and_retry() {
    use std::io::Cursor;
    let mut batch = PageBatch::new(4, 4);
    for (offset, bytes) in [
        (16, b"tail"),
        (0, b"init"),
        (8, b"part"),
        (4, b"more"),
        (0, b"next"),
    ] {
        batch.stage(offset, bytes).unwrap();
    }
    assert!(
        batch
            .apply_grouped(&mut Cursor::new(&mut [0u8; 6][..]), &mut [0; 16])
            .is_err()
    );
    for len in [0, 4, 8, 11, 12, 32] {
        let mut out = Cursor::new(vec![b'-'; 20]);
        assert_eq!(batch.apply_grouped(&mut out, &mut vec![0; len]).unwrap(), 4);
        assert_eq!(out.into_inner(), b"nextmorepart----tail");
    }
}
#[test]
fn batch_limits_and_replay() {
    use std::io::Cursor;
    let mut batch = PageBatch::new(4, 2);
    batch.stage(8, b"last").unwrap();
    batch.stage(0, b"init").unwrap();
    batch.stage(0, b"next").unwrap();
    assert_eq!(
        batch.stage(4, b"test").unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(batch.stage(1, b"test").is_err());
    assert!(batch.stage(0, b"x").is_err());
    assert!(batch.stage(u64::MAX - 3, b"data").is_err());
    assert!(batch.apply(&mut Cursor::new(&mut [0u8; 4][..])).is_err());
    let mut out = Cursor::new(vec![b'-'; 12]);
    assert_eq!(batch.apply(&mut out).unwrap(), 2);
    assert_eq!(out.into_inner(), b"next----last");
}

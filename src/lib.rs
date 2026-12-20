//! Cooperative backpressure for multi-worker WinRust transfers.
//! Share one Queue per physical device. Hold a slot only during one I/O.
use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};
struct State {
    limit: usize,
    active: usize,
    next: u64,
    turn: u64,
    since: Instant,
    bytes: u64,
    samples: u64,
    service: Duration,
    reference: f64,
    hold: u8,
}
impl State {
    fn observe(&mut self, maximum: usize, rate: f64, ms: f64) {
        if self.reference > 0. && rate < 0.90 * self.reference {
            self.limit = (self.limit + 2).min(maximum);
            self.hold = 2;
        } else if self.hold > 0 {
            self.hold -= 1
        } else if ms >= 1.5 && self.limit > 2 {
            self.limit = (self.limit * 3 / 4).max(2)
        } else if ms < 0.65 {
            self.limit = (self.limit + 1).min(maximum)
        }
        self.reference = rate.max(self.reference * 0.94);
    }
}
pub struct Queue {
    maximum: usize,
    state: Mutex<State>,
    ready: Condvar,
}
pub struct Slot<'a> {
    queue: &'a Queue,
    started: Instant,
    bytes: u64,
}
impl Queue {
    pub fn new(maximum: usize) -> Self {
        assert!(maximum > 0);
        Self {
            maximum,
            state: Mutex::new(State {
                limit: maximum,
                active: 0,
                next: 0,
                turn: 0,
                since: Instant::now(),
                bytes: 0,
                samples: 0,
                service: Duration::ZERO,
                reference: 0.,
                hold: 0,
            }),
            ready: Condvar::new(),
        }
    }
    pub fn depth(&self) -> usize {
        self.state.lock().unwrap().limit
    }
    pub fn acquire(&self) -> Slot<'_> {
        let mut s = self.state.lock().unwrap();
        let ticket = s.next;
        s.next = s.next.wrapping_add(1);
        while ticket != s.turn || s.active >= s.limit {
            s = self.ready.wait(s).unwrap()
        }
        s.turn = s.turn.wrapping_add(1);
        s.active += 1;
        if s.active < s.limit {
            self.ready.notify_all()
        }
        Slot {
            queue: self,
            started: Instant::now(),
            bytes: 0,
        }
    }
}
impl Slot<'_> {
    /// Commit the actual byte count. Dropping early also releases the slot.
    pub fn complete(mut self, bytes: u64) {
        self.bytes = bytes;
    }
}
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        let q = self.queue;
        let mut s = q.state.lock().unwrap();
        s.active -= 1;
        if self.bytes > 0 {
            s.bytes = s.bytes.saturating_add(self.bytes);
            s.samples += 1;
            s.service += elapsed;
            let window = s.since.elapsed();
            if window >= Duration::from_millis(500) {
                if s.samples >= 16 && window < Duration::from_secs(2) {
                    let rate = s.bytes as f64 / window.as_secs_f64();
                    let ms = s.service.as_secs_f64() * 1000. / s.samples as f64;
                    s.observe(q.maximum, rate, ms);
                } else {
                    s.reference = 0.;
                    s.limit = q.maximum
                }
                s.bytes = 0;
                s.samples = 0;
                s.service = Duration::ZERO;
                s.since = Instant::now();
            }
        }
        drop(s);
        q.ready.notify_all();
    }
}
#[test]
fn adapts() {
    let q = Queue::new(10);
    let mut s = q.state.lock().unwrap();
    s.observe(10, 100., 5.);
    assert_eq!(s.limit, 7);
    s.observe(10, 70., 5.);
    assert_eq!(s.limit, 9);
    for _ in 0..50 {
        s.observe(10, 100., 3.);
    }
    assert_eq!(s.limit, 2);
}
#[test]
fn concurrent_slots() {
    let q = Queue::new(3);
    std::thread::scope(|scope| {
        for _ in 0..12 {
            scope.spawn(|| {
                for i in 0..300 {
                    let slot = q.acquire();
                    assert!(q.state.lock().unwrap().active <= 3);
                    if i % 7 != 0 {
                        slot.complete(4096)
                    }
                }
            });
        }
    });
    assert_eq!(q.state.lock().unwrap().active, 0);
}

/// A synchronous adapter for existing WinRust file readers and writers.
/// Put buffering outside this adapter. Wrap disk files only, not sockets.
pub struct ManagedFile<'a, T> {
    queue: &'a Queue,
    inner: T,
}
impl Queue {
    /// Share this queue between file workers on the same physical drive.
    ///
    /// ```
    /// use winrust_diskguard::Queue;
    /// use std::io::{Cursor,Read};
    /// let disk = Queue::new(8);
    /// let mut input = disk.wrap(Cursor::new(b"WinRust"));
    /// let mut data = String::new();
    /// input.read_to_string(&mut data).unwrap();
    /// assert_eq!(data,"WinRust");
    /// ```
    pub fn wrap<T>(&self, inner: T) -> ManagedFile<'_, T> {
        ManagedFile { queue: self, inner }
    }
}
impl<T> ManagedFile<'_, T> {
    /// Return the original stream, preserving its position.
    pub fn into_inner(self) -> T {
        self.inner
    }
    fn transfer(
        &mut self,
        operation: impl FnOnce(&mut T) -> std::io::Result<usize>,
    ) -> std::io::Result<usize> {
        let slot = self.queue.acquire();
        let count = operation(&mut self.inner)?;
        slot.complete(count as u64);
        Ok(count)
    }
}
impl<T: std::io::Read> std::io::Read for ManagedFile<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.transfer(|f| f.read(buf))
    }
    fn read_vectored(&mut self, buf: &mut [std::io::IoSliceMut<'_>]) -> std::io::Result<usize> {
        self.transfer(|f| f.read_vectored(buf))
    }
}
impl<T: std::io::Write> std::io::Write for ManagedFile<'_, T> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.transfer(|f| f.write(buf))
    }
    fn write_vectored(&mut self, buf: &[std::io::IoSlice<'_>]) -> std::io::Result<usize> {
        self.transfer(|f| f.write_vectored(buf))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _slot = self.queue.acquire();
        self.inner.flush()
    }
}
impl<T: std::io::Seek> std::io::Seek for ManagedFile<'_, T> {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}
#[test]
fn buffered_transfer() {
    use std::io::{Cursor, Seek, Write};
    let disk = Queue::new(1);
    let bytes = vec![42u8; 123456];
    let mut source = disk.wrap(Cursor::new(&bytes));
    let mut dest = disk.wrap(Cursor::new(vec![]));
    std::io::copy(&mut source, &mut dest).unwrap();
    dest.rewind().unwrap();
    dest.write_all(&[1, 2]).unwrap();
    let data = dest.into_inner().into_inner();
    assert_eq!(&data[2..], &bytes[2..]);
    assert_eq!(&data[..2], &[1, 2]);
    assert_eq!(disk.state.lock().unwrap().active, 0);
}

mod batch;
pub use batch::PageBatch;

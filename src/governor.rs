use crate::windows::{Guard, Query};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
/// Separate baselines prevent a change in read/write mix from poisoning calibration.
#[derive(Default)]
struct Profile {
    speed: VecDeque<f64>,
    latency: VecDeque<f64>,
}
impl Profile {
    fn add(&mut self, rate: f64, ms: f64) {
        if self.speed.len() == 90 {
            self.speed.pop_front();
            self.latency.pop_front();
        }
        self.speed.push_back(rate);
        self.latency.push_back(ms);
    }
    fn percentile(values: &VecDeque<f64>, pct: usize) -> f64 {
        if values.is_empty() {
            return 0.;
        }
        let mut v: Vec<_> = values.iter().copied().collect();
        v.sort_by(f64::total_cmp);
        v[(v.len() - 1) * pct / 100]
    }
}
#[derive(Default)]
pub struct Governor {
    profiles: [Profile; 3],
    previous: Option<(usize, f64)>,
    pub cooldown: u8,
    pub capacity: f64,
    pub limit: f64,
    pub budget: u64,
    pub last_ms: u64,
    pub rejects: u64,
    consecutive_losses: u8,
}
impl Governor {
    pub fn observe(&mut self, sample: Option<[f64; 5]>) {
        self.cooldown = self.cooldown.saturating_sub(1);
        let Some([busy, ms, q, r, w]) = sample else {
            self.previous = None;
            self.cooldown = 3;
            return;
        };
        let rate = r + w;
        let class = if w < rate * 0.05 {
            0
        } else if w > rate * 0.8 {
            2
        } else {
            1
        };
        let profile = &mut self.profiles[class];
        if self.budget == 0 {
            self.budget = 10
        }
        if let Some((old, before)) = self.previous.take() {
            if old == class && before > 5. && rate < before * 0.96 {
                self.rejects += 1;
                self.budget = (self.budget / 2).max(5);
                self.consecutive_losses = self.consecutive_losses.saturating_add(1);
                self.cooldown = if self.consecutive_losses >= 2 { 60 } else { 12 };
            } else if old == class && rate >= before * 0.995 {
                self.consecutive_losses = 0;
                self.budget = (self.budget + 1).min(16)
            }
        } else if busy >= 65. && rate >= 2. && ms > 0. {
            profile.add(rate, ms);
        }
        self.capacity = Profile::percentile(&profile.speed, 80);
        self.limit = if profile.latency.len() >= 5 {
            (Profile::percentile(&profile.latency, 25) * 2.).clamp(4., 15.)
        } else {
            8.
        };
        if q < 1.
            || (class == 0 && ms < self.limit)
            || (rate < self.capacity * 0.6 && ms < self.limit)
        {
            self.cooldown = self.cooldown.max(1)
        }
    }
    pub fn start(&mut self, sample: [f64; 5]) -> u64 {
        let [_, ms, _, r, w] = sample;
        let rate = r + w;
        let class = if w < rate * 0.05 {
            0
        } else if w > rate * 0.8 {
            2
        } else {
            1
        };
        self.previous = Some((class, rate));
        self.cooldown = 3;
        if ms >= self.limit {
            self.budget
        } else {
            self.budget.min(8)
        }
    }
}
// The kernel process handle is owned exclusively by the restoring thread.
unsafe impl Send for Guard {}
pub struct Pulse(std::thread::JoinHandle<(Guard, u64)>);
impl Pulse {
    pub fn start(mut g: Guard, ms: u64) -> Result<Self, String> {
        g.update(true)?;
        let start = Instant::now();
        let task = std::thread::Builder::new()
            .name("priority-restore".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(ms).saturating_sub(start.elapsed()));
                if !g.ended() {
                    let _ = g.update(false);
                }
                (g, start.elapsed().as_millis() as u64)
            })
            .map_err(|e| e.to_string())?;
        Ok(Self(task))
    }
    pub fn finish(self) -> (Guard, u64) {
        self.0.join().expect("restore worker")
    }
}
// System-wide warning counts only. Avoid collecting event messages or file names.
fn storage_warnings() -> Result<u32, u32> {
    use crate::windows::wide;
    use windows_sys::Win32::{Foundation::*, System::EventLog::*};
    unsafe {
        let filter = wide(
            "*[System[TimeCreated[timediff(@SystemTime) <= 900000] and (EventID=129 or EventID=153 or EventID=51 or EventID=7 or EventID=11) and (Provider[@Name='disk'] or Provider[@Name='storahci'] or Provider[@Name='stornvme'] or Provider[@Name='iaStorAC'] or Provider[@Name='Microsoft-Windows-StorPort'])]]",
        );
        let result = EvtQuery(
            0,
            wide("System").as_ptr(),
            filter.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        );
        if result == 0 {
            return Err(GetLastError());
        }
        let mut count = 0;
        let status = loop {
            let mut item = 0;
            let mut n = 0;
            if EvtNext(result, 1, &mut item, 1000, 0, &mut n) == 0 {
                let error = GetLastError();
                break if error == ERROR_NO_MORE_ITEMS {
                    Ok(count)
                } else {
                    Err(error)
                };
            }
            EvtClose(item);
            count += 1;
            if count == 100 {
                break Ok(count);
            }
        };
        EvtClose(result);
        status
    }
}
pub struct Health {
    pub directional: Option<[f64; 5]>,
    pub peaks: [u64; 3],
    pub recent: [u64; 3],
    last_peaks: VecDeque<[u64; 3]>,
    pending: Option<std::thread::JoinHandle<Result<u32, u32>>>,
    pub warnings: String,
    next: Instant,
    q: Option<Query>,
    history: VecDeque<String>,
    last: Instant,
    pub stalls: u32,
    pub text: String,
}
impl Health {
    pub fn write_bound(&self) -> bool {
        self.directional
            .is_some_and(|[_, seconds, reads, writes, count]| {
                count > 0. && seconds >= 0.080 && writes >= 1. && writes >= 2. * reads
            })
    }
    pub fn new() -> Self {
        Self {
            directional: None,
            peaks: [0; 3],
            recent: [0; 3],
            last_peaks: VecDeque::new(),
            q: Query::memory().ok(),
            pending: None,
            warnings: "pending".into(),
            next: Instant::now(),
            history: VecDeque::new(),
            last: Instant::now(),
            stalls: 0,
            text: String::new(),
        }
    }
    pub fn update(
        &mut self,
        sample: Option<[f64; 5]>,
        governor: &Governor,
        pid: u32,
        traced: bool,
    ) {
        let capacity = governor.capacity;
        if self.last_peaks.len() >= 30 {
            self.last_peaks.pop_front();
        }
        self.last_peaks.push_back(self.peaks);
        self.recent = std::array::from_fn(|i| {
            self.last_peaks
                .iter()
                .map(|sample| sample[i])
                .max()
                .unwrap_or_default()
        });
        let [read_us, write_us, flush_us] = self.peaks;
        if self.pending.as_ref().is_some_and(|job| job.is_finished()) {
            self.warnings = match self.pending.take().unwrap().join() {
                Ok(Ok(n)) => n.to_string(),
                _ => "n/a".into(),
            };
        }
        if self.pending.is_none() && Instant::now() >= self.next {
            self.pending = std::thread::Builder::new()
                .name("storage-events".into())
                .spawn(storage_warnings)
                .ok();
            self.next = Instant::now() + Duration::from_secs(60);
        }
        let gap = self.last.elapsed().as_secs_f64();
        self.last = Instant::now();
        let [busy, ms, depth, r, w] = sample.unwrap_or_default();
        let memory = self.q.as_ref().and_then(Query::values);
        let [free, pages, dirty, flush, _] = memory.unwrap_or_default();
        let flag = if sample.is_none() {
            "Counters unavailable"
        } else if flush_us >= 100_000 {
            "Flush delay"
        } else if self.write_bound() {
            "Write queue delay"
        } else if read_us.max(write_us) >= 100_000 {
            "Slow disk request"
        } else if gap > 2.5 {
            "Sampler delay"
        } else if memory.is_some() && free < 1024. && pages > 100. {
            "Memory pressure"
        } else if ms > 25. && dirty > 128. * 1048576. && flush > 10. {
            "Writeback pressure"
        } else if ms > 25. && w > 1. && w + r < capacity * 0.55 {
            "Write slowdown"
        } else if ms >= 25. || (busy > 95. && depth >= 2. && r + w < 1.) {
            "Storage delay"
        } else {
            "No stall signal"
        };
        if flag != "No stall signal" && sample.is_some() {
            self.stalls += 1
        }
        self.text = if let Some([_, seconds, reads, writes, _]) = self.directional
            && self.write_bound()
        {
            format!(
                "{flag} | {:.0} ms/write | {:.0}% of queue in writes",
                seconds * 1000.,
                100. * writes / (reads + writes)
            )
        } else if memory.is_some() {
            format!("{flag} | {free:.0} MB RAM free | {pages:.0} page reads/s")
        } else {
            format!("{flag} | Memory counters unavailable")
        };
        if self.history.len() == 600 {
            self.history.pop_front();
        }
        let source = if traced { "etw" } else { "counters" };
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let split = self.directional.map_or_else(
            || ",,,,".to_owned(),
            |[rs, ws, rq, wq, n]| {
                format!("{:.3},{:.3},{rq:.2},{wq:.2},{n:.1}", rs * 1000., ws * 1000.)
            },
        );
        self.history.push_back(format!("{unix},{gap:.3},{busy:.1},{ms:.3},{depth:.2},{r:.2},{w:.2},{capacity:.2},{free:.0},{pages:.1},{dirty:.0},{flush:.1},{flag},{},{source},{pid},{},{},{},{},{read_us},{write_us},{flush_us},{split}",self.warnings,governor.last_ms,governor.cooldown,governor.rejects,memory.is_some()));
    }
    pub fn export(&self) -> std::io::Result<std::path::PathBuf> {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!(
            "DiskGuard-{}-{}.csv",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        ));
        let mut file = std::io::BufWriter::new(std::fs::File::create_new(&path)?);
        writeln!(
            file,
            "unix_s,gap_s,busy_pct,latency_ms,queue,read_MBps,write_MBps,learned_MBps,free_MB,page_reads_s,modified_bytes,lazy_flushes_s,signal,storage_events_15m,source,new_pulse_pid,last_pulse_ms,recovery_ticks,backoffs,memory_valid,read_peak_us,write_peak_us,flush_peak_us,read_mean_ms,write_mean_ms,read_depth,write_depth,writes_s"
        )?;
        for row in &self.history {
            writeln!(file, "{row}")?
        }
        file.flush()?;
        Ok(path)
    }
}
#[test]
fn feedback() {
    let mut g = Governor::default();
    let s = [100., 3., 5., 100., 100.];
    for _ in 0..6 {
        g.observe(Some(s))
    }
    assert_eq!(g.capacity, 200.);
    assert_eq!(g.limit, 6.);
    assert_eq!(g.start(s), 8);
    g.observe(Some([100., 25., 6., 50., 50.]));
    assert_eq!(g.cooldown, 12);
    assert_eq!(g.budget, 5);
    g.observe(Some([100., 1., 2., 400., 0.]));
    assert_eq!(g.capacity, 400.);
    g.observe(Some(s));
    assert_eq!(g.capacity, 200.);
}

#[test]
fn diagnostics() {
    let mut health = Health::new();
    let g = Governor {
        capacity: 100.,
        ..Default::default()
    };
    health.update(None, &g, 0, false);
    std::thread::sleep(Duration::from_secs(1));
    health.update(Some([100., 60., 9., 10., 10.]), &g, 123, true);
    println!("{} storage events, {}", health.warnings, health.text);
    let path = health.export().unwrap();
    let csv = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(csv.lines().all(|l| l.split(',').count() == 28));
    assert_eq!(health.stalls, 1);
}

#[test]
fn simulated_day() {
    let mut g = Governor::default();
    let mut state = 1234567u64;
    let mut previous = None;
    for tick in 0..86400 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let s = [100., (state % 40) as f64, 3., (state % 300) as f64, 40.];
        if tick % 300 == 0 {
            g.observe(None);
            assert!(g.cooldown > 0);
            continue;
        }
        g.observe(Some(s));
        if g.cooldown == 0 {
            if let Some(last) = previous {
                assert!(tick - last >= 3)
            }
            previous = Some(tick);
            assert!((5..=16).contains(&g.start(s)));
        }
    }
    assert!(g.rejects > 0);
    assert!(
        g.profiles
            .iter()
            .all(|p| p.speed.len() <= 90 && p.latency.len() <= 90)
    );
}

#[test]
fn repeated_losses_trip_breaker() {
    let mut g = Governor::default();
    let before = [100., 11., 4., 75., 25.];
    for pass in 0..2 {
        g.observe(Some(before));
        g.start(before);
        g.observe(Some([100., 12., 4., 70., 25.]));
        assert_eq!(g.cooldown, if pass == 0 { 12 } else { 60 });
        for _ in 0..g.cooldown {
            g.observe(Some(before));
        }
    }
    assert_eq!(g.rejects, 2);
    assert_eq!(g.budget, 5);
}
#[test]
fn directional_pressure_needs_slow_writes_and_queue_share() {
    let mut health = Health::new();
    assert!(!health.write_bound());
    for (write_seconds, rq, wq, expected) in [
        (0.15, 1., 9., true),
        (0.025, 4., 6., false),
        (0.15, 6., 4., false),
        (0.15, 0., 0.5, false),
    ] {
        health.directional = Some([0.001, write_seconds, rq, wq, 60.]);
        assert_eq!(health.write_bound(), expected);
    }
}

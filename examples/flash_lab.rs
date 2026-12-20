//! RAM-only flash translation experiment. No device or file handles.
//! Each record models one page. Erases and commit markers are atomic here.
use std::collections::BTreeMap;
const BLOCKS: usize = 12;
const PAGES: usize = 16;
const LOGICAL: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Page {
    key: usize,
    version: u64,
    value: u64,
    valid: bool,
}
type Block = [Option<Page>; PAGES];
#[derive(Clone, Default)]
struct Flash {
    blocks: [Block; BLOCKS],
    wear: [usize; BLOCKS],
    programs: usize,
    // Simulates a persistent, atomic intent record in separate metadata.
    pending: Option<(usize, usize, bool)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Never,
    TornPage,
    DuringCopy,
    CorruptCopy,
    AfterCommit,
}
impl Flash {
    fn latest(&self) -> [Option<Page>; LOGICAL] {
        let mut map: [Option<Page>; LOGICAL] = [None; LOGICAL];
        for &p in self.blocks.iter().flatten().flatten() {
            if p.valid && map[p.key].is_none_or(|old| old.version < p.version) {
                map[p.key] = Some(p)
            }
        }
        map
    }
    fn erase(&mut self, n: usize) {
        self.blocks[n] = [None; PAGES];
        self.wear[n] += 1;
    }
    fn recover(&mut self) {
        if let Some((old, new, committed)) = self.pending {
            self.erase(if committed { old } else { new });
            self.pending = None;
        }
    }
    fn collect(&mut self, dst: usize, cut: Cut) -> bool {
        assert!(self.pending.is_none() && self.blocks[dst].iter().all(Option::is_none));
        let map = self.latest();
        let live = |p: &&Page| p.valid && map[p.key] == Some(**p);
        let src = (0..BLOCKS)
            .filter(|&i| i != dst)
            .min_by_key(|&i| {
                (
                    self.blocks[i].iter().flatten().filter(live).count(),
                    self.wear[i],
                )
            })
            .unwrap();
        let before = self.blocks[src];
        self.pending = Some((src, dst, false));
        for (j, p) in before.iter().flatten().filter(live).enumerate() {
            self.blocks[dst][j] = Some(*p);
            self.programs += 1;
            if cut == Cut::DuringCopy {
                return false;
            }
        }
        if cut == Cut::DuringCopy {
            return false;
        }
        // Verify the destination independently. The intact source would
        // otherwise mask a bad copy during a full-device scan.
        if cut == Cut::CorruptCopy
            && let Some(p) = &mut self.blocks[dst][0]
        {
            p.value ^= 1;
        }
        if !self.blocks[dst]
            .iter()
            .flatten()
            .eq(before.iter().flatten().filter(live))
        {
            self.recover();
            return false;
        }
        self.pending = Some((src, dst, true));
        if cut == Cut::AfterCommit {
            return false;
        }
        self.recover();
        true
    }
    fn put(&mut self, key: usize, value: u64, cut: Cut) -> bool {
        assert!(key < LOGICAL && self.pending.is_none());
        let mut partial = self
            .blocks
            .iter()
            .position(|b| b.iter().any(Option::is_none) && b.iter().any(Option::is_some));
        if partial.is_none() {
            let mut free = self
                .blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| b.iter().all(Option::is_none))
                .map(|(i, _)| i);
            let spare = free.next().expect("reserved block");
            if free.next().is_none() && !self.collect(spare, cut) {
                return false;
            }
            partial = Some(spare);
        }
        let version = self.latest()[key].map_or(1, |p| p.version + 1);
        let block = &mut self.blocks[partial.unwrap()];
        let slot = block
            .iter_mut()
            .find(|x| x.is_none())
            .expect("obsolete page");
        self.programs += 1;
        *slot = Some(Page {
            key,
            value,
            version,
            valid: cut != Cut::TornPage,
        });
        cut != Cut::TornPage
    }
}
#[derive(Default)]
struct Thermal {
    paused: bool,
}
impl Thermal {
    // Simulated backpressure only. Leave unacknowledged pages with the caller.
    fn drain(
        &mut self,
        flash: &mut Flash,
        pending: &mut BTreeMap<usize, u64>,
        temp: Option<u8>,
    ) -> bool {
        if !self.allow(temp) {
            return false;
        }
        while let Some((&key, &value)) = pending.first_key_value() {
            if !flash.put(key, value, Cut::Never) {
                return false;
            }
            pending.remove(&key);
        }
        true
    }
    fn allow(&mut self, celsius: Option<u8>) -> bool {
        self.paused = match celsius {
            None | Some(64..) => true,
            Some(..=56) => false,
            _ => self.paused,
        };
        !self.paused
    }
}
fn run(limit: usize) -> Flash {
    let mut f = Flash::default();
    let mut cache = BTreeMap::new();
    let mut expected = [None; LOGICAL];
    for i in 0..8192 {
        let key = if i % 5 == 0 {
            (i * 31) % LOGICAL
        } else {
            i % 8
        };
        expected[key] = Some(i as u64);
        cache.insert(key, i as u64);
        if cache.len() >= limit || (i + 1) % 64 == 0 {
            for (k, v) in std::mem::take(&mut cache) {
                assert!(f.put(k, v, Cut::Never));
            }
            assert_eq!(f.latest().map(|p| p.map(|x| x.value)), expected);
        }
    }
    f
}
fn main() {
    for n in [1, 32] {
        let f = run(n);
        println!(
            "cache={n} programs={} erases={} max_wear={}",
            f.programs,
            f.wear.iter().sum::<usize>(),
            f.wear.iter().max().unwrap()
        );
    }
    let mut t = Thermal::default();
    let mut device = Flash::default();
    let mut dirty = BTreeMap::new();
    for (i, temp) in [Some(52), Some(64), Some(60), None, Some(56)]
        .into_iter()
        .enumerate()
    {
        dirty.insert(i, i as u64);
        let committed = t.drain(&mut device, &mut dirty, temp);
        println!(
            "synthetic {temp:?} committed={committed} pending={}",
            dirty.len()
        );
    }
    assert!(dirty.is_empty());
}
#[test]
fn crash_replay() {
    let mut f = Flash::default();
    let mut interrupted = 0;
    for i in 0..2048 {
        let key = (i * 17) % LOGICAL;
        let before = f.latest();
        for cut in [Cut::DuringCopy, Cut::AfterCommit, Cut::TornPage] {
            let mut copy = f.clone();
            if !copy.put(key, i as u64, cut) {
                copy.recover();
                copy.recover();
                assert_eq!(copy.latest(), before);
                assert!(copy.put(key, i as u64, Cut::Never));
                assert_eq!(copy.latest()[key].unwrap().value, i as u64);
                if cut != Cut::TornPage {
                    interrupted += 1;
                }
            }
        }
        assert!(f.put(key, i as u64, Cut::Never));
    }
    assert!(interrupted > 100);
}
#[test]
fn cache_equivalence() {
    assert_eq!(
        run(1).latest().map(|x| x.unwrap().value),
        run(32).latest().map(|x| x.unwrap().value)
    );
}
#[test]
fn thermal_hysteresis() {
    let mut staged = BTreeMap::from([(1, 9)]);
    let mut device = Flash::default();
    let mut policy = Thermal::default();
    assert!(!policy.drain(&mut device, &mut staged, Some(65)));
    assert_eq!(device.programs, 0);
    assert_eq!(staged.len(), 1);
    assert!(policy.drain(&mut device, &mut staged, Some(55)));
    assert_eq!(device.latest()[1].unwrap().value, 9);
    let mut t = Thermal::default();
    assert_eq!(
        [None, Some(60), Some(56), Some(64), Some(62), Some(55)].map(|x| t.allow(x)),
        [false, false, true, false, false, true]
    );
}
#[test]
fn live_copy_faults_preserve_the_old_block() {
    let mut f = Flash::default();
    for k in 0..LOGICAL {
        assert!(f.put(k, k as u64, Cut::Never));
    }
    for i in 0..48 {
        assert!(f.put(i * 2, 500 + i as u64, Cut::Never));
    }
    let snapshot = f.latest();
    for fault in [Cut::CorruptCopy, Cut::DuringCopy, Cut::AfterCommit] {
        let mut trial = f.clone();
        assert!(!trial.put(17, 900, fault));
        assert!(trial.programs > f.programs);
        trial.recover();
        assert_eq!(trial.latest(), snapshot);
        assert!(trial.put(17, 900, Cut::Never));
        assert_eq!(trial.latest()[17].unwrap().value, 900);
    }
}

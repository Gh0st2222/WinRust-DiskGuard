#![windows_subsystem = "windows"]
use windows_sys::Win32::UI::Shell::*;
mod governor;
use governor::*;
mod relay;
mod trace;
mod windows;
use std::{
    collections::BTreeMap,
    ptr::{null, null_mut},
};
use windows::*;
use windows_sys::Win32::{
    Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

#[derive(Default)]
struct Pressure {
    active: bool,
    count: u8,
}
impl Pressure {
    fn tick(&mut self, sample: Option<[f64; 5]>) {
        let Some([busy, ms, q, _, writes]) = sample else {
            *self = Self::default();
            return;
        };
        let change = if self.active {
            (busy < 75. && ms < 12. && q < 1.5) || (writes < 1. && ms < 5.)
        } else {
            (busy >= 90. && (ms >= 8. || (q >= 1.5 && writes >= 1.))) || ms >= 25. && q >= 1.
        };
        self.count = if change { self.count + 1 } else { 0 };
        if self.count >= if self.active { 6 } else { 2 } {
            self.active = !self.active;
            self.count = 0
        }
    }
}

struct App {
    changes: u64,
    latest: String,
    feedback: Governor,
    health: Health,
    relay: relay::Reader,
    trace: Result<trace::Trace, u32>,
    pulse: Option<Pulse>,
    event_match: bool,
    trace_ticks: u64,
    trace_actions: u64,
    pulse_pid: u32,
    drive: String,
    query: Query,
    scan: Scan,
    pressure: Pressure,
    targets: BTreeMap<u32, Guard>,
    metrics: HWND,
    list: HWND,
    paused: bool,
    benchmark: bool,
    test_name: &'static str,
    button: HWND,
    state: HWND,
    note: HWND,
    history: String,
}
fn label(h: HWND, s: &str) {
    unsafe {
        SetWindowTextW(h, wide(s).as_ptr());
    }
}
impl App {
    fn refresh(&mut self) {
        let sample = self.query.read();
        self.finish();
        self.feedback.observe(sample);
        self.pulse_pid = 0;
        self.pressure.tick(sample);
        let mut line = String::from("Counters unavailable  |  Releasing priority hints");
        if let Some([busy, ms, q, r, w]) = sample {
            line = format!(
                "{busy:3.0}% busy    {ms:5.1} ms    Queue {q:.1}    R {r:.1}    W {w:.1} MB/s"
            );
            self.history
                .push(['.', '-', '=', '+', '#'][(busy / 22.) as usize]);
            if self.history.len() > 45 {
                self.history.remove(0);
            }
        }
        self.scan.refresh();
        self.auto(sample);
        self.health.peaks = if self.trace.is_ok() {
            trace::peaks()
        } else {
            self.relay.peaks
        };
        self.health
            .update(sample, &self.feedback, self.pulse_pid, self.event_match);
        if unsafe { IsWindowVisible(self.metrics) } == 0 {
            return;
        }
        let free = space(&self.drive).map_or(String::new(), |(gb, p)| {
            format!(
                "{gb:.1} GB free ({p:.1}%) {}",
                if p < 10. { "   LOW SPACE" } else { "" }
            )
        });
        label(
            self.metrics,
            &format!(
                "{line}\r\n{}  {free}\r\nBusy history  {}",
                self.drive, self.history
            ),
        );

        let mut rows: Vec<_> = self.scan.rows.iter().collect();
        rows.sort_unstable_by(|a, b| b.1.rate.total_cmp(&a.1.rate));
        let mut list = String::from("    PID     MB/s    Process\r\n");
        for (pid, row) in rows.into_iter().take(9) {
            list += &format!("{pid:7}  {:7.2}    {:.40}\r\n", row.rate, row.name);
        }
        label(self.list, &list);
        self.sync();
    }

    fn finish(&mut self) {
        if let Some(task) = self.pulse.take() {
            let (g, ms) = task.finish();
            self.feedback.last_ms = ms;
            if ms > 35 {
                self.feedback.cooldown = self.feedback.cooldown.max(30)
            }
            if g.lowered && !g.ended() {
                self.targets.insert(0, g);
            }
        }
        self.targets
            .retain(|_, g| !g.ended() && g.update(false).is_err());
    }
    fn auto(&mut self, sample: Option<[f64; 5]>) {
        let mut fg = 0;
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut fg);
        }
        let focused = self.scan.rows.get(&fg).map(|r| r.name.to_lowercase());
        let mut ranked = Vec::new();
        let [_, _, _, reads, writes] = sample.unwrap_or_default();
        let events = self
            .trace
            .as_ref()
            .ok()
            .map(|t| t.sample())
            .unwrap_or_else(|| self.relay.sample(&self.drive));
        let coverage = events.values().map(|[r, w]| r + w).sum::<u64>() as f64 / 1e6;
        let traced = coverage > 1. && coverage > 0.4 * (reads + writes);
        self.event_match = traced;
        self.trace_ticks += traced as u64;
        for (&pid, row) in &mut self.scan.rows {
            let name = row.name.to_lowercase();
            let protected = fg == 0
                || pid == fg
                || focused.as_ref() == Some(&name)
                || excluded(&name)
                || (self.benchmark && name != self.test_name);
            let score = if traced {
                let [r, w] = events.get(&pid).copied().unwrap_or_default();
                contribution(r as f64 / 1e6, w as f64 / 1e6, reads, writes)
            } else {
                contribution(row.rate - row.write_rate, row.write_rate, reads, writes)
            };
            let eligible = !protected && !self.paused && sample.is_some();
            row.streak = if eligible && score > 0. {
                row.streak.saturating_add(1)
            } else {
                0
            };
            if row.streak >= 2 {
                ranked.push((score, pid))
            }
        }
        if self.paused
            || !self.pressure.active
            || self.feedback.cooldown > 0
            || !self.targets.is_empty()
        {
            return;
        }
        let Some(sample) = sample else { return };
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, pid) in ranked {
            if let Ok(g) = Guard::new(pid, &self.scan.rows[&pid]) {
                let name = g.name.clone();
                let ms = self.feedback.start(sample);
                if let Ok(task) = Pulse::start(g, ms) {
                    self.pulse_pid = pid;
                    self.pulse = Some(task);
                    self.changes += 1;
                    self.trace_actions += traced as u64;
                    self.latest = format!("{name:.24} ({pid})");
                }
                break;
            }
        }
    }
    fn sync(&self) {
        let mode = if !self.targets.is_empty() {
            "Restore pending"
        } else if self.paused {
            "Paused"
        } else if self.feedback.cooldown > 0 {
            "Recovery"
        } else if self.pressure.active {
            "Pressure"
        } else {
            "Watching"
        };
        let trace = match &self.trace {
            Ok(_) if self.event_match => "ETW disk events".to_string(),
            Ok(_) => "ETW / fallback".to_string(),
            Err(_) if self.relay.live && self.event_match => "ETW relay".to_string(),
            Err(_) if self.relay.live => "Relay / counters".to_string(),
            Err(e) => format!("Counter fallback ({e})"),
        };
        label(
            self.state,
            &format!(
                "{mode} | {trace} | {} stalls\r\nLearned {:.1} MB/s | Latency trigger {:.1} ms\r\n{}\r\n{} pulses | Last {} ms | {} backoffs | {} events/15m",
                self.health.stalls,
                self.feedback.capacity,
                self.feedback.limit,
                self.health.text,
                self.changes,
                self.feedback.last_ms,
                self.feedback.rejects,
                self.health.warnings
            ),
        );
        if !self.paused && self.targets.is_empty() {
            let [r, w, f] = self.health.recent;
            let line = if self.trace.is_ok() || self.relay.live {
                format!(
                    "30 samples    Read {:.1}   Write {:.1}   Flush {:.1} ms peak",
                    r as f64 / 1000.,
                    w as f64 / 1000.,
                    f as f64 / 1000.
                )
            } else {
                "Enable ETW for individual disk request timings.".to_owned()
            };
            let status = match self.relay.prediction {
                2 => "Drive predicts failure. Back up your files now.".to_string(),
                1 => format!("No failure flag    |    Last process    {}", self.latest),
                _ => format!("Last process    {}", self.latest),
            };
            label(self.note, &format!("{line}\r\n{status}"));
        }
    }
    fn action(&mut self, id: usize) {
        if id == 4 && !self.benchmark {
            if self.trace.is_ok() || relay::check(&self.drive) != 2 {
                return;
            }
            if let Ok(path) = std::env::current_exe() {
                let args = format!("--etw-relay --parent={} {}", std::process::id(), self.drive);
                let result = unsafe {
                    ShellExecuteW(
                        null_mut(),
                        wide("runas").as_ptr(),
                        wide(&path.to_string_lossy()).as_ptr(),
                        wide(&args).as_ptr(),
                        null(),
                        SW_HIDE,
                    )
                };
                if result as usize <= 32 {
                    label(self.note, "ETW unavailable. Monitoring with counters.");
                }
            }
        }
        if id == 3 {
            let text = match self.health.export() {
                Ok(p) => format!("Saved to {}", p.display()),
                Err(e) => e.to_string(),
            };
            unsafe {
                MessageBoxW(
                    null_mut(),
                    wide(&text).as_ptr(),
                    wide("DiskGuard diagnostics").as_ptr(),
                    MB_OK,
                );
            }
        }
        if id == 1 {
            self.paused = !self.paused;
            label(
                self.button,
                if self.paused {
                    "Resume automatic mode"
                } else {
                    "Pause and restore"
                },
            );
            if self.paused {
                self.restore();
            } else {
                label(self.note, "Automatic mode enabled.");
            }
            self.sync();
        }
    }
    fn restore(&mut self) -> bool {
        self.finish();
        self.targets
            .retain(|_, g| !g.ended() && g.update(false).is_err());
        let ok = self.targets.is_empty();
        label(
            self.note,
            if ok {
                "Monitoring only. All controls released."
            } else {
                "Restore failed. Retry before closing."
            },
        );
        ok
    }
}

use std::sync::atomic::{AtomicU32, Ordering};
static RECREATED: AtomicU32 = AtomicU32::new(0);
const TRAY: u32 = WM_APP + 10;
fn tray(h: HWND, op: u32) -> bool {
    unsafe {
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            uCallbackMessage: TRAY,
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            ..Default::default()
        };
        let tip = wide("WinRust DiskGuard | Click for status");
        icon.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(op, &icon) != 0
    }
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe {
        if m != 0 && m == RECREATED.load(Ordering::Relaxed) {
            PostMessageW(h, WM_APP + 2, 0, 0);
            return 0;
        }
        match m {
            TRAY if matches!(l as u32, WM_LBUTTONUP | WM_RBUTTONUP) => {
                ShowWindow(h, SW_RESTORE);
                SetForegroundWindow(h);
                0
            }
            WM_CLOSE => {
                PostMessageW(h, WM_APP, 0, 0);
                0
            }
            WM_COMMAND => {
                PostMessageW(h, WM_APP + 1, w & 65535, 0);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

fn excluded(name: &str) -> bool {
    matches!(
        name,
        "explorer.exe"
            | "dwm.exe"
            | "csrss.exe"
            | "lsass.exe"
            | "winlogon.exe"
            | "taskmgr.exe"
            | "audiodg.exe"
            | "msmpeng.exe"
            | "diskguard.exe"
            | "winrust-diskguard.exe"
    )
}
fn contribution(r: f64, w: f64, reads: f64, writes: f64) -> f64 {
    let matched = r.max(0.).min(reads) + w.min(writes);
    if matched >= 2. && matched >= 0.12 * (reads + writes) && r + w <= (reads + writes) * 3. + 5. {
        matched
    } else {
        0.
    }
}
fn main() {
    unsafe {
        let drive = std::env::args()
            .skip(1)
            .find(|a| !a.starts_with("--"))
            .unwrap_or_else(|| std::env::var("SystemDrive").unwrap_or("C:".into()))
            .to_uppercase();
        if drive.len() != 2
            || !drive.as_bytes()[0].is_ascii_alphabetic()
            || !drive.ends_with(':')
            || space(&drive).is_none()
        {
            MessageBoxW(
                null_mut(),
                wide("Use a mounted drive letter, e.g. C:").as_ptr(),
                wide("DiskGuard").as_ptr(),
                MB_ICONERROR,
            );
            return;
        }
        if std::env::args().any(|a| a == "--etw-relay") {
            std::process::exit(
                relay::run(
                    &drive,
                    std::env::args().find_map(|s| s.strip_prefix("--parent=")?.parse().ok()),
                )
                .err()
                .unwrap_or(0) as i32,
            )
        }
        if std::env::args().any(|a| a == "--etw-check") {
            std::process::exit(relay::check(&drive) as i32)
        }
        let query = match Query::open(&drive) {
            Ok(q) => q,
            Err(e) => {
                MessageBoxW(
                    null_mut(),
                    wide(&e).as_ptr(),
                    wide("DiskGuard").as_ptr(),
                    MB_ICONERROR,
                );
                return;
            }
        };
        let instance = GetModuleHandleW(null());
        let benchmark = std::env::args().any(|a| a == "--benchmark");
        let class = wide(&format!("WinRustDiskGuard-{drive}-{benchmark}"));
        let previous = FindWindowW(class.as_ptr(), null());
        if !previous.is_null() {
            if !benchmark {
                ShowWindow(previous, SW_RESTORE);
                SetForegroundWindow(previous);
            }
            return;
        }
        RECREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("WinRust   /   DiskGuard     •     Adaptive I/O").as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            680,
            678,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if h.is_null() {
            return;
        }
        let font = |size, weight, name: &str| {
            CreateFontW(
                size,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide(name).as_ptr(),
            )
        };
        let mono = font(-16, 400, "Consolas");
        let normal = font(-17, 400, "Segoe UI");
        let title = font(-26, 650, "Segoe UI");
        let control = |kind: &str, text: &str, x, y, width, height, id: usize, f, style| {
            let child = CreateWindowExW(
                0,
                wide(kind).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                width,
                height,
                h,
                id as _,
                instance,
                null(),
            );
            SendMessageW(child, WM_SETFONT, f as usize, 1);
            child
        };
        let line = |s: &str, y, height, f| {
            control(
                "STATIC", s, 24, y, 610, height, 0, f, 0x80, /* SS_NOPREFIX */
            )
        };
        line("DiskGuard", 15, 36, title);
        let metrics = line("Sampling disk…", 60, 65, mono);
        line(
            "Top process I/O   /   All drives, network and other devices",
            138,
            27,
            normal,
        );
        let list = line("", 172, 202, mono);

        line(
            "Automatic protection   /   Foreground apps are excluded",
            378,
            27,
            normal,
        );
        let button = control(
            "BUTTON",
            "Pause and restore",
            24,
            408,
            184,
            37,
            1,
            normal,
            WS_TABSTOP,
        );
        control(
            "BUTTON",
            "Hide to tray",
            215,
            408,
            130,
            37,
            2,
            normal,
            WS_TABSTOP,
        );
        control(
            "BUTTON",
            "Export CSV",
            352,
            408,
            128,
            37,
            3,
            normal,
            WS_TABSTOP,
        );
        control(
            "BUTTON",
            "Enable ETW",
            488,
            408,
            145,
            37,
            4,
            normal,
            WS_TABSTOP,
        );
        let state = line("", 460, 104, mono);
        let note = line(
            "Background candidates are ranked by sustained I/O during congestion.",
            575,
            54,
            normal,
        );
        let mut app = App {
            drive: drive.clone(),
            query,
            scan: Scan::default(),
            pressure: Pressure::default(),
            changes: 0,
            latest: "None".into(),
            feedback: Governor::default(),
            health: Health::new(),
            relay: relay::Reader::default(),
            trace: trace::Trace::start(&drive),
            pulse: None,
            event_match: false,
            trace_ticks: 0,
            trace_actions: 0,
            pulse_pid: 0,
            targets: BTreeMap::new(),
            metrics,
            list,
            paused: false,
            benchmark,
            test_name: if std::env::args().any(|a| a == "--external") {
                "diskspd.exe"
            } else {
                "dgload.exe"
            },
            button,
            state,
            note,
            history: String::new(),
        };
        app.scan.refresh();
        if std::env::args().any(|a| a == "--with-etw") {
            app.action(4)
        }
        if !benchmark && (!tray(h, NIM_ADD) || std::env::args().any(|a| a == "--show")) {
            ShowWindow(h, SW_SHOW);
        }
        SetTimer(h, 1, 1000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd == h && msg.message == WM_APP + 2 && !benchmark {
                if !tray(h, NIM_ADD) {
                    ShowWindow(h, SW_SHOW);
                }
            } else if msg.hwnd == h && msg.message == WM_TIMER {
                app.refresh();
                if benchmark {
                    label(
                        h,
                        &format!(
                            "{} {} {} {}",
                            app.paused, app.changes, app.trace_ticks, app.trace_actions
                        ),
                    );
                }
            } else if msg.hwnd == h && msg.message == WM_APP + 3 && benchmark {
                let pause = msg.wParam != 0;
                if pause != app.paused {
                    app.action(1)
                }
                label(
                    h,
                    &format!(
                        "{} {} {} {}",
                        app.paused, app.changes, app.trace_ticks, app.trace_actions
                    ),
                );
            } else if msg.hwnd == h && msg.message == WM_APP {
                if app.restore()
                    || MessageBoxW(
                        h,
                        wide("Restore failed. Exit and leave priority changed?").as_ptr(),
                        class.as_ptr(),
                        MB_YESNO | MB_ICONWARNING,
                    ) == IDYES
                {
                    tray(h, NIM_DELETE);
                    DestroyWindow(h);
                }
            } else if msg.hwnd == h && msg.message == WM_APP + 1 {
                if msg.wParam == 2 && (tray(h, NIM_MODIFY) || tray(h, NIM_ADD)) {
                    ShowWindow(h, SW_HIDE);
                } else {
                    app.action(msg.wParam)
                }
            } else if IsDialogMessageW(h, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for f in [mono, normal, title] {
            DeleteObject(f);
        }
    }
}
#[test]
fn pressure_cycles() {
    let mut p = Pressure::default();
    let high = Some([98., 30., 2., 0., 0.]);
    let low = Some([10., 1., 0., 0., 0.]);
    p.tick(high);
    assert!(!p.active);
    p.tick(high);
    assert!(p.active);
    for _ in 0..5 {
        p.tick(low);
        assert!(p.active)
    }
    p.tick(low);
    assert!(!p.active);
    p.tick(high);
    p.tick(high);
    p.tick(None);
    assert!(!p.active);
}

#[test]
fn directional_matching() {
    assert_eq!(contribution(200., 0., 0., 200.), 0.);
    assert_eq!(contribution(0., 200., 200., 0.), 0.);
    assert_eq!(contribution(0., 800., 0., 100.), 0.);
    assert_eq!(contribution(5., 5., 100., 100.), 0.);
    assert_eq!(contribution(0., 100., 10., 90.), 90.);
    assert_eq!(contribution(30., 10., 50., 50.), 40.);
}
#[test]
fn avoid_spikes() {
    let mut p = Pressure::default();
    for _ in 0..10000 {
        p.tick(Some([100., 30., 5., 0., 0.]));
        p.tick(Some([100., 0.2, 0.2, 0., 0.]));
        assert!(!p.active)
    }
}
#[test]
fn low_bandwidth_stall() {
    let mut p = Pressure::default();
    for _ in 0..2 {
        p.tick(Some([60., 40., 1., 0.1, 1.]));
    }
    assert!(p.active);
}

#[test]
fn healthy_queued_reads() {
    let mut p = Pressure::default();
    for _ in 0..20 {
        p.tick(Some([100., 2., 10., 320., 0.]));
    }
    assert!(!p.active);
    for _ in 0..2 {
        p.tick(Some([100., 2., 10., 200., 60.]));
    }
    assert!(p.active);
}

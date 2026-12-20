#![windows_subsystem = "windows"]
use windows_sys::Win32::UI::Shell::*;
mod governor;
use governor::*;
mod relay;
mod trace;
mod ui;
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

struct Pressure {
    active: bool,
    count: u8,
    priority_hold: u8,
}
impl Default for Pressure {
    fn default() -> Self {
        Self {
            active: false,
            count: 0,
            priority_hold: 3,
        }
    }
}
#[test]
fn priority_requires_three_consecutive_write_led_samples() {
    let mut p = Pressure::default();
    let shallow = Some([100., 12., 2., 2., 40.]);
    for interruption in [
        None,
        Some([100., 4., 10., 1., 40.]),
        Some([100., 4., 2., 40., 1.]),
    ] {
        p.tick(interruption);
        for expected in [2, 1, 0] {
            p.tick(shallow);
            assert_eq!(p.priority_hold, expected);
        }
        assert!(p.active);
    }
}
impl Pressure {
    fn tick(&mut self, sample: Option<[f64; 5]>) {
        let Some([busy, ms, q, reads, writes]) = sample else {
            *self = Self::default();
            return;
        };
        // A request submitted at Low can outlive the process priority change.
        // Require three consecutive shallow, write-led samples before acting.
        if q >= 4. || reads >= writes || writes < 1. {
            self.priority_hold = 3;
        } else {
            self.priority_hold = self.priority_hold.saturating_sub(1);
        }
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
    directional: Option<Query>,
    scan: Scan,
    pressure: Pressure,
    targets: BTreeMap<u32, Guard>,
    window: HWND,
    sample: Option<[f64; 5]>,
    paused: bool,
    benchmark: bool,
    test_name: &'static str,
    button: HWND,
    history: Vec<Option<f64>>,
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
        self.health.directional = self.directional.as_ref().and_then(Query::values);
        if self.health.write_bound() {
            self.feedback.cooldown = self.feedback.cooldown.max(5);
        }
        self.pulse_pid = 0;
        self.pressure.tick(sample);
        self.sample = sample;
        self.history.push(sample.map(|v| v[1]));
        if self.history.len() > 60 {
            self.history.remove(0);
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
            || self.pressure.priority_hold > 0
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
        if unsafe { IsWindowVisible(self.window) } == 0 {
            return;
        }
        let mut rows: Vec<_> = self.scan.rows.iter().collect();
        rows.sort_unstable_by(|a, b| b.1.rate.total_cmp(&a.1.rate).then(a.0.cmp(b.0)));
        let space = space(&self.drive).map_or_else(
            || "Space unavailable".into(),
            |(gb, p)| format!("{gb:.1} GB free   ·   {p:.1}% available"),
        );
        let trace = self.trace.is_ok() || self.relay.live;
        let source = if self.event_match {
            "ETW   /   Physical disk events"
        } else if trace {
            "ETW connected   /   Counter fallback"
        } else {
            "Volume counters   /   ETW off"
        };
        let mode = if !self.targets.is_empty() {
            "Restore pending"
        } else if self.paused {
            "Monitoring only"
        } else if self.pressure.active && self.pressure.priority_hold > 0 {
            "Priority held"
        } else if self.pressure.active && self.feedback.cooldown > 0 {
            "Recovery"
        } else if self.pressure.active {
            "High activity"
        } else {
            "Automatic"
        };
        let warning = if self.relay.prediction == 2 {
            "Failure flag! Back up your files."
        } else if !self.targets.is_empty() {
            "Priority restore pending"
        } else if self.sample.is_none() {
            "Waiting for disk samples"
        } else {
            ""
        };
        ui::update(
            self.window,
            ui::Dashboard {
                drive: self.drive.clone(),
                space,
                sample: self.sample,
                history: self.history.clone(),
                rows: rows
                    .into_iter()
                    .take(5)
                    .map(|(&pid, r)| (r.name.clone(), pid, r.rate))
                    .collect(),
                peaks: self.health.recent,
                trace,
                source: source.into(),
                mode: mode.into(),
                warning: warning.into(),
                latest: self.latest.clone(),
                signal: self.health.text.split(" | ").next().unwrap_or("").into(),
                changes: self.changes,
                stalls: self.health.stalls,
                events: self.health.warnings.clone(),
                backoffs: self.feedback.rejects,
                paused: self.paused,
            },
        );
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
                    unsafe {
                        MessageBoxW(
                            self.window,
                            wide("ETW unavailable. Monitoring with counters.").as_ptr(),
                            wide("DiskGuard").as_ptr(),
                            MB_OK,
                        );
                    }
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
            }
            self.sync();
        }
    }
    fn restore(&mut self) -> bool {
        self.finish();
        self.targets
            .retain(|_, g| !g.ended() && g.update(false).is_err());
        self.targets.is_empty()
    }
}

use std::sync::atomic::{AtomicU32, Ordering};
static RECREATED: AtomicU32 = AtomicU32::new(0);
const TRAY: u32 = WM_APP + 10;
fn app_icon() -> HICON {
    unsafe {
        let icon = LoadIconW(GetModuleHandleW(null()), 101usize as *const u16);
        if icon.is_null() {
            LoadIconW(null_mut(), IDI_APPLICATION)
        } else {
            icon
        }
    }
}
fn tray(h: HWND, op: u32) -> bool {
    unsafe {
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            uCallbackMessage: TRAY,
            hIcon: app_icon(),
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
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                ui::paint(h);
                0
            }
            WM_DRAWITEM if l != 0 => {
                ui::button(l);
                1
            }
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
            if std::env::args().any(|a| a == "--exit") {
                PostMessageW(previous, WM_CLOSE, 0, 0);
                return;
            }
            if !benchmark {
                ShowWindow(previous, SW_RESTORE);
                SetForegroundWindow(previous);
            }
            return;
        }
        if std::env::args().any(|a| a == "--exit") {
            return;
        }
        RECREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hIcon: app_icon(),
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: ui::WIDTH,
            bottom: ui::HEIGHT,
        };
        AdjustWindowRect(&mut bounds, style, 0);
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("WinRust   /   DiskGuard     •     Adaptive I/O").as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if h.is_null() {
            return;
        }
        let dark = 1i32;
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            h,
            20,
            (&raw const dark).cast(),
            4,
        );
        let mut button = null_mut();
        for (id, x, width, name) in ui::BUTTONS {
            let b = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(name).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                x,
                619,
                width,
                42,
                h,
                id as _,
                instance,
                null(),
            );
            if id == 1 {
                button = b
            }
        }
        let mut app = App {
            drive: drive.clone(),
            query,
            directional: Query::directional(&drive).ok(),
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
            window: h,
            sample: None,
            paused: false,
            benchmark,
            test_name: if std::env::args().any(|a| a == "--external") {
                "diskspd.exe"
            } else {
                "dgload.exe"
            },
            button,
            history: Vec::new(),
        };
        app.scan.refresh();
        if std::env::args().any(|a| a == "--with-etw") {
            app.action(4)
        }
        if !benchmark && (!tray(h, NIM_ADD) || std::env::args().any(|a| a == "--show")) {
            ShowWindow(h, SW_SHOW);
            app.sync();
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

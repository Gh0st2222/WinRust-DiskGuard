use super::*;
use std::cell::RefCell;
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED};
pub const WIDTH: i32 = 944;
pub const HEIGHT: i32 = 680;
const BG: u32 = 0x0d131e;
const PANEL: u32 = 0x151f2d;
const EDGE: u32 = 0x263346;
const TEXT: u32 = 0xf2f6fc;
const MUTED: u32 = 0xa2b4c9;
const GREEN: u32 = 0x50e1bf;
const BLUE: u32 = 0x80b6ff;
const GOLD: u32 = 0xffbd73;
#[derive(Clone, Default)]
pub struct Dashboard {
    pub drive: String,
    pub space: String,
    pub sample: Option<[f64; 5]>,
    pub history: Vec<Option<f64>>,
    pub rows: Vec<(String, u32, f64)>,
    pub peaks: [u64; 3],
    pub trace: bool,
    pub source: String,
    pub mode: String,
    pub warning: String,
    pub latest: String,
    pub signal: String,
    pub changes: u64,
    pub stalls: u32,
    pub events: String,
    pub backoffs: u64,
    pub paused: bool,
}
thread_local! {static VIEW:RefCell<Dashboard>=RefCell::new(Dashboard::default());}
pub fn update(h: HWND, d: Dashboard) {
    VIEW.with(|view| view.replace(d));
    unsafe {
        InvalidateRect(h, null(), 0);
    }
}
fn rgb(c: u32) -> u32 {
    (c & 255) << 16 | (c & 0xff00) | (c >> 16)
}
struct Canvas(HDC);
impl Canvas {
    fn rect(&self, x: i32, y: i32, w: i32, h: i32, r: i32, color: u32) {
        unsafe {
            let brush = GetStockObject(DC_BRUSH);
            SetDCBrushColor(self.0, rgb(color));
            let old = SelectObject(self.0, brush);
            let pen = SelectObject(self.0, GetStockObject(NULL_PEN));
            RoundRect(self.0, x, y, x + w + 1, y + h + 1, r, r);
            SelectObject(self.0, pen);
            SelectObject(self.0, old);
        }
    }
    fn panel(&self, x: i32, y: i32, w: i32, h: i32) {
        self.rect(x, y, w, h, 22, EDGE);
        self.rect(x + 1, y + 1, w - 2, h - 2, 20, PANEL)
    }
    fn line(&self, from: (i32, i32), to: (i32, i32), color: u32, width: i32) {
        unsafe {
            let p = CreatePen(PS_SOLID, width, rgb(color));
            let old = SelectObject(self.0, p);
            MoveToEx(self.0, from.0, from.1, null_mut());
            LineTo(self.0, to.0, to.1);
            SelectObject(self.0, old);
            DeleteObject(p);
        }
    }
    fn text(&self, x: i32, y: i32, width: i32, text: &str, style: (i32, i32, u32), align: u32) {
        let (size, weight, color) = style;
        unsafe {
            let font = CreateFontW(
                -size,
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
                wide("Segoe UI").as_ptr(),
            );
            let old = SelectObject(self.0, font);
            SetBkMode(self.0, TRANSPARENT as i32);
            SetTextColor(self.0, rgb(color));
            let mut rect = RECT {
                left: x,
                top: y,
                right: x + width,
                bottom: y + size + 10,
            };
            let mut chars = wide(text);
            DrawTextW(
                self.0,
                chars.as_mut_ptr(),
                -1,
                &mut rect,
                align | DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            SelectObject(self.0, old);
            DeleteObject(font);
        }
    }
    fn caption(&self, x: i32, y: i32, w: i32, t: &str) {
        self.text(x, y, w, t, (14, 500, MUTED), DT_LEFT)
    }
    fn draw(&self, d: &Dashboard) {
        self.rect(0, 0, WIDTH, HEIGHT, 0, BG);
        self.rect(24, 18, 42, 42, 14, GREEN);
        for (i, h) in [10, 23, 16].into_iter().enumerate() {
            self.rect(34 + 8 * i as i32, 50 - h, 5, h, 4, BG)
        }
        self.text(79, 13, 220, "DiskGuard", (26, 700, TEXT), 0);
        self.text(
            81,
            45,
            230,
            "W I N R U S T     /     STORAGE",
            (11, 600, MUTED),
            0,
        );
        self.text(
            325,
            28,
            410,
            &format!("{}     {}", d.drive, d.space),
            (15, 500, MUTED),
            DT_RIGHT,
        );
        let accent = if d.paused || !d.warning.is_empty() {
            GOLD
        } else {
            GREEN
        };
        self.rect(
            754,
            21,
            166,
            35,
            34,
            if accent == GREEN { 0x133733 } else { 0x413326 },
        );
        self.rect(770, 35, 8, 8, 8, accent);
        self.text(787, 28, 123, &d.mode, (14, 600, accent), 0);
        let [busy, ms, q, r, w] = d.sample.unwrap_or_default();
        for (i, (name, value, unit, color)) in [
            ("Active time", format!("{busy:.0}"), "%", GREEN),
            (
                "Mean latency",
                format!("{ms:.2}"),
                "ms",
                if ms > 25. { GOLD } else { TEXT },
            ),
            ("Queue depth", format!("{q:.2}"), "I/O", TEXT),
            ("Read", format!("{r:.1}"), "MB/s", BLUE),
            ("Write", format!("{w:.1}"), "MB/s", GREEN),
        ]
        .into_iter()
        .enumerate()
        {
            let x = 24 + i as i32 * 182;
            self.panel(x, 80, 168, 91);
            self.caption(x + 16, 93, 135, name);
            self.text(
                x + 15,
                115,
                105,
                if d.sample.is_some() { &value } else { "—" },
                (29, 600, color),
                0,
            );
            self.text(x + 113, 130, 39, unit, (13, 500, MUTED), DT_RIGHT);
        }
        self.panel(24, 185, 550, 197);
        self.text(44, 199, 230, "Disk latency", (18, 600, TEXT), 0);
        self.text(
            368,
            203,
            185,
            "Last 60 samples   ·   ms",
            (13, 500, MUTED),
            DT_RIGHT,
        );
        let max = d.history.iter().flatten().copied().fold(4., f64::max);
        let cap = 2f64.powf(max.log2().ceil());
        for i in 0..=2 {
            let y = 245 + 51 * i;
            self.line((89, y), (552, y), EDGE, 1);
            self.text(
                30,
                y - 9,
                48,
                &format!("{:.0}", cap * (2 - i) as f64 / 2.),
                (13, 400, MUTED),
                DT_RIGHT,
            );
        }
        let mut last = None;
        for (i, v) in d.history.iter().enumerate() {
            let Some(v) = v else {
                last = None;
                continue;
            };
            let x = 89 + ((60 - d.history.len() + i) * 462 / 59) as i32;
            let y = 347 - (102. * v / cap).round() as i32;
            if let Some((a, b)) = last {
                for xx in a..x {
                    let yy = b + (y - b) * (xx - a) / (x - a);
                    self.rect(xx, yy, 1, 348 - yy, 0, 0x18413f);
                }
            }
            last = Some((x, y));
        }
        last = None;
        for (i, v) in d.history.iter().enumerate() {
            let Some(v) = v else {
                last = None;
                continue;
            };
            let x = 89 + ((60 - d.history.len() + i) * 462 / 59) as i32;
            let y = 347 - (102. * v / cap).round() as i32;
            if let Some(pt) = last {
                self.line(pt, (x, y), GREEN, 2)
            }
            if i + 1 == d.history.len() || *v >= 25. {
                self.rect(x - 3, y - 3, 7, 7, 8, if *v >= 25. { GOLD } else { GREEN })
            }
            last = Some((x, y));
        }
        self.caption(89, 354, 100, "−60");
        self.caption(307, 354, 80, "−30");
        self.caption(524, 354, 40, "Now");
        self.panel(588, 185, 332, 197);
        self.text(608, 199, 165, "Peak requests", (18, 600, TEXT), 0);
        self.text(757, 203, 143, "Last 30 samples", (13, 500, MUTED), DT_RIGHT);
        for (i, (name, v)) in ["Read", "Write", "Flush"]
            .into_iter()
            .zip(d.peaks)
            .enumerate()
        {
            let y = 236 + 34 * i as i32;
            self.caption(608, y, 90, name);
            let value = if !d.trace || v == 0 {
                "—".to_string()
            } else {
                format!("{:.2} ms", v as f64 / 1000.)
            };
            self.text(
                700,
                y - 2,
                200,
                &value,
                (16, 600, if v >= 100000 { GOLD } else { TEXT }),
                DT_RIGHT,
            );
        }
        self.line((608, 335), (900, 335), EDGE, 1);
        self.text(
            608,
            346,
            290,
            &d.source,
            (14, 500, if d.trace { GREEN } else { MUTED }),
            0,
        );
        self.panel(24, 396, 550, 205);
        self.text(44, 410, 220, "Process activity", (18, 600, TEXT), 0);
        self.text(
            252,
            414,
            300,
            "All devices   ·   includes network I/O",
            (13, 500, MUTED),
            DT_RIGHT,
        );
        self.caption(44, 443, 170, "Process");
        self.text(259, 443, 68, "PID", (13, 500, MUTED), DT_RIGHT);
        self.text(464, 443, 87, "MB/s", (13, 500, MUTED), DT_RIGHT);
        let top = d.rows.first().map_or(1., |r| r.2.max(1.));
        for (i, (name, pid, rate)) in d.rows.iter().take(5).enumerate() {
            let y = 466 + i as i32 * 25;
            self.text(44, y, 210, name, (14, 500, TEXT), 0);
            self.text(255, y, 72, &pid.to_string(), (14, 400, MUTED), DT_RIGHT);
            self.rect(347, y + 7, 120, 5, 5, EDGE);
            let n = (rate / top * 120.).round() as i32;
            if n > 0 {
                self.rect(347, y + 7, n, 5, 5, BLUE)
            }
            self.text(467, y, 84, &format!("{rate:.2}"), (14, 600, TEXT), DT_RIGHT);
        }
        self.panel(588, 396, 332, 205);
        self.text(608, 410, 240, "Protection", (18, 600, TEXT), 0);
        for (i, (k, v)) in [
            ("Priority changes", d.changes.to_string()),
            ("Backoffs", d.backoffs.to_string()),
            ("Stall samples", d.stalls.to_string()),
            ("Storage events · 15 min", d.events.clone()),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 444 + 25 * i as i32;
            self.caption(608, y, 218, k);
            self.text(826, y, 74, &v, (14, 600, TEXT), DT_RIGHT);
        }
        self.line((608, 547), (900, 547), EDGE, 1);
        self.text(
            608,
            552,
            292,
            if d.warning.is_empty() {
                &d.signal
            } else {
                &d.warning
            },
            (14, 600, if d.warning.is_empty() { GREEN } else { GOLD }),
            0,
        );
        self.text(
            608,
            574,
            292,
            &format!("Latest   {}", d.latest),
            (13, 400, MUTED),
            0,
        );
    }
}
pub fn paint(h: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(h, &mut ps);
        let mem = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, WIDTH, HEIGHT);
        let original = SelectObject(mem, bitmap);
        VIEW.with(|v| Canvas(mem).draw(&v.borrow()));
        BitBlt(dc, 0, 0, WIDTH, HEIGHT, mem, 0, 0, SRCCOPY);
        SelectObject(mem, original);
        DeleteObject(bitmap);
        DeleteDC(mem);
        EndPaint(h, &ps);
    }
}
pub fn button(l: isize) {
    unsafe {
        let b = &*(l as *const DRAWITEMSTRUCT);
        let mut t = [0u16; 80];
        let n = GetWindowTextW(b.hwndItem, t.as_mut_ptr(), 80);
        let text = String::from_utf16_lossy(&t[..n as usize]);
        Canvas(b.hDC).button(b.CtlID, &text, b.rcItem.right, b.itemState);
    }
}
impl Canvas {
    fn button(&self, id: u32, name: &str, w: i32, state: u32) {
        let primary = id == 1;
        self.rect(0, 0, w, 42, 0, BG);
        let c = if state & ODS_SELECTED != 0 {
            BLUE
        } else if primary {
            GREEN
        } else {
            EDGE
        };
        self.rect(0, 0, w, 42, 15, c);
        self.text(
            6,
            10,
            w - 12,
            name,
            (15, 600, if primary { BG } else { TEXT }),
            DT_CENTER,
        );
        if state & ODS_FOCUS != 0 {
            unsafe {
                DrawFocusRect(
                    self.0,
                    &RECT {
                        left: 5,
                        top: 5,
                        right: w - 5,
                        bottom: 37,
                    },
                );
            }
        }
    }
}
pub const BUTTONS: [(u32, i32, i32, &str); 4] = [
    (1, 24, 216, "Pause and restore"),
    (4, 252, 174, "Enable ETW"),
    (3, 438, 158, "Export CSV"),
    (2, 760, 160, "Hide to tray"),
];

#[test]
#[ignore = "render synthetic README preview on a Windows desktop"]
fn render_example() {
    let model = Dashboard {
        drive: "C:".into(),
        space: "182.6 GB free   ·   38.0% available".into(),
        sample: Some([74., 3.42, 1.8, 124.5, 62.8]),
        history: (0..60)
            .map(|i| {
                Some(if i == 59 {
                    3.42
                } else {
                    let x = i as f64;
                    1.6 + (0.53 * x).sin().abs() * 2.
                        + (x * 1.7).cos()
                        + [0., 2., 0., 6., 3., 1., 0.][i % 7] * 0.55
                        + if i == 18 {
                            23.
                        } else if i == 42 {
                            14.
                        } else if i > 23 && i < 31 {
                            6. + (x * 2.).cos() * 2.
                        } else {
                            0.
                        }
                })
            })
            .collect(),
        rows: vec![
            ("Downloader.exe", 1840, 98.78),
            ("Installer.exe", 7652, 68.32),
            ("Editor.exe", 9024, 18.03),
            ("Explorer.exe", 3540, 6.12),
            ("Terminal.exe", 8564, 2.1),
        ]
        .into_iter()
        .map(|(s, p, r)| (s.into(), p, r))
        .collect(),
        peaks: [4180, 18420, 9620],
        trace: true,
        source: "ETW   /   Physical disk events".into(),
        mode: "Automatic".into(),
        latest: "Downloader.exe (1840)".into(),
        signal: "No stall signal".into(),
        changes: 12,
        stalls: 3,
        events: "0".into(),
        backoffs: 2,
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = WIDTH;
        info.bmiHeader.biHeight = -HEIGHT;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut data = null_mut();
        let dib = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut data, null_mut(), 0);
        assert!(!data.is_null());
        let old = SelectObject(dc, dib);
        Canvas(dc).draw(&model);
        for (id, x, w, name) in BUTTONS {
            SetViewportOrgEx(dc, x, 619, null_mut());
            Canvas(dc).button(id, name, w, 0);
        }
        GdiFlush();
        std::fs::write(
            "target/preview.bgra",
            std::slice::from_raw_parts(data.cast::<u8>(), (WIDTH * HEIGHT * 4) as usize),
        )
        .unwrap();
        SelectObject(dc, old);
        DeleteObject(dib);
        DeleteDC(dc);
        ReleaseDC(null_mut(), screen);
    }
}

//! The arrow's window (see [`crate::arrow`]): layered, over everything, never
//! in front, and not there for the mouse: clicks, the agent's own included,
//! and `WindowFromPoint` go through it. Windows leaves it out of every
//! capture, so the agent never sees its own arrow. It lives on a thread of its
//! own, which sleeps while there is nothing to show.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use freefall_client_core::backend::Show;
use freefall_client_core::plan::PlannedEvent;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
    MonitorFromPoint, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, HWND_TOPMOST, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::arrow::{self, Canvas, Paint, Point, Stage};

struct Shared {
    stage: Mutex<Stage>,
    wake: Condvar,
    clock: Instant,
}

#[derive(Clone)]
pub struct Arrow(Arc<Shared>);

/// The user's pointer, in physical pixels.
fn pointer() -> Point {
    let mut at = POINT::default();
    // SAFETY: a valid out pointer; a failure leaves the corner of the screen.
    let _ = unsafe { GetCursorPos(&mut at) };
    [at.x as f64, at.y as f64]
}

/// The arrow is this much bigger than on macOS, where points are larger.
const SIZE: f64 = 1.2;

/// How big to draw on the display a point is on.
fn scale(at: Point) -> f64 {
    let (mut x, mut y) = (96u32, 96u32);
    let at = POINT {
        x: at[0] as i32,
        y: at[1] as i32,
    };
    // SAFETY: plain queries with valid out pointers.
    let _ = unsafe {
        GetDpiForMonitor(
            MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST),
            MDT_EFFECTIVE_DPI,
            &mut x,
            &mut y,
        )
    };
    SIZE * x.max(96) as f64 / 96.0
}

/// Windows' "Animation effects" are on.
fn animations() -> bool {
    let mut on = windows::core::BOOL(1);
    // SAFETY: the out value is a BOOL, as this parameter asks.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut _),
            Default::default(),
        )
    };
    on.as_bool()
}

impl Arrow {
    /// None when Windows gives no window for it: the agent works without.
    pub fn start(color: [u8; 3]) -> Option<Arrow> {
        let shared = Arc::new(Shared {
            stage: Mutex::new(Stage::default()),
            wake: Condvar::new(),
            clock: Instant::now(),
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let theirs = shared.clone();
        std::thread::Builder::new()
            .name("freefall-arrow".into())
            .spawn(move || {
                let pane = Pane::new();
                let _ = tx.send(pane.is_some());
                if let Some(pane) = pane {
                    live(&theirs, pane, &Paint::new(color));
                }
            })
            .ok()?;
        rx.recv().ok()?.then_some(Arrow(shared))
    }

    fn with<T>(&self, f: impl FnOnce(&mut Stage, f64) -> T) -> Option<T> {
        let mut stage = self.0.stage.lock().ok()?;
        let out = f(&mut stage, self.0.clock.elapsed().as_secs_f64());
        self.0.wake.notify_one();
        Some(out)
    }

    /// Answers how long the arrow is on its way.
    pub fn show(&self, what: Show) -> Duration {
        let at = pointer();
        let seconds = self.with(|stage, now| match what {
            Show::Busy => {
                stage.still = !animations();
                stage.busy(at, scale(at), now);
                0.0
            }
            Show::At(to) => stage.go(to, at, scale(to), now),
            Show::Rest { done } => {
                stage.rest(done, now);
                0.0
            }
        });
        Duration::from_secs_f64(seconds.unwrap_or(0.0))
    }

    /// Go along with what is posted now, when it is a drag.
    pub fn along(&self, events: &[PlannedEvent]) {
        let path = arrow::drag_path(events);
        if !path.is_empty() {
            self.with(|stage, now| stage.drag(path, now));
        }
    }
}

/// The window, and the picture it was last given.
struct Pane {
    window: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    size: [i32; 2],
    visible: bool,
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the default for every message.
    unsafe { DefWindowProcW(h, msg, wparam, lparam) }
}

impl Pane {
    fn new() -> Option<Pane> {
        // SAFETY: a window class and a window of this thread; results are checked.
        unsafe {
            let module = HINSTANCE(GetModuleHandleW(None).ok()?.0);
            let class = w!("FreefallArrow");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module,
                lpszClassName: class,
                ..Default::default()
            });
            let window = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Freefall"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module),
                None,
            )
            .ok()?;
            // An arrow the agent could see would be in its own way.
            SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).ok()?;
            let dc = CreateCompatibleDC(None);
            (!dc.is_invalid()).then_some(Pane {
                window,
                dc,
                bitmap: HBITMAP::default(),
                bits: std::ptr::null_mut(),
                size: [0; 2],
                visible: false,
            })
        }
    }

    /// A bitmap at least this big, in steps, so a flight does not make one for every picture.
    fn room(&mut self, size: [i32; 2]) -> Option<()> {
        if size[0] <= self.size[0] && size[1] <= self.size[1] {
            return Some(());
        }
        let size = [0, 1].map(|i| (size[i].max(self.size[i]) + 255) / 256 * 256);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size[0],
                biHeight: -size[1], // the top row first
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: a fresh bitmap takes the place of the old one in our own DC,
        // which is then no longer in use and can go.
        unsafe {
            let bitmap = CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            SelectObject(self.dc, HGDIOBJ(bitmap.0));
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
            self.bitmap = bitmap;
        }
        self.bits = bits as *mut u32;
        self.size = size;
        Some(())
    }

    fn put(&mut self, c: &Canvas, alpha: f64) -> Option<()> {
        self.room(c.size)?;
        let (w, across) = (c.size[0] as usize, self.size[0] as usize);
        for (y, row) in c.pixels.chunks_exact(w).enumerate() {
            // SAFETY: `room` made the bitmap at least as wide and as high as
            // the picture; GDI does not touch it between two updates.
            unsafe { std::ptr::copy_nonoverlapping(row.as_ptr(), self.bits.add(y * across), w) };
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: (alpha * 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        // SAFETY: every pointer is to a local that outlives the call.
        unsafe {
            UpdateLayeredWindow(
                self.window,
                None,
                Some(&POINT {
                    x: c.origin[0],
                    y: c.origin[1],
                }),
                Some(&SIZE {
                    cx: c.size[0],
                    cy: c.size[1],
                }),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .ok()?;
            if !self.visible {
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    self.window,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                self.visible = true;
            }
        }
        Some(())
    }

    fn hide(&mut self) {
        if std::mem::take(&mut self.visible) {
            // SAFETY: our own window.
            let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        // SAFETY: our own objects; the window goes with the thread.
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
        }
    }
}

/// Runs until the process ends.
fn live(shared: &Shared, mut pane: Pane, paint: &Paint) {
    let mut last = None;
    loop {
        let mut msg = MSG::default();
        // SAFETY: the message loop of this thread's one window.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        let Ok(mut stage) = shared.stage.lock() else { return };
        if !stage.shown() {
            drop(stage);
            pane.hide();
            last = None;
            let Ok(stage) = shared.stage.lock() else { return };
            if !stage.shown() && shared.wake.wait_timeout(stage, Duration::from_millis(500)).is_err() {
                return;
            }
            continue;
        }
        let at = pointer();
        let scene = stage.at(at, scale(at), shared.clock.elapsed().as_secs_f64());
        drop(stage);
        let Some(scene) = scene else { continue };
        if last.as_ref() != Some(&scene) {
            pane.put(&arrow::paint(&scene, paint, scale(scene.tip)), scene.alpha);
            last = Some(scene);
        }
        // One picture for each the screen shows. Where Windows cannot say, a pause.
        // SAFETY: no arguments.
        if unsafe { DwmFlush() }.is_err() {
            std::thread::sleep(Duration::from_millis(16));
        }
    }
}

//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode, and off every program the user
//! keeps from it in free mode, where the user's pointer also goes right back
//! (`keys::Mouse`); what the agent holds is tracked and released (`keys::drive`, `Input::release_all`).

use std::time::Duration;

use freefall_client_core::backend::{Input, Show};
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::{TargetBinding, Veil};
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEEVENTF_MOVE, MOUSEINPUT, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GUITHREADINFO, GetAncestor, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics,
    GetWindowThreadProcessId, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SetForegroundWindow, WindowFromPoint,
};

use super::arrow::Arrow;
use super::shape::Shape;
use super::{monitor, probe};
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Mouse, Place, Record};
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
    /// Free mode: where input may go is said by this instead of a target.
    free: Option<Veil>,
    arrow: Option<Arrow>,
    /// Free mode: the user's pointer, while the agent has it.
    mouse: Mouse,
    /// Free mode: the last press of this request that was handed to a window.
    handed: Option<Vec<PlannedEvent>>,
    /// Free mode: the look of the user's pointer.
    shape: Option<Shape>,
}

/// Free mode: what is at a point, for `keys::require_allowed`.
fn place(veil: &Veil, x: f64, y: f64) -> Place {
    let Some((pid, class, program)) = probe::at(x, y) else {
        return Place::Barred;
    };
    if veil.bars(program.as_deref()) {
        return Place::Barred;
    }
    let front = probe::front().is_some_and(|(p, _)| p == pid);
    if front || winlist::is_shell(program.as_deref(), &class) {
        Place::Front
    } else {
        Place::Behind
    }
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// topmost window. Each candidate must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: plain queries; the result is checked before use.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: as above.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The window that takes all of this as messages, so that the user's pointer
/// stays out of it and both work at the same time: a browser's, or that of a
/// program built on one. Others ask Windows where the pointer is.
fn takes_messages(events: &[PlannedEvent]) -> Option<TargetBinding> {
    let (mut at, mut window) = (None, None);
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => at = Some((*x, *y)),
            PlannedEvent::MouseDown { .. } | PlannedEvent::MouseUp { .. } | PlannedEvent::Scroll { .. } => {
                let (x, y) = at?;
                let (pid, class, _) = probe::at(x, y)?;
                if !class.starts_with("Chrome_WidgetWin") || window.is_some_and(|w| w != pid) {
                    return None;
                }
                window = Some(pid);
            }
            PlannedEvent::Sleep { .. } => {}
            _ => return None,
        }
    }
    let pid = window?;
    Some(TargetBinding {
        pid,
        start_time: probe::start_time(pid)?,
    })
}

fn cursor() -> POINT {
    let mut at = POINT::default();
    // SAFETY: a plain read; the corner when there is no pointer to read.
    let _ = unsafe { GetCursorPos(&mut at) };
    at
}

/// Send what the agent does with the mouse and give the user theirs back.
/// Answers how many of `records` went out.
fn send_and_give_back(mouse: &mut Mouse, records: &[Record], screen: keys::VirtualScreen) -> usize {
    if !mouse.drags() && records.iter().any(|r| matches!(r, Record::Mouse { .. })) {
        // Right after the screen was drawn, so the pointer is back before it is
        // drawn again: otherwise it flickers.
        // SAFETY: no arguments.
        let _ = unsafe { DwmFlush() };
    }
    let at = cursor();
    let all = mouse.borrow(records, [at.x, at.y], screen);
    let back = all.len() > records.len();
    let sent = send(&all);
    if sent < all.len() && back {
        send(&all[records.len()..]);
    }
    sent.min(records.len())
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

/// Bring the window at a point to the front, as a click on it would, without
/// the click. Windows lets only the program that had the last input do that: a
/// move of no distance makes it this one.
fn bring_forward(x: f64, y: f64) -> bool {
    let point = POINT {
        x: x.floor() as i32,
        y: y.floor() as i32,
    };
    // SAFETY: plain queries and a request on a window that may be gone by now.
    let root = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
    if root.0.is_null() {
        return false;
    }
    send(&[Record::Mouse {
        dx: 0,
        dy: 0,
        data: 0,
        flags: MOUSEEVENTF_MOVE.0,
    }]);
    for _ in 0..10 {
        // SAFETY: as above.
        let front = unsafe {
            let _ = SetForegroundWindow(root);
            std::thread::sleep(Duration::from_millis(30));
            GetForegroundWindow()
        };
        if probe::pid_of(front) == probe::pid_of(root) {
            return true;
        }
    }
    false
}

impl WinInput {
    pub fn new(free: Option<Veil>, arrow: Option<Arrow>) -> WinInput {
        WinInput {
            shape: free.as_ref().map(|_| Shape::start()),
            held: Held::default(),
            free,
            arrow,
            mouse: Mouse::default(),
            handed: None,
        }
    }

    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(veil) = &self.free {
            let cursor = cursor();
            let behind = std::cell::Cell::new(None);
            let place = |x: f64, y: f64| {
                let p = place(veil, x, y);
                if p == Place::Behind {
                    behind.set(Some((x, y)));
                }
                p
            };
            let allowed = keys::require_allowed(events, (cursor.x as f64, cursor.y as f64), &place, &|| {
                probe::front().is_some_and(|(_, name)| !veil.bars(Some(&name)))
            });
            if let Err(why) = allowed {
                // A click on a window that shows behind the one in front: the
                // window comes first, and the click once the brain has seen it.
                return Err(match behind.get() {
                    Some((x, y)) if why.starts_with("not_in_front") && bring_forward(x, y) => {
                        "came_to_front: that window was behind, and is in front now".into()
                    }
                    _ => why,
                });
            }
            // The same press again: the first one did nothing, as in a window's
            // title bar, or when the page lets Windows do the dragging. That
            // takes the real pointer.
            let presses = events.iter().any(|e| matches!(e, PlannedEvent::MouseDown { .. }));
            let again = presses && self.handed.as_deref() == Some(events);
            self.handed = None;
            if let Some(window) = takes_messages(events).filter(|_| !again && self.held.is_empty()) {
                self.handed = presses.then(|| events.to_vec());
                self.shape.iter().for_each(|s| s.step(window.pid));
                let done = background(events, window);
                self.shape.iter().for_each(Shape::stepped);
                self.give_back();
                return done;
            }
            if events
                .iter()
                .any(|e| matches!(e, PlannedEvent::MouseMove { .. } | PlannedEvent::MouseDown { .. }))
            {
                // SAFETY: GetAsyncKeyState only reads key state.
                let down = |vk| unsafe { GetAsyncKeyState(vk as i32) } < 0;
                let mine = self.held.names().iter().any(|n| n.starts_with("mouse_"));
                // A click of theirs is over in a moment: worth waiting for.
                for _ in 0..40 {
                    if keys::button_guard(&down, mine).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                keys::button_guard(&down, mine)?;
            }
        } else if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            // SAFETY: a plain read; the result is checked before use.
            let (cursor, front) = (cursor(), unsafe { GetForegroundWindow() });
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, layout) = screen_and_layout();
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let user_input = monitor::user_input_count;
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let free = self.free.clone();
        let on_target = |w: isize| match &free {
            Some(veil) => !veil.bars(probe::program(probe::owner_of(HWND(w as *mut _)).0).as_deref()),
            None => target.is_none_or(|t| owned_by(HWND(w as *mut _), t)),
        };
        let (mouse, own) = (&mut self.mouse, self.free.is_some());
        let mut send = |records: &[Record]| match own {
            true => send_and_give_back(mouse, records, screen),
            false => send(records),
        };
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut send,
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &mut |ms, held| {
                std::thread::sleep(Duration::from_millis(ms));
                watch.check(held)
            },
        )?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn show(&mut self, what: Show) -> Duration {
        if let Show::Rest { .. } = what {
            self.handed = None;
            self.give_back();
            self.shape.iter().for_each(Shape::rest);
        }
        self.arrow.as_ref().map_or(Duration::ZERO, |a| a.show(what))
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        let events = &keys::by_hand(events)[..];
        if let Some(arrow) = &self.arrow {
            arrow.along(events);
        }
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn pointer(&self) -> Option<[f64; 2]> {
        let mut at = POINT::default();
        // SAFETY: a valid out pointer.
        unsafe { GetCursorPos(&mut at) }.ok()?;
        Some([f64::from(at.x), f64::from(at.y)])
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    /// The user's pointer, from where a bare move left it, unless they have
    /// taken it themselves.
    fn give_back(&mut self) {
        let at = cursor();
        if self.mouse.left_alone([at.x, at.y]) {
            let back = self.mouse.give_back(screen_and_layout().0);
            send(back.as_slice());
        }
    }

    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, layout) = screen_and_layout();
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        let sent = match self.free {
            Some(_) => send_and_give_back(&mut self.mouse, &records, screen),
            None => send(&records),
        };
        if sent < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}

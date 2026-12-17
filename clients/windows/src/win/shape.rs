//! Keeps the look of the user's pointer theirs while the agent works in the
//! window under it. What it should look like is decided in [`crate::look`].

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GetCursorInfo, GetWindowThreadProcessId, HCURSOR, PostMessageW, SetCursor,
    WM_MOUSEMOVE, WindowFromPoint,
};

use super::{monitor, probe};
use crate::background;
use crate::look::{self, Do, Look, Seen};

/// How long it goes on after the agent's request.
const AFTER: Duration = Duration::from_millis(1500);
/// Between two looks at it: shorter than a screen needs to draw itself.
const EVERY: Duration = Duration::from_millis(1);

struct Kept {
    look: Look,
    pid: u32,
    until: Option<Instant>,
    /// The request is over, and the window has heard where the user's mouse is.
    told: bool,
}

#[derive(Clone, Default)]
pub struct Shape(Arc<(Mutex<Option<Kept>>, Condvar)>);

fn lock(m: &Mutex<Option<Kept>>) -> MutexGuard<'_, Option<Kept>> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The pointer as it is on the screen; `None` while it is hidden, as when somebody types.
fn seen(pid: u32) -> Option<Seen> {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: a plain read into a struct whose size is set.
    unsafe { GetCursorInfo(&mut info) }.ok()?;
    let shown = info.flags == CURSOR_SHOWING && !info.hCursor.is_invalid();
    shown.then(|| Seen {
        at: [info.ptScreenPos.x, info.ptScreenPos.y],
        look: info.hCursor.0 as isize,
        // SAFETY: a plain query.
        over: probe::pid_of(unsafe { WindowFromPoint(info.ptScreenPos) }) == pid,
        pressed: monitor::user_input_count(),
    })
}

/// Only the thread whose window is under the pointer may change its look, so
/// this one joins that thread's input. It stays joined while the agent works:
/// when it leaves, the pointer gets the look that thread wants.
#[derive(Default)]
struct Joined(u32);

impl Joined {
    fn put_back(&mut self, at: POINT, look: isize) {
        // SAFETY: plain queries and a call on a cursor that was on the screen; a
        // thread or a cursor that is gone by now makes them fail, and nothing else.
        unsafe {
            let theirs = GetWindowThreadProcessId(WindowFromPoint(at), None);
            if theirs != self.0 {
                self.leave();
                if theirs == 0 || !AttachThreadInput(GetCurrentThreadId(), theirs, true).as_bool() {
                    return;
                }
                self.0 = theirs;
            }
            SetCursor(Some(HCURSOR(look as *mut _)));
        }
    }

    fn leave(&mut self) {
        let theirs = std::mem::take(&mut self.0);
        if theirs != 0 {
            // SAFETY: undoes the join above; fails when that thread is gone.
            let _ = unsafe { AttachThreadInput(GetCurrentThreadId(), theirs, false) };
        }
    }
}

/// Say to the window under the pointer where the user's mouse is.
fn tell(at: POINT) {
    // SAFETY: GetAsyncKeyState only reads key state.
    if [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .iter()
        .any(|b| unsafe { GetAsyncKeyState(b.0 as i32) } < 0)
    {
        return; // they drag something: the window hears of that from them
    }
    let mut client = at;
    // SAFETY: plain queries, and a message that says where the mouse is.
    unsafe {
        let under = WindowFromPoint(at);
        let _ = ScreenToClient(under, &mut client);
        let _ = PostMessageW(
            Some(under),
            WM_MOUSEMOVE,
            WPARAM(0),
            LPARAM(background::point_lparam(client.x, client.y)),
        );
    }
}

impl Shape {
    pub fn start() -> Shape {
        let shape = Shape::default();
        let mine = shape.clone();
        std::thread::spawn(move || mine.watch());
        shape
    }

    /// The agent is about to hand something to a window of this program.
    pub fn step(&self, pid: u32) {
        let mut kept = lock(&self.0.0);
        match kept.as_mut().filter(|k| k.pid == pid) {
            Some(k) => {
                k.look.step();
                (k.until, k.told) = (None, false);
            }
            None => {
                *kept = seen(pid).map(|s| Kept {
                    look: Look::new(s),
                    pid,
                    until: None,
                    told: false,
                })
            }
        }
        self.0.1.notify_one();
    }

    pub fn stepped(&self) {
        if let Some(k) = lock(&self.0.0).as_mut() {
            k.look.stepped(Instant::now());
        }
    }

    /// The agent's request is over.
    pub fn rest(&self) {
        if let Some(k) = lock(&self.0.0).as_mut() {
            (k.until, k.told) = (Some(Instant::now() + AFTER), false);
        }
    }

    fn watch(&self) {
        let mut joined = Joined::default();
        loop {
            let mut kept = lock(&self.0.0);
            let Some(k) = kept.as_mut() else {
                joined.leave();
                drop(self.0.1.wait(kept));
                continue;
            };
            let now = Instant::now();
            let over = k.until.is_some_and(|t| now > t);
            if let Some(s) = seen(k.pid) {
                let at = POINT { x: s.at[0], y: s.at[1] };
                if !s.over {
                    joined.leave();
                } else if over && !k.told {
                    k.look.let_go(now);
                }
                match k.look.see(s, now) {
                    Do::Nothing => {}
                    Do::Look(look) => joined.put_back(at, look),
                    Do::Tell => tell(at),
                }
            }
            if over && k.told {
                *kept = None;
            } else if over {
                // The window's own idea of the look is next, and it is right again.
                (k.until, k.told) = (Some(now + look::THEIRS), true);
            }
            drop(kept);
            std::thread::sleep(EVERY);
        }
    }
}

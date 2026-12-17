//! Whose look the pointer on the screen has, pure (`win::shape` does the rest).
//!
//! A browser that is handed the agent's clicks and drags thinks its mouse is
//! where the agent is, and gives the one pointer there is the look for that
//! place: a hand, or a closed one in a drag. The user's pointer is not there.
//! So what it looks like is decided by what the user does, and by nothing else.

use std::time::{Duration, Instant};

/// A page answers the agent's last step a little later.
const ECHO: Duration = Duration::from_millis(150);
/// What the user does changes the look within this.
pub const THEIRS: Duration = Duration::from_millis(250);

/// What is on the screen at one moment.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    pub at: [i32; 2],
    /// The cursor's handle, as a number.
    pub look: isize,
    /// Over a window of the program the agent works in.
    pub over: bool,
    /// How often the user has pressed or scrolled.
    pub pressed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    Nothing,
    /// Give the pointer this look again.
    Look(isize),
    /// Tell the window under the pointer where the user's mouse is: it has
    /// heard only of the agent's since.
    Tell,
}

#[derive(Clone, Copy, Debug)]
pub struct Look {
    last: Seen,
    /// The agent is at a step, or the page may still be answering it; `None`
    /// while the step goes on.
    agent: Option<Instant>,
    /// The user did something while the agent was at it.
    meanwhile: bool,
    /// Until then a new look is the answer to what the user did.
    theirs: Option<Instant>,
}

impl Look {
    /// What the pointer looks like before the agent's first step.
    pub fn new(seen: Seen) -> Look {
        Look {
            last: seen,
            agent: None,
            meanwhile: false,
            theirs: None,
        }
    }

    pub fn step(&mut self) {
        self.agent = None;
    }

    pub fn stepped(&mut self, now: Instant) {
        self.agent = Some(now + ECHO);
    }

    /// The agent is done: the window hears where the user's mouse is, and what
    /// it answers is right.
    pub fn let_go(&mut self, now: Instant) {
        (self.agent, self.meanwhile) = (Some(now), true);
    }

    pub fn see(&mut self, seen: Seen, now: Instant) -> Do {
        let acted = seen.at != self.last.at || seen.pressed != self.last.pressed;
        let kept = self.last.look;
        self.last = Seen { look: kept, ..seen };
        if !seen.over {
            // Another program's window: the agent has no part in its look.
            self.last.look = seen.look;
            self.meanwhile |= acted;
            return Do::Nothing;
        }
        if acted {
            self.theirs = Some(now + THEIRS);
        }
        if self.agent.is_none_or(|t| now < t) {
            self.meanwhile |= acted;
        } else if std::mem::take(&mut self.meanwhile) {
            self.theirs = Some(now + THEIRS);
            return Do::Tell;
        } else if self.theirs.is_some_and(|t| now < t) {
            self.last.look = seen.look;
        }
        match seen.look == self.last.look {
            true => Do::Nothing,
            false => Do::Look(self.last.look),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARROW: isize = 1;
    const HAND: isize = 2;
    const TEXT: isize = 3;

    fn seen(x: i32, look: isize) -> Seen {
        Seen {
            at: [x, 0],
            look,
            over: true,
            pressed: 0,
        }
    }

    fn at(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }

    #[test]
    fn what_the_agent_does_never_changes_it() {
        let t = Instant::now();
        let mut l = Look::new(seen(5, ARROW));
        l.step();
        assert_eq!(l.see(seen(5, HAND), t), Do::Look(ARROW), "during a drag");
        l.stepped(at(t, 300));
        assert_eq!(
            l.see(seen(5, HAND), at(t, 400)),
            Do::Look(ARROW),
            "the page's late answer"
        );
        assert_eq!(l.see(seen(5, ARROW), at(t, 2000)), Do::Nothing);
        assert_eq!(l.see(seen(5, TEXT), at(t, 2100)), Do::Look(ARROW), "between two steps");
    }

    #[test]
    fn what_the_user_does_changes_it() {
        let t = Instant::now();
        let mut l = Look::new(seen(5, ARROW));
        l.stepped(t);
        assert_eq!(l.see(seen(9, ARROW), at(t, 1000)), Do::Nothing);
        assert_eq!(l.see(seen(9, HAND), at(t, 1050)), Do::Nothing, "they went over a link");
        l.step();
        assert_eq!(l.see(seen(9, TEXT), at(t, 1300)), Do::Look(HAND), "and it stays theirs");
        // Scrolling moves the page under a mouse that does not move.
        l.stepped(at(t, 1300));
        let scrolled = Seen {
            pressed: 1,
            ..seen(9, ARROW)
        };
        assert_eq!(l.see(scrolled, at(t, 2000)), Do::Nothing);
    }

    #[test]
    fn moved_while_the_agent_is_at_it_the_window_is_told_after() {
        let t = Instant::now();
        let mut l = Look::new(seen(5, ARROW));
        l.step();
        assert_eq!(l.see(seen(9, HAND), t), Do::Look(ARROW));
        l.stepped(at(t, 100));
        assert_eq!(l.see(seen(9, HAND), at(t, 200)), Do::Look(ARROW));
        assert_eq!(l.see(seen(9, HAND), at(t, 260)), Do::Tell);
        assert_eq!(
            l.see(seen(9, TEXT), at(t, 300)),
            Do::Nothing,
            "the answer for where they are"
        );
        assert_eq!(l.see(seen(9, HAND), at(t, 900)), Do::Look(TEXT));
    }

    #[test]
    fn when_the_agent_is_done_the_window_decides_again() {
        let t = Instant::now();
        let mut l = Look::new(seen(5, ARROW));
        l.stepped(t);
        l.let_go(at(t, 1500));
        assert_eq!(l.see(seen(5, HAND), at(t, 1500)), Do::Tell);
        assert_eq!(l.see(seen(5, TEXT), at(t, 1520)), Do::Nothing);
    }

    #[test]
    fn over_another_program_it_is_left_alone() {
        let t = Instant::now();
        let mut l = Look::new(seen(5, ARROW));
        l.step();
        let away = Seen {
            over: false,
            ..seen(50, TEXT)
        };
        assert_eq!(l.see(away, t), Do::Nothing);
        assert_eq!(l.see(away, at(t, 10)), Do::Nothing);
    }
}

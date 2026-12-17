//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|drive] [--private NAME] [--seconds N]
//!                  [--stay [--ask]] [--whole [--never "A|B"] [--only "A|B"]]
//!                  [--no-frame] [--arrow RRGGBB]
//!                  [--free --whole --stay --ask [--never ..] [--only ..] [--hands-off "A|B"]
//!                  [--reserved "Control+T|.."]]
//! ```
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. A headless client denies every confirmation, unless the program that
//! started it asks the user (`--ask`): then each one goes out as a line
//! `ask ID SUMMARY`, and `yes ID` or `no ID` on stdin answers it. Nobody on
//! stdin is a no.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use crate::backend::{Backends, Show};
use crate::fakes;
use crate::privacy::{CaptureScope, TargetBinding, Veil, private_display};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::safety::ConfirmPolicy;
use crate::session::{Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// Stay connected with no task of its own, so another agent can work
    /// through the brain (`freefall mcp`), until Esc twice or the app closes.
    pub stay: bool,
    /// Confirmations go to the program that started the client.
    pub ask: bool,
    /// With `--private`: the picture holds the whole display, without the
    /// programs named here. Commands still reach only the private app.
    pub whole: Option<Veil>,
    /// The agent uses the whole screen with the user's own pointer and
    /// keyboard (drive mode). This is the consent: the program that passes it
    /// has asked the user, answers confirmations and shows what goes on.
    pub free: bool,
    /// With `--free`: combinations it never presses (`Control+T`).
    pub reserved: Vec<Vec<String>>,
    /// The frame Windows draws around what is being captured. Off only for a
    /// program that shows in its own way that the screen is shared.
    pub frame: bool,
    /// Show the user where the agent acts, with an arrow of this colour.
    pub arrow: Option<[u8; 3]>,
}

/// `RRGGBB`, with or without a `#` before it.
fn color(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

fn names(list: &str) -> Vec<String> {
    list.split('|')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        stay: false,
        ask: false,
        whole: None,
        free: false,
        reserved: Vec::new(),
        frame: true,
        arrow: None,
    };
    let mut veil = Veil::default();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" => a.private = Some(value()?),
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--stay" => a.stay = true,
            "--ask" => a.ask = true,
            "--whole" => a.whole = Some(Veil::default()),
            "--no-frame" => a.frame = false,
            "--arrow" => a.arrow = Some(color(&value()?).ok_or("--arrow needs a colour, for example FF7246")?),
            "--never" => veil.never = names(&value()?),
            "--only" => veil.only = Some(names(&value()?)),
            "--free" => a.free = true,
            "--reserved" => {
                a.reserved = names(&value()?)
                    .iter()
                    .map(|c| crate::lines::same_keys(c.split('+')))
                    .collect()
            }
            "--hands-off" => veil.hands_off = names(&value()?),
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // Drive is reached through --free only, whose caller has the user's
    // consent and their answers. On its own it has neither.
    if a.mode == Mode::Drive {
        return Err("drive mode needs the app's consent flow, which this headless client does not have".into());
    }
    if a.free {
        if a.private.is_some() || a.mode != Mode::DryRun {
            return Err("--free has no --private app and no --mode of its own".into());
        }
        if !(a.stay && a.ask && a.whole.is_some()) {
            return Err("--free goes with --whole, --stay and --ask".into());
        }
        a.mode = Mode::Drive;
    } else if !veil.hands_off.is_empty() || !a.reserved.is_empty() {
        return Err("--hands-off and --reserved go with --free".into());
    }
    // Background acts only on a bound app, and only --private binds one: a full
    // screen session would answer every acting line with no_target_app (#1155).
    if a.mode == Mode::Background && a.private.is_none() {
        return Err("background mode acts on one app: add --private APP, for example --private notepad".into());
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    if a.stay && a.text.is_some() {
        return Err("--stay waits for another agent's commands; leave out --text".into());
    }
    if a.ask && !a.stay {
        return Err("--ask goes with --stay".into());
    }
    if a.whole.is_some() {
        if a.private.is_none() && !a.free {
            return Err("--whole goes with --private NAME, the app it acts in".into());
        }
        a.whole = Some(veil);
    } else if veil != Veil::default() {
        return Err("--never and --only go with --whole".into());
    }
    Ok(a)
}

pub const USAGE: &str = "usage: --fake [--brain URL] [--text TEXT] [--mode dry-run|background|guide] [--private NAME] [--seconds N] [--stay [--ask]] [--whole [--never \"A|B\"] [--only \"A|B\"]] [--no-frame] [--arrow RRGGBB] [--free --whole --stay --ask [--hands-off \"A|B\"] [--reserved \"Control+T\"]]";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    exit_code(run_with_output(client_name, &a, backends, RunHooks::fake(), |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
}

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target and no user input.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    cfg.mode = a.mode;
    if a.ask {
        cfg.confirm = ConfirmPolicy::Ask;
    }
    cfg.whole = a.whole.is_some();
    cfg.free = a.free;
    cfg.reserved = a.reserved.clone();
    cfg.drive_consent = a.free;
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if cfg.platform.as_deref() == Some("windows") {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => private_display(hooks.target, displays, &backends.capture.windows())
                    .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    }
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    let created = c.start(Duration::from_secs(5))?;
    output(format!("session {} with {}", created.session, created.brain));
    let sent = c.capture_once()?;
    for line in log_lines("capture", c.log.drain(..)) {
        output(line);
    }
    if !sent {
        // A refused first capture (Private-mode plan or guard) used to leave
        // no trace: the run exited 0 with nothing on screen (#793).
        output("first capture sent no frame".into());
    }
    let outcome = match &a.text {
        None if a.stay => stay_connected(&mut c, &mut output, a.ask.then(answers_on_stdin), refresh(a.free)),
        None => {
            output("no --text: connection check only".into());
            Ok(())
        }
        Some(text) => {
            c.send_text(text)?;
            let start = Instant::now();
            wait_for_task(&mut c, Duration::from_secs(a.seconds), || start.elapsed())
        }
    };
    // Exit: let go of anything the agent still holds (the Drop does it too,
    // for error paths; this one reports what was released).
    let released = c.release_input();
    for line in c.take_lines() {
        output(line);
    }
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    // Windows Background input refusals, one hint per command (public #900).
    for hint in c.refusal_hints() {
        output(hint);
    }
    // The rest of the session log: capture refusals, brain errors,
    // confirmations and release failures (public #907, #806).
    for line in log_lines("log", c.log.drain(..)) {
        output(line);
    }
    outcome
}

/// How often the brain gets a new frame. With the whole screen in hand every
/// press can bring something new to the front.
fn refresh(free: bool) -> Duration {
    Duration::from_millis(if free { 500 } else { 1000 })
}

/// Answer the brain until the user presses Esc twice or the Private-mode app
/// closes, sending a frame every `refresh`. Lines go out as they come, and
/// nothing piles up over a long session.
fn stay_connected<T: Transport>(
    c: &mut Client<T>,
    output: &mut impl FnMut(String),
    answers: Option<Receiver<Word>>,
    refresh: Duration,
) -> Result<(), String> {
    let mut last_frame = Instant::now();
    loop {
        c.poll_user()?;
        for (id, summary) in c.take_asked() {
            output(format!("ask {id} {}", summary.replace(['\r', '\n'], " ")));
        }
        if let Some(answers) = &answers {
            loop {
                match answers.try_recv() {
                    Ok(Word::Answer(id, yes)) => c.answer_confirm(&id, yes)?,
                    Ok(Word::Show(what)) => c.show(what),
                    Err(TryRecvError::Empty) => break,
                    // The program that asks is gone, and with it the user's
                    // window on all this.
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
        }
        if !c.stopped() {
            c.pump(Duration::from_millis(100))?;
        }
        for line in c.take_lines() {
            output(line);
        }
        if c.stopped() {
            return Ok(());
        }
        if last_frame.elapsed() >= refresh {
            c.capture_once()?;
            last_frame = Instant::now();
        }
        if let Some(why) = c.capture_ended() {
            return Err(format!("stopped sharing: {why}"));
        }
    }
}

/// What the program that started the client says on stdin.
#[derive(Debug, PartialEq)]
enum Word {
    /// `yes ID` or `no ID`.
    Answer(String, bool),
    /// For the arrow: `busy` when a request begins, `done` when the agent has
    /// answered it, `rest` when it ended in another way.
    Show(Show),
}

/// The lines from the program that started the client.
/// Anything else is ignored; the channel closes with stdin.
fn answers_on_stdin() -> Receiver<Word> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if let Some(word) = parse_word(&line)
                && tx.send(word).is_err()
            {
                break;
            }
        }
    });
    rx
}

fn parse_word(line: &str) -> Option<Word> {
    match line.trim() {
        "busy" => return Some(Word::Show(Show::Busy)),
        "done" => return Some(Word::Show(Show::Rest { done: true })),
        "rest" => return Some(Word::Show(Show::Rest { done: false })),
        _ => {}
    }
    let (word, id) = line.trim().split_once(' ')?;
    match word {
        "yes" => Some(Word::Answer(id.trim().to_string(), true)),
        "no" => Some(Word::Answer(id.trim().to_string(), false)),
        _ => None,
    }
}

/// Session log lines for the terminal, each with `prefix`. A run whose
/// target stays hidden logs the same refusal on every capture, so repeats
/// in a row print once with a count.
pub fn log_lines(prefix: &str, log: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for line in log {
        match runs.last_mut() {
            Some((last, n)) if *last == line => *n += 1,
            _ => runs.push((line, 1)),
        }
    }
    runs.into_iter()
        .map(|(line, n)| match n {
            1 => format!("{prefix}: {line}"),
            n => format!("{prefix}: {line} (x{n})"),
        })
        .collect()
}

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        if let Some(BrainEvent::TaskUpdated(t)) = event {
            match t.state.as_str() {
                "done" => return Ok(()),
                "stopped" => return Err("task stopped".into()),
                _ => {}
            }
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    Err(TASK_TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_prefix_each_line_and_count_repeats() {
        // public #907: a hidden Private-mode target logs one refusal per
        // capture; the exit print says it once with a count.
        let log = [
            "no frame: NoTargetWindow",
            "no frame: NoTargetWindow",
            "brain error x: y",
            "no frame: NoTargetWindow",
        ];
        assert_eq!(
            log_lines("log", log.map(String::from)),
            [
                "log: no frame: NoTargetWindow (x2)",
                "log: brain error x: y",
                "log: no frame: NoTargetWindow",
            ]
        );
        assert!(log_lines("capture", Vec::new()).is_empty());
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn free_is_the_only_way_to_drive_and_needs_somebody_to_ask() {
        let free = ["--free", "--whole", "--stay", "--ask"];
        let a = parse_args(&s(
            &[&free[..], &["--never", "KeePass", "--hands-off", "SpaleVoice"]].concat()
        ))
        .unwrap();
        assert!(a.free && a.mode == Mode::Drive);
        let veil = a.whole.unwrap();
        assert!(veil.hides(Some("keepass.exe")) && veil.bars(Some("keepass.exe")));
        assert!(
            !veil.hides(Some("SpaleVoice.exe")) && veil.bars(Some("SpaleVoice.exe")),
            "seen, not touched"
        );
        assert!(!veil.bars(Some("chrome.exe")) && veil.bars(None));
        for i in 1..free.len() {
            let mut without = free.to_vec();
            without.remove(i);
            assert!(parse_args(&s(&without)).is_err(), "{without:?}");
        }
        for more in [["--private", "Excel"], ["--mode", "background"]] {
            assert!(parse_args(&s(&[&free[..], &more].concat())).is_err(), "{more:?}");
        }
        assert!(parse_args(&s(&["--private", "Excel", "--whole", "--hands-off", "A"])).is_err());
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget));
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn staying_runs_commands_until_escape_twice() {
        use crate::protocol::{encode, ev};
        use crate::safety::{UserEvent, UserEventKind};
        use crate::transport::mem_pair;
        use serde_json::json;

        let (transport, mut brain) = mem_pair();
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("test");
        cfg.mode = Mode::Background;
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: FAKE_TARGET,
            name: "Fixture".into(),
        };
        let mut c = Client::new(cfg, transport, backends);
        let created = json!({"session": "s_1", "brain": "test"});
        brain
            .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
            .unwrap();
        c.start(Duration::from_secs(1)).unwrap();
        c.capture_once().unwrap();
        // A finished task does not end the session; a second one still runs.
        for (i, id) in ["c_1", "c_2"].iter().enumerate() {
            let cmds = json!({"cmds": [{"cmd_id": id, "line": "click 10 10", "frame_seq": 1, "mode": "background"}]});
            brain
                .send_text(encode(ev::COMMANDS, Some("s_1"), 1.0, i as u64 * 2 + 2, &cmds))
                .unwrap();
            let done = json!({"task_id": i + 1, "state": "done", "title": "test"});
            brain
                .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 * 2 + 3, &done))
                .unwrap();
        }
        let mut polls = 0;
        c.set_user_monitor(Box::new(move || {
            polls += 1;
            let esc = |t| UserEvent {
                kind: UserEventKind::KeyDown { escape: true },
                tag: 0,
                t,
            };
            if polls == 12 {
                vec![esc(1.0), esc(1.3)]
            } else {
                Vec::new()
            }
        }));
        let mut lines = Vec::new();
        assert_eq!(
            stay_connected(&mut c, &mut |l| lines.push(l), None, refresh(false)),
            Ok(())
        );
        assert!(c.stopped());
        assert!(
            lines[0].starts_with("c_1 ok=true") && lines[1].starts_with("c_2 ok=true"),
            "{lines:?}"
        );
        assert!(c.results.is_empty(), "nothing piles up");
        assert!(*h.grabs.borrow() >= 1);
    }

    #[test]
    fn dry_run_is_the_default_and_drive_is_refused() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(parse_args(&s(&["--mode", "drive"])).is_err());
        assert!(
            parse_args(&s(&["--mode", "background"]))
                .unwrap_err()
                .contains("--private"),
            "full screen binds no app, so background could never act"
        );
        for mode in ["dry-run", "guide"] {
            assert!(parse_args(&s(&["--mode", mode])).is_ok(), "{mode} needs no --private");
        }
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert!(!a.stay && parse_args(&s(&["--stay"])).unwrap().stay);
        assert!(parse_args(&s(&["--stay", "--text", "hi"])).is_err());
        assert!(parse_args(&s(&["--stay", "--mode", "drive"])).is_err());
        assert!(!a.ask && parse_args(&s(&["--stay", "--ask"])).unwrap().ask);
        assert!(parse_args(&s(&["--ask"])).is_err(), "nobody to answer");
        assert!(a.frame && !parse_args(&s(&["--no-frame"])).unwrap().frame);
        assert!(a.arrow.is_none(), "no arrow unless the program asks for one");
        for hex in ["FF7246", "#ff7246"] {
            assert_eq!(parse_args(&s(&["--arrow", hex])).unwrap().arrow, Some([255, 114, 70]));
        }
        for hex in ["red", "FF724", "+F7246", "FF72466"] {
            assert!(parse_args(&s(&["--arrow", hex])).is_err(), "{hex}");
        }
    }

    #[test]
    fn only_a_clear_yes_is_a_yes() {
        assert_eq!(parse_word("yes k1"), Some(Word::Answer("k1".into(), true)));
        assert_eq!(parse_word(" no k1 \r"), Some(Word::Answer("k1".into(), false)));
        assert_eq!(parse_word("busy\r"), Some(Word::Show(Show::Busy)));
        assert_eq!(parse_word("done"), Some(Word::Show(Show::Rest { done: true })));
        assert_eq!(parse_word("rest"), Some(Word::Show(Show::Rest { done: false })));
        for line in ["", "yes", "Yes k1", "k1 yes", "ok k1"] {
            assert_eq!(parse_word(line), None, "{line:?}");
        }
    }

    #[test]
    fn the_whole_screen_goes_with_an_app_and_a_list_of_what_stays_hidden() {
        let a = parse_args(&s(&[
            "--private",
            "Excel",
            "--whole",
            "--never",
            "KeePass|Signal.exe",
            "--only",
            "Excel| ",
        ]))
        .unwrap();
        let veil = a.whole.unwrap();
        assert_eq!(veil.only, Some(vec!["Excel".to_string()]));
        for (program, hidden) in [
            (Some("keepass.exe"), true),
            (Some("signal"), true),
            (Some("EXCEL.EXE"), false),
        ] {
            assert_eq!(veil.hides(program), hidden, "{program:?}");
        }
        assert!(veil.hides(Some("chrome.exe")), "not one of the listed ones");
        assert!(veil.hides(None), "a program nobody can name");
        assert!(!Veil::default().hides(Some("chrome.exe")));
        assert!(parse_args(&s(&["--whole"])).is_err(), "no app to act in");
        assert!(
            parse_args(&s(&["--private", "Excel", "--never", "KeePass"])).is_err(),
            "would hide nothing"
        );
    }

    #[test]
    fn questions_go_out_once_and_end_with_the_program_that_asks() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let (transport, mut brain) = mem_pair();
        let (backends, _h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("test");
        cfg.confirm = ConfirmPolicy::Ask;
        let mut c = Client::new(cfg, transport, backends);
        let asked =
            json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press #1\n(button \"Send\")", "countdown_s": 60});
        brain
            .send_text(encode(ev::CONFIRM_REQUEST, Some("s_1"), 0.0, 1, &asked))
            .unwrap();
        c.pump(Duration::from_secs(1)).unwrap();
        let (tx, rx) = channel();
        drop(tx); // the program that asks has gone
        let mut lines = Vec::new();
        assert_eq!(
            stay_connected(&mut c, &mut |l| lines.push(l), Some(rx), refresh(false)),
            Ok(())
        );
        assert_eq!(lines, ["ask k1 press #1 (button \"Send\")"]);
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}

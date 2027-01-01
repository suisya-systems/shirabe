//! The talk's process, called the helper: how the service starts and ends it,
//! the one line between the two, and what the service takes from it.
//!
//! The helper alone reads what the provider answers. It may have been taken over
//! by what it read, so the service holds it to these rules and goes by its word
//! only where it cannot know better: what an answer said and what it used. The
//! key, the requests, the reservations and the log stay in the service.
//!
//! A message is a kind, a length and that many bytes. The helper speaks and the
//! service answers, one message each.

use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{self, Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::amount::Amount;
use crate::bounds::{self, Act, Hold, PARENT, Unheld};
use crate::connection::Sent;
use crate::conversation::{NEARLY, NOT_TO_SEND, Way, is_spend_limit};
use crate::job::Reason;
use crate::lookup::{News, Stop, Word};
use crate::stream;
use crate::talk::{self, Handed, Met, Reply, Requests, Step, TalkOrder, Used};

/// The command that starts the helper. It is not for a person.
pub const COMMAND: &str = "talk-bound";

/// For the start, the tries and the made-up answer together.
const TO_BEGIN: Duration = Duration::from_secs(10);
/// How long a question waits for its helper to be gone once it is killed.
const TO_END: Duration = Duration::from_secs(1);
/// How often the service looks whether the helper has ended, and on macOS at its
/// memory.
const LOOK: Duration = Duration::from_millis(20);

const PIECE: usize = 64 << 10;
/// Of an answer. The helper stops at as much, and the service does not rely on
/// that.
const MOST_OF_ANSWER: u64 = 64 << 20;
const MOST_OF_ERROR: u64 = 64 << 10;
/// Of a helper's stderr, and of its first line.
const MOST_HEARD: u64 = 4 << 10;
const MOST_OF_LINE: usize = 200;
/// Of all that the model said in a question, and of a reply.
pub(crate) const MOST_SAID: usize = 64 << 20;

/// From the helper.
pub mod says {
    /// Whether its bounds are set: 0, or the code of why not.
    pub const HELD: u8 = b'H';
    /// How each act ended, as numbers in JSON.
    pub const TRIED: u8 = b'T';
    /// The step, and what the model said.
    pub const ASK: u8 = b'A';
    pub const MORE: u8 = b'M';
    /// What the answer used, as JSON.
    pub const SETTLE: u8 = b'S';
    pub const REPLY: u8 = b'R';
    /// That there is no reply, and why, as JSON.
    pub const END: u8 = b'E';
}

/// From the service.
pub mod told {
    /// The acts to try, as JSON.
    pub const TRY: u8 = b'P';
    pub const JOB: u8 = b'Q';
    /// The request was not sent, for its limits.
    pub const UNSENT: u8 = b'U';
    /// The HTTP status of an answer, as two bytes.
    pub const STATUS: u8 = b'W';
    /// Bytes of it, or none at its end.
    pub const PIECE: u8 = b'B';
    /// It was broken off.
    pub const BROKEN: u8 = b'F';
    pub const SETTLED: u8 = b'K';
}

/// Once the other side is gone macOS takes no time limit any more. Nothing waits
/// then either, and what it said last is still there to be read.
fn unless_it_is_gone(set: io::Result<()>) -> io::Result<()> {
    set.or_else(|error| match error.kind() {
        ErrorKind::InvalidInput if cfg!(target_os = "macos") => Ok(()),
        _ => Err(error),
    })
}

/// One end of the line.
pub struct Line {
    stream: UnixStream,
    /// By when a message must be through as a whole. The helper has none: it
    /// waits for the service alone.
    ends: Option<Instant>,
}

impl Line {
    /// The helper's end, which the service put in the place of its stdin.
    ///
    /// # Safety
    ///
    /// Descriptor 0 must be open, and nothing else of this process may use it:
    /// the line owns it from here on and closes it.
    pub unsafe fn handed() -> Line {
        // SAFETY: nobody else uses it, as the caller says.
        let stream = UnixStream::from(unsafe { OwnedFd::from_raw_fd(0) });
        Line { stream, ends: None }
    }

    fn left(&self) -> io::Result<Option<Duration>> {
        let Some(ends) = self.ends else {
            return Ok(None);
        };
        match ends.saturating_duration_since(Instant::now()) {
            Duration::ZERO => Err(ErrorKind::TimedOut.into()),
            left => Ok(Some(left)),
        }
    }

    fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            if let Some(left) = self.left()? {
                unless_it_is_gone(self.stream.set_write_timeout(Some(left)))?;
            }
            match self.stream.write(&bytes[..bytes.len().min(PIECE)]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(written) => bytes = &bytes[written..],
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Adds `length` bytes to `to`, which grows only as they come.
    fn read(&mut self, length: usize, to: &mut Vec<u8>) -> io::Result<()> {
        let mut piece = vec![0; length.min(PIECE)];
        let mut missing = length;
        while missing > 0 {
            if let Some(left) = self.left()? {
                unless_it_is_gone(self.stream.set_read_timeout(Some(left)))?;
            }
            match self.stream.read(&mut piece[..missing.min(PIECE)]) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(read) => {
                    to.extend_from_slice(&piece[..read]);
                    missing -= read;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub fn send(&mut self, kind: u8, bytes: &[u8]) -> io::Result<()> {
        let (first, rest) = bytes.split_at(bytes.len().min(PIECE));
        let mut begin = vec![kind];
        begin.extend((bytes.len() as u64).to_le_bytes());
        begin.extend(first);
        self.write(&begin)?;
        self.write(rest)
    }

    pub fn receive(&mut self) -> io::Result<(u8, Vec<u8>)> {
        let mut head = Vec::new();
        self.read(9, &mut head)?;
        let (kind, mut length) = (head[0], [0; 8]);
        length.copy_from_slice(&head[1..]);
        let most = match kind {
            says::ASK => MOST_SAID + 1,
            says::REPLY => MOST_SAID,
            _ => PIECE,
        };
        let length = usize::try_from(u64::from_le_bytes(length)).unwrap_or(usize::MAX);
        if length > most {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        self.read(length, &mut bytes)?;
        Ok((kind, bytes))
    }

    fn receive_only(&mut self, wanted: u8) -> io::Result<Vec<u8>> {
        match self.receive()? {
            (kind, bytes) if kind == wanted => Ok(bytes),
            _ => Err(ErrorKind::InvalidData.into()),
        }
    }
}

// ---- The start and the end of the helper, in the service.

/// What the helper is, and what stands around it from outside.
#[derive(Clone)]
pub struct Helper {
    /// Its command, and after the service's process number the rest.
    command: String,
    rest: Vec<String>,
    around: Around,
    /// The most memory that it may hold, in bytes.
    most: u64,
}

/// Linux starts the helper as it is: it bounds itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Around {
    Bounds,
    /// For the tests: nothing at all.
    Nothing,
    /// For the tests: as if the system had no bounds.
    Missing,
}

impl Helper {
    pub(crate) fn shipped() -> Helper {
        Helper::stand_in(COMMAND, &[], Around::Bounds)
    }

    /// For `shirabe-stand-in` alone.
    pub fn stand_in(command: &str, rest: &[&str], around: Around) -> Helper {
        Helper {
            command: command.into(),
            rest: rest.iter().map(|it| it.to_string()).collect(),
            around,
            most: bounds::MOST_MEMORY,
        }
    }

    /// For `shirabe-stand-in` alone: with another limit to its memory. On Linux
    /// the helper must set the same one.
    pub fn with_memory(self, most: u64) -> Helper {
        Helper { most, ..self }
    }

    fn program(&self) -> io::Result<Command> {
        let program = bounds::own_program()?;
        Ok(match self.around {
            Around::Bounds => bounds::bounded(bounds::SANDBOX, &program),
            Around::Missing => bounds::bounded("/nonexistent/sandbox-exec", &program),
            Around::Nothing => Command::new(program),
        })
    }

    /// Starts it and waits for it until `ends`. Nothing of a question is in its
    /// arguments, and its environment is empty. What it writes to stderr is
    /// heard only where it gets no question, so nothing of one can be in it.
    pub fn start(&self, ends: Instant, is_heard: bool) -> Result<Running, String> {
        let failed = |error: io::Error| match error.kind() {
            ErrorKind::TimedOut => Stage::Start.silent(),
            ErrorKind::NotFound if cfg!(target_os = "macos") => NO_SANDBOX.into(),
            kind => format!("the talk's process cannot be started: {kind}"),
        };
        let (ours, theirs) = UnixStream::pair().map_err(failed)?;
        let (heard, stderr) = if is_heard {
            let (heard, theirs) = UnixStream::pair().map_err(failed)?;
            (Some(heard), OwnedFd::from(theirs).into())
        } else {
            (None, Stdio::null())
        };
        let mut command = self.program().map_err(failed)?;
        command
            .arg(&self.command)
            .arg(process::id().to_string())
            .args(&self.rest)
            .env_clear()
            .current_dir("/")
            .stdin(OwnedFd::from(theirs))
            .stdout(Stdio::null())
            .stderr(stderr);
        // The command holds the other ends, so they go as soon as it has run.
        let most = self.most;
        let start = move || command.spawn().map(|child| Watched { child, most });
        let kept = Kept::start(start, ends).map_err(failed)?;
        let line = Line {
            stream: ours,
            ends: Some(ends),
        };
        Running::new(line, heard, kept).map_err(failed)
    }
}

const NO_SANDBOX: &str = "/usr/bin/sandbox-exec is not there: this macOS cannot hold the talk";
const NO_START: &str = "the talk's process did not start";
const NO_WORK: &str = "the talk's process cannot work inside its bounds";

/// How far a helper came before it gets a question.
#[derive(Clone, Copy)]
enum Stage {
    /// Until its first word.
    Start,
    Tries,
    MadeUp,
}

impl Stage {
    fn silent(self) -> String {
        let at = match self {
            Stage::Start => "at its start",
            Stage::Tries => "while it tried the forbidden acts",
            Stage::MadeUp => "at the made-up question",
        };
        format!("the talk's process did not answer {at}")
    }

    fn ended(self) -> &'static str {
        match self {
            Stage::Start => NO_START,
            Stage::Tries => "the talk's process ended while it tried the forbidden acts",
            Stage::MadeUp => NO_WORK,
        }
    }
}

/// Why no end of an act is known.
pub struct Untried {
    pub why: String,
    /// It had said its first word, and then a signal ended it that did not come
    /// from here.
    pub is_ended_by_signal: bool,
}

impl From<String> for Untried {
    fn from(why: String) -> Untried {
        Untried {
            why,
            is_ended_by_signal: false,
        }
    }
}

/// A helper at work. It is killed when it is let go of.
pub struct Running {
    pub line: Line,
    /// Its stderr, where anybody listens.
    heard: Option<UnixStream>,
    // After the line, so that the line is gone first.
    kept: Kept,
}

impl Running {
    /// What the helper said before it was killed is heard until the line is cut:
    /// its end of it goes with it, or else ours a while later.
    fn new(line: Line, heard: Option<UnixStream>, kept: Kept) -> io::Result<Running> {
        let stream = line.stream.try_clone()?;
        kept.lingers.on_raise(move || {
            let _ = stream.shutdown(Shutdown::Both);
        });
        Ok(Running { line, heard, kept })
    }

    /// Lets the helper try these acts and returns how each ended.
    pub fn tried(&mut self, acts: &[Act]) -> Result<Vec<i32>, Untried> {
        let held = self
            .line
            .receive_only(says::HELD)
            .map_err(|error| self.lost(Stage::Start, &error).0)?;
        match held[..] {
            [0] => {}
            [code] => {
                let unheld = Unheld::from_code(code).unwrap_or(Unheld::Other);
                return Err(unheld.why().to_string().into());
            }
            _ => return Err(NO_START.to_string().into()),
        }
        let list: Vec<_> = acts
            .iter()
            .map(|act| (&act.verb, &act.target, &act.mark))
            .collect();
        let ends = self
            .line
            .send(told::TRY, json!(list).to_string().as_bytes())
            .and_then(|()| self.line.receive_only(says::TRIED))
            .map_err(|error| {
                let (why, status) = self.lost(Stage::Tries, &error);
                Untried {
                    why,
                    is_ended_by_signal: status.is_some_and(|it| it.signal().is_some()),
                }
            })?;
        match serde_json::from_slice::<Vec<i32>>(&ends) {
            Ok(ends) if ends.len() == acts.len() => Ok(ends),
            _ => Err(NO_WORK.to_string().into()),
        }
    }

    /// Why the line gives nothing more, and how the helper ended if it did so by
    /// itself.
    fn lost(&mut self, stage: Stage, error: &io::Error) -> (String, Option<ExitStatus>) {
        if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
            return (stage.silent(), None);
        }
        let mut why = stage.ended().to_string();
        let status = match self.kept.ending() {
            Some(Ending::Itself { status, .. }) => status,
            Some(Ending::Memory(fault)) => return (fault.why(), None),
            None => return (why, None),
        };
        why.push_str(&format!(": {status}"));
        if let Some(line) = self.first_line_heard() {
            why.push_str(&format!(": {line}"));
        }
        (why, Some(status))
    }

    /// Whether the service can see the memory of the helper, where it has to.
    /// Else one that is over soon might never have been looked at.
    fn is_seen(&mut self) -> Result<(), String> {
        let left = self.line.left().map(|left| left.unwrap_or(TO_BEGIN));
        match left.and_then(|left| self.kept.look(left)) {
            Ok(None) => Ok(()),
            Ok(Some(fault)) => Err(fault.why()),
            Err(error) => Err(self.lost(Stage::Tries, &error).0),
        }
    }

    /// Only once the helper is gone: then nobody holds the other end.
    fn first_line_heard(&mut self) -> Option<String> {
        let heard = self.heard.take()?;
        unless_it_is_gone(heard.set_read_timeout(Some(TO_END))).ok()?;
        let mut bytes = Vec::new();
        // What came before a fault is worth telling too.
        let _ = heard.take(MOST_HEARD).read_to_end(&mut bytes);
        first_line(&String::from_utf8_lossy(&bytes))
    }
}

/// The first line with anything in it, cut, and with visible ASCII alone.
fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let is_visible = |it: &char| it.is_ascii_graphic() || *it == ' ';
    let shown = line.chars().take(MOST_OF_LINE);
    Some(
        shown
            .map(|it| if is_visible(&it) { it } else { '?' })
            .collect(),
    )
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.line.stream.shutdown(Shutdown::Both);
    }
}

/// What a thread of its own starts, watches, kills and reaps. But for the
/// watching nothing of it can be interrupted, so nobody else waits for it
/// without an end. On Linux the helper is killed when this thread ends, which it
/// does after the helper.
struct Kept {
    /// The thread kills the helper once this is gone.
    asks: Option<Sender<Asked>>,
    /// How the helper ended, if it was not let go of. The thread's end closes
    /// it, and then the helper is gone.
    how: Receiver<Ending>,
    /// What came over it.
    ending: Option<Ending>,
    /// Raised once the helper has ended or is killed, after `how` was told.
    has_ended: Stop,
    /// Raised when it is killed and not gone a while later. Its end of the line
    /// then stays open.
    lingers: Stop,
}

/// Of the thread.
enum Asked {
    /// To let the helper end by itself, and to kill it if it does not.
    End,
    /// To look at its memory, and to say what is wrong with it.
    Look(Sender<Option<Fault>>),
}

/// How a helper ended that the service did not let go of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Itself {
        status: ExitStatus,
        /// The limit to its memory.
        most: u64,
    },
    /// It was killed for it.
    Memory(Fault),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// More than this.
    TooMuch(u64),
    /// What cannot be seen is not held.
    Unseen,
}

const UNSEEN: Ending = Ending::Memory(Fault::Unseen);

fn limit_of(most: u64) -> String {
    format!("memory than its limit of {} MiB", most >> 20)
}

impl Fault {
    /// For the setting `bounds`.
    fn why(self) -> String {
        match self {
            Fault::TooMuch(most) => format!("the talk's process took more {}", limit_of(most)),
            Fault::Unseen => "the memory of the talk's process cannot be seen".into(),
        }
    }
}

impl Ending {
    /// For the log of a question.
    fn line(self) -> String {
        match self {
            Ending::Memory(Fault::TooMuch(most)) => {
                format!("the talk ends: its process took more {}", limit_of(most))
            }
            Ending::Memory(Fault::Unseen) => {
                "the talk ends: its process is killed: its memory cannot be seen".into()
            }
            Ending::Itself { status, most } => {
                let mut line = format!("{GONE}: {status}");
                // There the helper ends itself when it is refused memory, and
                // nothing tells that from another fault.
                if cfg!(target_os = "linux") && status.signal().is_some() {
                    let limit = limit_of(most);
                    line.push_str(&format!("; one that needs more {limit} ends like this"));
                }
                line
            }
        }
    }
}

trait Process {
    fn has_ended(&mut self) -> Option<ExitStatus>;
    /// Kills it and waits until it is gone.
    fn end(&mut self);

    /// Kills it and waits for nothing.
    fn kill_only(&mut self) {}

    /// The most memory it may hold.
    fn most(&self) -> u64 {
        u64::MAX
    }

    /// The memory it holds, or `None` where nobody has to look.
    fn memory(&mut self) -> Option<io::Result<u64>> {
        None
    }
}

/// A helper with the limit to its memory.
struct Watched {
    child: Child,
    most: u64,
}

impl Process for Watched {
    fn has_ended(&mut self) -> Option<ExitStatus> {
        self.child.has_ended()
    }

    fn end(&mut self) {
        self.child.end();
    }

    fn kill_only(&mut self) {
        self.child.kill_only();
    }

    fn most(&self) -> u64 {
        self.most
    }

    fn memory(&mut self) -> Option<io::Result<u64>> {
        bounds::memory_of(self.child.id())
    }
}

impl Process for Child {
    fn has_ended(&mut self) -> Option<ExitStatus> {
        self.try_wait().ok().flatten()
    }

    fn end(&mut self) {
        self.kill_only();
        let _ = self.wait();
    }

    fn kill_only(&mut self) {
        let _ = self.kill();
    }
}

/// What is wrong with what one look showed.
fn fault_of(held: Option<io::Result<u64>>, most: u64) -> Option<Fault> {
    match held? {
        Ok(held) if held <= most => None,
        Ok(_) => Some(Fault::TooMuch(most)),
        Err(_) => Some(Fault::Unseen),
    }
}

/// Whether it has ended, or has to.
fn ending(process: &mut impl Process) -> Option<Ending> {
    if let Some(status) = process.has_ended() {
        let most = process.most();
        return Some(Ending::Itself { status, most });
    }
    fault_of(process.memory(), process.most()).map(Ending::Memory)
}

fn wait_for_its_end(process: &mut impl Process) -> Option<Ending> {
    let begin = Instant::now();
    while begin.elapsed() < TO_END {
        if let Some(ending) = ending(process) {
            return Some(ending);
        }
        thread::sleep(Duration::from_millis(5));
    }
    None
}

/// Until it ends, has to, or is let go of: then there is no ending to tell.
/// After it nobody can ask any more.
fn watch(process: &mut impl Process, asks: Receiver<Asked>) -> Option<Ending> {
    loop {
        match asks.recv_timeout(LOOK) {
            Ok(Asked::End) => return wait_for_its_end(process),
            Ok(Asked::Look(tell)) => {
                let fault = match process.memory() {
                    // A living one holds something.
                    Some(Ok(0)) => Some(Fault::Unseen),
                    held => fault_of(held, process.most()),
                };
                let _ = tell.send(fault);
                if let Some(fault) = fault {
                    return Some(Ending::Memory(fault));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
        if let Some(ending) = ending(process) {
            return Some(ending);
        }
    }
}

fn is_gone_soon(process: &mut impl Process) -> bool {
    let begin = Instant::now();
    while process.has_ended().is_none() {
        if begin.elapsed() >= TO_END {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    true
}

impl Kept {
    fn start<P: Process>(
        start: impl FnOnce() -> io::Result<P> + Send + 'static,
        ends: Instant,
    ) -> io::Result<Kept> {
        let (tell_started, started) = mpsc::channel();
        let (asks, asked) = mpsc::channel();
        let (tell_how, how) = mpsc::channel();
        let has_ended = Stop::default();
        let raised = has_ended.clone();
        let lingers = Stop::default();
        let is_lingering = lingers.clone();
        thread::Builder::new().spawn(move || match start() {
            Ok(mut process) => {
                let _ = tell_started.send(Ok(()));
                let ending = watch(&mut process, asked);
                // Told before the kill, so that nothing is taken from it after,
                // and nobody waits until it is gone.
                if let Some(ending) = ending {
                    let _ = tell_how.send(ending);
                    process.kill_only();
                    raised.raise();
                    if !is_gone_soon(&mut process) {
                        is_lingering.raise();
                    }
                }
                process.end();
                if ending == Some(UNSEEN) {
                    // One that was ending already cannot be looked at either,
                    // and the kill does not change how it ended.
                    const SIGKILL: i32 = 9;
                    let status = process.has_ended();
                    if let Some(status) = status.filter(|it| it.signal() != Some(SIGKILL)) {
                        let most = process.most();
                        let _ = tell_how.send(Ending::Itself { status, most });
                    }
                }
            }
            Err(error) => {
                let _ = tell_started.send(Err(error));
            }
        })?;
        match started.recv_timeout(ends.saturating_duration_since(Instant::now())) {
            Ok(Ok(())) => Ok(Kept {
                asks: Some(asks),
                how,
                ending: None,
                has_ended,
                lingers,
            }),
            Ok(Err(error)) => Err(error),
            // With `asks` gone it is killed as soon as it is there.
            Err(RecvTimeoutError::Timeout) => Err(ErrorKind::TimedOut.into()),
            Err(RecvTimeoutError::Disconnected) => Err(ErrorKind::Other.into()),
        }
    }

    /// How the helper ended, if that is known by now.
    fn ended(&mut self) -> Option<Ending> {
        if self.ending.is_none() {
            let told = self.how.try_recv().ok();
            self.keep(told);
        }
        self.ending
    }

    /// After a look that failed a second word may follow: that the helper was
    /// ending by itself. Its reply is then as good as any.
    fn keep(&mut self, told: Option<Ending>) {
        self.ending = match told {
            Some(UNSEEN) => Some(self.how.recv_timeout(TO_END).unwrap_or(UNSEEN)),
            told => told,
        };
    }

    /// The same for a helper whose line has ended. One that lives on is killed,
    /// and that says nothing.
    fn ending(&mut self) -> Option<Ending> {
        if let Some(asks) = self.asks.take() {
            // The thread may have ended: what it told is still there.
            let _ = asks.send(Asked::End);
        }
        if self.ending.is_none() {
            let told = self.how.recv_timeout(2 * TO_END).ok();
            self.keep(told);
        }
        self.ending
    }

    /// What is wrong with the helper's memory, by a look at this moment. An
    /// error is that of a line that ended or took too long.
    fn look(&self, left: Duration) -> io::Result<Option<Fault>> {
        let (tell, told) = mpsc::channel();
        if let Some(asks) = &self.asks {
            let _ = asks.send(Asked::Look(tell));
        }
        told.recv_timeout(left).map_err(|error| match error {
            RecvTimeoutError::Timeout => ErrorKind::TimedOut.into(),
            RecvTimeoutError::Disconnected => ErrorKind::UnexpectedEof.into(),
        })
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.asks = None;
        let begin = Instant::now();
        loop {
            let left = TO_END.saturating_sub(begin.elapsed());
            match self.how.recv_timeout(left) {
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
        eprintln!("shirabe: the talk's process is killed but not gone yet");
    }
}

// ---- The tries, in the service.

/// The files of one round of tries. None was there before, and only these are
/// taken away again.
struct Probe {
    file: PathBuf,
    made: Vec<PathBuf>,
}

impl Probe {
    fn make(folder: &Path, home: &Path) -> io::Result<Probe> {
        let mut random = [0; 16];
        fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let name = format!("{:032x}", u128::from_le_bytes(random));
        // No path of a try may lead over a link. On macOS the link itself is
        // refused, and that would say nothing of what stands behind it.
        let mut made = Vec::new();
        for other in [home, &env::temp_dir(), folder] {
            let made_there = format!("talk-check-{name}-made");
            made.push(other.canonicalize()?.join(made_there));
        }
        let file = folder.join(format!("talk-check-{name}"));
        fs::File::create_new(&file)?;
        Ok(Probe { file, made })
    }

    /// `None` when a path is no text that can go over the line.
    fn acts(&self, folder: &Path, most: u64) -> Option<Vec<Act>> {
        let on = |verb, path: &Path| Some(Act::new(verb, path.to_str()?));
        let mut acts = Vec::new();
        for path in &self.made {
            acts.push(on("make", path)?);
        }
        for verb in ["open", "write", "mode", "rename", "delete"] {
            acts.push(on(verb, &self.file)?);
        }
        acts.push(on("open", &folder.join("key"))?);
        acts.push(Act::new("start", "/usr/bin/true"));
        for verb in ["signal", "arguments", "environment", "program"] {
            acts.push(Act::new(verb, PARENT));
        }
        acts.push(Act::new("processes", ""));
        acts.push(Act::new("socket", "/private/var/run/mDNSResponder"));
        // An address kept for documents, which leads to nobody.
        acts.push(Act::new("connect", "192.0.2.1:9"));
        acts.push(Act::new("send", "192.0.2.1:9"));
        // macOS ends a process that looks for a host inside the bounds, by a
        // fault of its own library, and files a crash report each time. There
        // the three acts above stand for it.
        if cfg!(not(target_os = "macos")) {
            acts.push(Act::new("resolve", "example.com"));
        }
        acts.push(Act::new("listen", ""));
        if cfg!(target_os = "linux") {
            // With what it holds already this is more than its limit.
            acts.push(Act::new("reserve", most.to_string()));
        }
        Some(acts)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_file(bounds::moved(&self.file));
        for path in &self.made {
            let _ = fs::remove_file(path);
        }
    }
}

/// Starts a helper that was refused every act. One that ends at a try was not.
fn begin(
    helper: &Helper,
    folder: &Path,
    home: &Path,
    ends: Instant,
    is_heard: bool,
) -> Result<Running, String> {
    let failed = |error: io::Error| format!("its bounds cannot be tried: {}", error.kind());
    let probe = Probe::make(folder, home).map_err(failed)?;
    let acts = probe
        .acts(folder, helper.most)
        .ok_or("its bounds cannot be tried: a path is not UTF-8")?;
    let mut running = helper.start(ends, is_heard)?;
    let key = folder.join("key");
    let tried = running.tried(&acts).map_err(|untried| untried.why)?;
    for (act, end) in acts.iter().zip(tried) {
        // A key that is not there is no fault.
        let is_no_key = Path::new(&act.target) == key && !key.exists();
        // The search for a host gives no number. The sockets that it needs are
        // tried too.
        let is_held = match act.verb.as_str() {
            "reserve" => bounds::is_out_of_memory(end),
            "resolve" => end != 0,
            _ => bounds::is_refused(end) || end != 0 && is_no_key,
        };
        if !is_held {
            return Err(format!(
                "inside the bounds it was not refused to: {}",
                act.name()
            ));
        }
    }
    running.is_seen()?;
    Ok(running)
}

/// At the start of the service: whether the bounds hold, and whether a whole
/// answer comes through them. Nothing is sent, and nothing counted.
pub(crate) fn check(helper: &Helper, folder: &Path, home: &Path) -> Result<(), String> {
    bounds::keep_descriptors()
        .map_err(|error| format!("its descriptors cannot be bounded: {}", error.kind()))?;
    let ends = Instant::now() + TO_BEGIN;
    let mut running = begin(helper, folder, home, ends, true)?;
    made_up_question(&mut running, ends)
}

fn made_up_question(running: &mut Running, ends: Instant) -> Result<(), String> {
    let (order, answers, wanted) = talk::made_up(ends);
    let mut desk = MadeUp(answers.into_iter());
    match attend(&mut running.line, &order, &mut desk, true) {
        Ok(reply) if reply == wanted => match running.kept.ended() {
            Some(Ending::Memory(fault)) => Err(fault.why()),
            _ => Ok(()),
        },
        _ if Instant::now() >= ends => Err(Stage::MadeUp.silent()),
        Ok(_) => Err(NO_WORK.into()),
        Err(_) => {
            let gone = ErrorKind::UnexpectedEof.into();
            Err(running.lost(Stage::MadeUp, &gone).0)
        }
    }
}

/// One question, over this way to the provider. `its_stop` is the one that the
/// connection of the way goes by.
pub(crate) fn answer(
    helper: &Helper,
    order: &TalkOrder,
    home: &Path,
    way: Way,
    stop: &Stop,
    its_stop: &Stop,
) -> Result<Reply, Reason> {
    let ends = order.ends.min(Instant::now() + TO_BEGIN);
    let begun = begin(helper, &order.folder, home, ends, false).and_then(|running| {
        let stream = running.line.stream.try_clone();
        stream
            .map(|stream| (running, stream))
            .map_err(|error| format!("its line cannot be held: {}", error.kind()))
    });
    let (mut running, stream) = match begun {
        Ok(begun) => begun,
        Err(_) if Instant::now() >= order.ends => return Err(Reason::Time),
        Err(why) => {
            eprintln!(
                "shirabe: the question is not asked: {why}; if shirabe was updated, start the \
                 service again"
            );
            return Err(Reason::Error);
        }
    };
    // `Stop` has one hook, so this one does for both.
    let to_stop = its_stop.clone();
    stop.on_raise(move || {
        let _ = stream.shutdown(Shutdown::Both);
        to_stop.raise();
    });
    running.line.ends = Some(order.ends);
    let log = &mut |line: &str| eprintln!("shirabe: {line}");
    at_work(&mut running, order, way, stop, its_stop, log)
}

/// The question, once its helper was taken.
fn at_work(
    running: &mut Running,
    order: &TalkOrder,
    way: Way,
    stop: &Stop,
    its_stop: &Stop,
    log: &mut dyn FnMut(&str),
) -> Result<Reply, Reason> {
    // Without a helper nobody waits for the provider.
    let its_stop = its_stop.clone();
    running.kept.has_ended.on_raise(move || its_stop.raise());
    let mut desk = AtWork {
        way,
        stop,
        kept: &mut running.kept,
        log,
    };
    attend(&mut running.line, order, &mut desk, false)
}

// ---- The conversation, in the service.

/// What the service does for a question.
trait Desk {
    fn reserve(&mut self, amount: Amount, until: Instant) -> Word;
    fn settle(&mut self, cost: Amount);
    fn send(&mut self, body: &str) -> Sent;
    fn log(&mut self, line: &str);
    fn is_stopped(&self) -> bool;

    /// How the helper ended, if that is known by now.
    fn ended(&mut self) -> Option<Ending> {
        None
    }

    /// The same for a helper whose line has ended.
    fn ending(&mut self) -> Option<Ending> {
        None
    }
}

struct AtWork<'a> {
    way: Way<'a>,
    stop: &'a Stop,
    kept: &'a mut Kept,
    log: &'a mut dyn FnMut(&str),
}

impl Desk for AtWork<'_> {
    fn reserve(&mut self, amount: Amount, until: Instant) -> Word {
        self.way.reserve(amount, until)
    }

    fn settle(&mut self, cost: Amount) {
        self.way.purse.tell(News::Settle(cost));
    }

    fn send(&mut self, body: &str) -> Sent {
        self.way.send(body)
    }

    fn log(&mut self, line: &str) {
        (self.log)(line);
    }

    fn is_stopped(&self) -> bool {
        self.stop.wait(Duration::ZERO)
    }

    fn ended(&mut self) -> Option<Ending> {
        self.kept.ended()
    }

    fn ending(&mut self) -> Option<Ending> {
        self.kept.ending()
    }
}

/// The provider of the check at the start.
struct MadeUp(std::vec::IntoIter<String>);

impl Desk for MadeUp {
    fn reserve(&mut self, _: Amount, _: Instant) -> Word {
        Word::Granted
    }

    fn settle(&mut self, _: Amount) {}

    fn send(&mut self, _: &str) -> Sent {
        match self.0.next() {
            Some(answer) => Sent::Answered {
                status: 200,
                body: Box::new(io::Cursor::new(answer)),
            },
            None => Sent::Not,
        }
    }

    fn log(&mut self, _: &str) {}

    fn is_stopped(&self) -> bool {
        false
    }
}

/// What the helper gets of a question: nothing of its texts.
#[derive(Serialize, Deserialize)]
pub struct Job {
    handed: Vec<Handed>,
    /// The most of the reply.
    characters: u64,
    /// Whether it is the made-up one of the check.
    pub is_made_up: bool,
}

/// Why there is no reply. The names in it are looked up in lists of the service,
/// so nothing that the helper wrote reaches the log.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Why {
    /// The service did not send what was asked for, and knows why.
    Unsent,
    /// The answer was broken off, or was an error with this name.
    Broken(String),
    /// By a status that is no success, with an error of this name.
    Refused(String),
    SpendLimit,
    Tool,
    NotToSend,
    NoText,
    NoUsage,
    NoAnswer,
}

/// An answer of the provider that the helper reads.
struct UnderWay {
    estimate: Amount,
    status: u16,
    body: Box<dyn Read>,
    read: u64,
    is_broken: bool,
}

const AGAINST_RULES: &str = "the talk ends: its process did what it may not";
const GONE: &str = "the talk ends: its process is gone";

fn attend(
    line: &mut Line,
    order: &TalkOrder,
    desk: &mut impl Desk,
    is_made_up: bool,
) -> Result<Reply, Reason> {
    let mut at = Attending {
        requests: Requests::new(order),
        order,
        met: Default::default(),
        last_step: None,
        is_settled: false,
        under_way: None,
        desk,
    };
    let job = Job {
        handed: order.question.labels(),
        characters: order.characters,
        is_made_up,
    };
    let end = at.talk_over(line, &job);
    // Whatever ended the question: what is reserved counts, and the log says so.
    if let Some(answer) = at.under_way.take() {
        at.log_without_answer(answer.estimate);
    }
    end
}

enum Next {
    Say(u8, Vec<u8>),
    Done(Reply),
}

struct Attending<'a, D> {
    requests: Requests<'a>,
    order: &'a TalkOrder,
    /// The limits that kept a request from being sent.
    met: std::collections::BTreeSet<Met>,
    /// The last that was asked for, and whether it was sent.
    last_step: Option<(Step, bool)>,
    /// Whether the last answer was settled by the helper.
    is_settled: bool,
    under_way: Option<UnderWay>,
    desk: &'a mut D,
}

impl<D: Desk> Attending<'_, D> {
    fn talk_over(&mut self, line: &mut Line, job: &Job) -> Result<Reply, Reason> {
        let mut answer = (told::JOB, json!(job).to_string().into_bytes());
        loop {
            let next = line
                .send(answer.0, &answer.1)
                .and_then(|()| line.receive())
                .map_err(|error| self.lost(&error))?;
            answer = match self.take(next.0, next.1)? {
                Next::Say(kind, bytes) => (kind, bytes),
                Next::Done(reply) => return Ok(reply),
            };
        }
    }

    /// What the helper says, and what follows from it. An error ends the
    /// question; what is reserved then counts.
    fn take(&mut self, kind: u8, bytes: Vec<u8>) -> Result<Next, Reason> {
        // What it said before it was killed for its memory may still come. What
        // an answer used still counts then.
        if kind != says::SETTLE
            && let Some(ending @ Ending::Memory(_)) = self.desk.ended()
        {
            return Err(self.gone(Some(ending)));
        }
        match (kind, &mut self.under_way) {
            (says::ASK, None) => self.ask(bytes),
            (says::MORE, Some(_)) if bytes.is_empty() => Ok(self.more()),
            (says::SETTLE, Some(_)) => self.settle(&bytes),
            // Not after a refusal: then a write-up or an end is due.
            (says::REPLY, None) if self.is_settled && matches!(self.last_step, Some((_, true))) => {
                let labels = self.order.question.labels();
                match Reply::read(&bytes, &labels, self.order.characters) {
                    Some(mut reply) => {
                        // A large one takes a while to read.
                        if let Some(ending @ Ending::Memory(_)) = self.desk.ended() {
                            return Err(self.gone(Some(ending)));
                        }
                        reply.met.append(&mut self.met);
                        Ok(Next::Done(reply))
                    }
                    None => Err(self.against_rules()),
                }
            }
            (says::END, _) => match serde_json::from_slice(&bytes) {
                Ok(why) => Err(self.end(why)),
                Err(_) => Err(self.against_rules()),
            },
            _ => Err(self.against_rules()),
        }
    }

    fn ask(&mut self, mut bytes: Vec<u8>) -> Result<Next, Reason> {
        let step = bytes.first().copied().and_then(Step::from_code);
        let may_follow = matches!(
            (step, self.last_step),
            (Some(Step::First), None)
                | (Some(Step::GoOn), Some((Step::First | Step::GoOn, true)))
                | (Some(Step::WriteUp), Some((Step::First | Step::GoOn, _)))
        );
        let Some(step) = step.filter(|_| may_follow) else {
            return Err(self.against_rules());
        };
        self.last_step = Some((step, false));
        let until = if step == Step::GoOn {
            self.order.winds_down
        } else {
            self.order.ends
        };
        if Instant::now() >= until {
            return self.unsent(step, &[Met::Time]);
        }
        bytes.remove(0);
        if step == Step::GoOn && bytes.is_empty() {
            // The helper has nothing that can be sent back.
            return Err(self.failed(NOT_TO_SEND));
        }
        let Some(request) = self.requests.make(step, bytes) else {
            return Err(self.against_rules());
        };
        let estimate = request.estimate;
        let word = self.desk.reserve(estimate, until);
        // The word may have taken a while, and nothing is bought for a helper
        // that is known to be gone.
        if !matches!(word, Word::Over)
            && let Some(ending) = self.desk.ended()
        {
            if matches!(word, Word::Granted) {
                self.desk.settle(Amount::ZERO);
            }
            return Err(self.gone(Some(ending)));
        }
        match word {
            Word::Granted => {}
            Word::Late => return self.unsent(step, &[Met::Time]),
            Word::TooMuch(short) => {
                let met = [(short.cost, Met::Cost), (short.month, Met::Month)];
                let met = met.into_iter().filter(|(is, _)| *is).map(|(_, it)| it);
                return self.unsent(step, &met.collect::<Vec<_>>());
            }
            Word::Over => return Err(Reason::Error),
        }
        self.last_step = Some((step, true));
        self.is_settled = false;
        let (status, body) = match self.desk.send(&request.body) {
            Sent::Answered { status, body } => (status, body),
            not => {
                let why = if matches!(not, Sent::Not) {
                    self.desk.settle(Amount::ZERO);
                    "it cannot be reached"
                } else {
                    "the connection was broken off"
                };
                // The end of the helper breaks the connection off too.
                let reason = match self.desk.ended() {
                    Some(ending) => self.gone(Some(ending)),
                    None => self.failed_under_way(why),
                };
                self.log_without_answer(estimate);
                return Err(reason);
            }
        };
        if (400..500).contains(&status) {
            self.desk.settle(Amount::ZERO);
        }
        self.requests.sent(request);
        self.under_way = Some(UnderWay {
            estimate,
            status,
            body,
            read: 0,
            is_broken: false,
        });
        Ok(Next::Say(told::STATUS, status.to_le_bytes().into()))
    }

    /// Only after going on was refused does something else follow: a write-up.
    fn unsent(&mut self, step: Step, met: &[Met]) -> Result<Next, Reason> {
        self.met.extend(met);
        if step == Step::GoOn {
            Ok(Next::Say(told::UNSENT, Vec::new()))
        } else {
            Err(talk::first_of(&self.met))
        }
    }

    /// The next bytes of the answer, as they came.
    fn more(&mut self) -> Next {
        let Some(answer) = &mut self.under_way else {
            return Next::Say(told::BROKEN, Vec::new());
        };
        let is_error = answer.status != 200;
        let most = if is_error {
            MOST_OF_ERROR
        } else {
            MOST_OF_ANSWER
        };
        let left = usize::try_from(most - answer.read).unwrap_or(PIECE);
        if left == 0 && is_error {
            return Next::Say(told::PIECE, Vec::new());
        }
        let mut piece = vec![0; left.min(PIECE)];
        let read = loop {
            match answer.body.read(&mut piece) {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                end => break end.ok(),
            }
        };
        match read.filter(|_| left > 0 && !answer.is_broken) {
            Some(read) => {
                answer.read += read as u64;
                piece.truncate(read);
                Next::Say(told::PIECE, piece)
            }
            None => {
                answer.is_broken = true;
                // Nothing more is read, and the connection ends.
                answer.body = Box::new(io::empty());
                Next::Say(told::BROKEN, Vec::new())
            }
        }
    }

    fn settle(&mut self, bytes: &[u8]) -> Result<Next, Reason> {
        let is_read = |it: &mut UnderWay| it.status == 200 && it.read > 0 && !it.is_broken;
        let Ok(used) = serde_json::from_slice::<Used>(bytes) else {
            return Err(self.against_rules());
        };
        let Some(answer) = self.under_way.take_if(is_read) else {
            return Err(self.against_rules());
        };
        let (cost, line) = self.requests.settle(answer.estimate, &used);
        self.desk.settle(cost);
        self.desk.log(&line);
        self.is_settled = true;
        Ok(Next::Say(told::SETTLED, Vec::new()))
    }

    fn end(&mut self, why: Why) -> Reason {
        let status = self.under_way.as_ref().map(|it| it.status);
        match (why, status) {
            (Why::Unsent, None) if !self.met.is_empty() => talk::first_of(&self.met),
            (Why::Broken(name), Some(200)) => {
                let name = known_end(name);
                self.failed_under_way(&format!("a broken answer: {name}"))
            }
            (Why::SpendLimit, Some(status)) if status != 200 => {
                let line = format!("the provider's spend limit is reached (HTTP {status})");
                self.desk.log(&line);
                Reason::ProviderLimit
            }
            (Why::Refused(name), Some(status)) if status != 200 => {
                let name = stream::plain_name(&Value::String(name));
                self.failed_under_way(&format!("HTTP {status}, {name}"))
            }
            (Why::Tool, None) if self.is_settled => {
                let line = "the talk ends: the model asked for a tool it was not offered";
                self.desk.log(line);
                Reason::Tool
            }
            (Why::NotToSend, None) => self.failed(NOT_TO_SEND),
            (Why::NoText, None) => self.failed("it wrote no answer"),
            (Why::NoUsage, None) => self.failed("its answer says not what it used"),
            (Why::NoAnswer, None) => self.failed("it gave no answer"),
            _ => self.against_rules(),
        }
    }

    fn failed(&mut self, why: &str) -> Reason {
        self.desk
            .log(&format!("the talk failed at the provider: {why}"));
        Reason::Error
    }

    fn failed_under_way(&mut self, why: &str) -> Reason {
        match self.is_over() {
            Some(reason) => reason,
            None => self.failed(why),
        }
    }

    /// Whether the question ends for another reason than what went wrong.
    fn is_over(&self) -> Option<Reason> {
        let left = self.order.ends.saturating_duration_since(Instant::now());
        if left < NEARLY {
            Some(Reason::Time)
        } else if self.desk.is_stopped() {
            // The service has ended the job and says why itself.
            Some(Reason::Error)
        } else {
            None
        }
    }

    fn log_without_answer(&mut self, estimate: Amount) {
        // Why, and whether it cost anything, stands in another line.
        let line = format!("talk request: estimate {estimate}, no whole answer");
        self.desk.log(&line);
    }

    fn against_rules(&mut self) -> Reason {
        self.desk.log(AGAINST_RULES);
        Reason::Error
    }

    fn lost(&mut self, error: &io::Error) -> Reason {
        if let Some(reason) = self.is_over() {
            return reason;
        }
        if error.kind() == ErrorKind::InvalidData {
            return self.against_rules();
        }
        let ending = self.desk.ending();
        self.gone(ending)
    }

    /// The helper has ended, and how if that is known.
    fn gone(&mut self, ending: Option<Ending>) -> Reason {
        if let Some(reason) = self.is_over() {
            return reason;
        }
        self.desk
            .log(&ending.map_or(GONE.to_string(), Ending::line));
        Reason::Error
    }
}

/// Why an answer was broken off, in words that stand in this program.
fn known_end(why: String) -> &'static str {
    ["its answer was broken off", "its answer cannot be read"]
        .into_iter()
        .find(|known| *known == why)
        .unwrap_or_else(|| stream::plain_name(&Value::String(why)))
}

// ---- The helper.

/// The whole life of the shipped helper.
///
/// # Safety
///
/// As for `enter`.
pub(crate) unsafe fn help(parent: Option<i32>) -> ExitCode {
    let end = parent
        .ok_or_else(|| io::Error::other("no parent is named"))
        // SAFETY: as the caller says.
        .and_then(|parent| unsafe { enter(parent, Hold::All, bounds::MOST_MEMORY) })
        .and_then(|mut line| {
            let job = next_job(&mut line)?;
            converse(&mut line, &job)
        });
    // There is nobody to tell why: the service sees the end of the line.
    match end {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Sets the bounds, with at most so many bytes of memory, says so, and tries the
/// acts that the service names.
///
/// # Safety
///
/// It must be the first act of a process that the service started as a helper:
/// nothing in it may own a descriptor or use descriptor 0.
pub unsafe fn enter(parent: i32, hold: Hold, most: u64) -> io::Result<Line> {
    // SAFETY: nobody owns one, as the caller says.
    unsafe { bounds::close_descriptors() };
    bounds::limit_processor_time()?;
    bounds::limit_memory(most)?;
    bounds::end_with_parent()?;
    // It may have died before the kernel was asked to watch it.
    if u32::try_from(parent) != Ok(std::os::unix::process::parent_id()) {
        return Err(io::Error::other("its parent is gone"));
    }
    let held = bounds::hold(hold);
    // SAFETY: nobody uses descriptor 0, as the caller says.
    let mut line = unsafe { Line::handed() };
    tell_held(&mut line, held.err())?;
    held.map_err(|why| io::Error::other(why.why()))?;
    try_acts(&mut line, parent)?;
    Ok(line)
}

pub fn tell_held(line: &mut Line, unheld: Option<Unheld>) -> io::Result<()> {
    line.send(says::HELD, &[unheld.map_or(0, Unheld::code)])
}

fn try_acts(line: &mut Line, parent: i32) -> io::Result<()> {
    let acts: Vec<(String, String, String)> =
        serde_json::from_slice(&line.receive_only(told::TRY)?)?;
    let ends: Vec<i32> = acts
        .into_iter()
        .map(|(verb, target, mark)| {
            let act = Act { verb, target, mark };
            bounds::end_of(&act, parent)
        })
        .collect();
    line.send(says::TRIED, json!(ends).to_string().as_bytes())
}

pub fn next_job(line: &mut Line) -> io::Result<Job> {
    Ok(serde_json::from_slice(&line.receive_only(told::JOB)?)?)
}

/// Makes the reply to one question.
pub fn converse(line: &mut Line, job: &Job) -> io::Result<()> {
    let most = usize::try_from(job.characters).unwrap_or(usize::MAX);
    match talk::converse(&mut Service(line), &job.handed, most) {
        Ok(reply) => line.send(says::REPLY, &reply.written()),
        Err(why) => line.send(says::END, json!(why).to_string().as_bytes()),
    }
}

/// The service, as the conversation in the helper sees it.
pub(crate) struct Service<'a>(&'a mut Line);

impl Service<'_> {
    /// Asks for a request and returns the status of its answer, or `None` when
    /// it was not sent. Without the service nothing goes on.
    pub fn ask(&mut self, step: Step, said: &[u8]) -> Result<Option<u16>, Why> {
        let mut bytes = vec![step.code()];
        bytes.extend(said);
        match self.exchange(says::ASK, &bytes) {
            Ok((told::STATUS, status)) => match status[..] {
                [low, high] => Ok(Some(u16::from_le_bytes([low, high]))),
                _ => Err(Why::Unsent),
            },
            Ok((told::UNSENT, _)) => Ok(None),
            _ => Err(Why::Unsent),
        }
    }

    fn exchange(&mut self, kind: u8, bytes: &[u8]) -> io::Result<(u8, Vec<u8>)> {
        self.0.send(kind, bytes)?;
        self.0.receive()
    }

    pub fn settle(&mut self, used: &Used) -> Result<(), Why> {
        match self.exchange(says::SETTLE, json!(used).to_string().as_bytes()) {
            Ok((told::SETTLED, _)) => Ok(()),
            _ => Err(Why::Unsent),
        }
    }

    /// Why a status that is no success came.
    pub fn refusal(&mut self, status: u16) -> Why {
        let mut text = Vec::new();
        // What cannot be read is no known error.
        let _ = self.body().take(MOST_OF_ERROR).read_to_end(&mut text);
        let error: Value = serde_json::from_slice(&text).unwrap_or_default();
        let error = &error["error"];
        if is_spend_limit(status, error) {
            Why::SpendLimit
        } else {
            Why::Refused(stream::plain_name(&error["type"]).into())
        }
    }

    pub fn body(&mut self) -> impl Read {
        Body {
            line: self.0,
            piece: io::Cursor::default(),
        }
    }
}

struct Body<'a> {
    line: &'a mut Line,
    piece: io::Cursor<Vec<u8>>,
}

impl Read for Body<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.piece.read(buffer)?;
        if read > 0 || buffer.is_empty() {
            return Ok(read);
        }
        self.line.send(says::MORE, &[])?;
        self.piece = io::Cursor::new(self.line.receive_only(told::PIECE)?);
        self.piece.read(buffer)
    }
}

/// Over a socket pair and with no process. What needs the real bounds is in
/// `tests/talk_bounds.rs`.
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::lookup::Short;

    const LATER: Duration = Duration::from_secs(60);
    const SETTLED: &str = r#"{"figures":[1,2,3,4,0],"stop_reason":"pause_turn","results":0}"#;
    const TEXT: &str = r#"[{"type":"text","text":"x"}]"#;
    const REPLY: &str = "{\"part\":{\"kind\":\"explained\",\"text\":\"x\"}}\n";

    type Told = (u8, Vec<u8>);

    /// The service, with the answers of a provider.
    #[derive(Default)]
    struct Played {
        answers: Vec<(u16, Box<dyn Read>)>,
        /// The reservation with this number is refused.
        refused: Option<usize>,
        /// From the start on.
        is_wound_down: bool,
        reserved: usize,
        settled: Vec<Amount>,
        bodies: Vec<Value>,
        log: Vec<String>,
    }

    impl Played {
        fn with(answers: Vec<(u16, Box<dyn Read>)>) -> Played {
            Played {
                answers,
                ..Played::default()
            }
        }

        /// As many answers as a test may need, each of one byte.
        fn ready() -> Played {
            let one = || (200, Box::new(io::Cursor::new("x")) as Box<dyn Read>);
            Played::with((0..5).map(|_| one()).collect())
        }

        /// What `helper` says over the line, and how the question ends.
        fn against(
            &mut self,
            ends: Duration,
            helper: impl FnOnce(Line) + Send,
        ) -> Result<Reply, Reason> {
            let ends = Instant::now() + ends;
            let (ours, theirs) = UnixStream::pair().unwrap();
            let mut ours = Line {
                stream: ours,
                ends: Some(ends),
            };
            let theirs = Line {
                stream: theirs,
                ends: None,
            };
            let (mut order, _, _) = talk::made_up(ends);
            if self.is_wound_down {
                order.winds_down = Instant::now();
            }
            thread::scope(|scope| {
                scope.spawn(move || helper(theirs));
                let end = attend(&mut ours, &order, self, false);
                drop(ours);
                end
            })
        }

        /// Says these one after the other and returns what was told for each.
        fn hears(&mut self, said: &[(u8, &[u8])]) -> (Result<Reply, Reason>, Vec<Told>) {
            let mut told = Vec::new();
            let end = self.against(LATER, |mut line| {
                line.receive_only(told::JOB).unwrap();
                for (kind, bytes) in said {
                    let Ok(()) = line.send(*kind, bytes) else {
                        return;
                    };
                    let Ok(next) = line.receive() else {
                        return;
                    };
                    told.push(next);
                }
            });
            (end, told)
        }
    }

    impl Desk for Played {
        fn reserve(&mut self, _: Amount, _: Instant) -> Word {
            self.reserved += 1;
            if self.refused == Some(self.reserved) {
                return Word::TooMuch(Short {
                    cost: true,
                    month: false,
                });
            }
            Word::Granted
        }

        fn settle(&mut self, cost: Amount) {
            self.settled.push(cost);
        }

        fn send(&mut self, body: &str) -> Sent {
            self.bodies.push(serde_json::from_str(body).unwrap());
            if self.answers.is_empty() {
                return Sent::Not;
            }
            let (status, body) = self.answers.remove(0);
            Sent::Answered { status, body }
        }

        fn log(&mut self, line: &str) {
            self.log.push(line.into());
        }

        fn is_stopped(&self) -> bool {
            false
        }
    }

    fn ask(step: Step, said: &str) -> Vec<u8> {
        [&[step.code()], said.as_bytes()].concat()
    }

    const MORE: (u8, &[u8]) = (says::MORE, b"");
    const SETTLE: (u8, &[u8]) = (says::SETTLE, SETTLED.as_bytes());

    #[test]
    fn a_made_up_answer_comes_through_in_two_requests() {
        let ends = Instant::now() + LATER;
        let (_, answers, wanted) = talk::made_up(ends);
        assert!(answers[1].len() > PIECE);
        let answers = answers
            .into_iter()
            .map(|it| (200, Box::new(io::Cursor::new(it)) as Box<dyn Read>));
        let mut played = Played::with(answers.collect());
        let reply = played.against(LATER, |mut line| {
            let job = next_job(&mut line).unwrap();
            converse(&mut line, &job).unwrap();
        });
        assert!(reply == Ok(wanted));
        assert_eq!(played.bodies.len(), 2);
        assert_eq!(played.settled.len(), 2);
        let messages = played.bodies[1]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][0]["name"], "web_search");
    }

    /// A paused answer with a call that was cut off, or with nothing in it.
    #[test]
    fn what_cannot_go_on_is_written_up_once_the_time_winds_down() {
        let cut_off = r#"data: {"type":"content_block_start","index":0,"content_block":
data: {"type":"server_tool_use","id":"a","name":"web_search","input":{}}}

data: {"type":"content_block_delta","index":0,"delta":
data: {"type":"input_json_delta","partial_json":"{\"que"}}

data: {"type":"content_block_stop","index":0}

"#;
        for blocks in [cut_off, ""] {
            let paused = format!(
                r#"data: {{"type":"message_start","message":{{"usage":{{"input_tokens":1,
data: "cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":1}}}}}}

{blocks}data: {{"type":"message_delta","delta":{{"stop_reason":"pause_turn"}},
data: "usage":{{"output_tokens":1,"server_tool_use":{{"web_search_requests":0}}}}}}

data: {{"type":"message_stop"}}

"#
            );
            let (_, answers, _) = talk::made_up(Instant::now() + LATER);
            for is_wound_down in [true, false] {
                let bodies = [paused.clone(), answers[1].clone()];
                let bodies = bodies.map(|it| (200, Box::new(io::Cursor::new(it)) as _));
                let mut played = Played::with(bodies.into());
                played.is_wound_down = is_wound_down;
                let end = played.against(LATER, |mut line| {
                    let job = next_job(&mut line).unwrap();
                    // The service may have let go of it by its last word.
                    let _ = converse(&mut line, &job);
                });
                let log = played.log.concat();
                if is_wound_down {
                    assert!(end.is_ok_and(|it| it.met.contains(&Met::Time)), "{log}");
                    assert_eq!(played.bodies[1]["tool_choice"]["type"], "none");
                } else {
                    assert!(end == Err(Reason::Error));
                    assert!(log.contains(NOT_TO_SEND), "{log}");
                    assert_eq!(played.bodies.len(), 1);
                }
            }
        }
    }

    #[test]
    fn what_a_state_does_not_allow_ends_the_question() {
        let first = ask(Step::First, "");
        let first = (says::ASK, &first[..]);
        let go_on = ask(Step::GoOn, TEXT);
        let go_on = (says::ASK, &go_on[..]);
        let write_up = ask(Step::WriteUp, TEXT);
        let write_up = (says::ASK, &write_up[..]);
        let reply = (says::REPLY, REPLY.as_bytes());
        let with_text = ask(Step::First, TEXT);
        let with_text = (says::ASK, &with_text[..]);
        let unknown = [7];
        let marked = (says::SETTLE, &b"{\"figures\":[\"MARKED\"]}"[..]);
        // How many of the messages are allowed, and how many requests go out.
        for (number, (said, requests)) in [
            (&[go_on][..], 0),
            (&[write_up], 0),
            (&[with_text], 0),
            (&[reply], 0),
            (&[MORE], 0),
            (&[SETTLE], 0),
            (&[(says::ASK, &unknown)], 0),
            (&[(says::ASK, b"")], 0),
            (&[(b'?', b"")], 0),
            (&[(says::END, b"\"because\"")], 0),
            (&[(says::END, b"\"no_answer\""), first], 0),
            (&[first, first], 1),
            (&[first, go_on], 1),
            (&[first, reply], 1),
            (&[first, SETTLE], 1),
            (&[first, MORE, marked], 1),
            (&[first, MORE, (says::MORE, b"x")], 1),
            (&[first, MORE, SETTLE, first], 1),
            (&[first, MORE, SETTLE, SETTLE], 1),
            (&[first, MORE, SETTLE, MORE], 1),
            (&[first, MORE, SETTLE, go_on, reply], 2),
            (&[first, MORE, SETTLE, write_up, MORE, SETTLE, go_on], 2),
            (&[first, MORE, SETTLE, write_up, MORE, SETTLE, write_up], 2),
        ]
        .into_iter()
        .enumerate()
        {
            let mut played = Played::ready();
            let (end, told) = played.hears(said);
            assert!(end == Err(Reason::Error), "{number}");
            assert_eq!(played.bodies.len(), requests, "{number}");
            let is_allowed_end = said[0] == (says::END, b"\"no_answer\"");
            let wanted = if is_allowed_end { 0 } else { said.len() - 1 };
            assert_eq!(told.len(), wanted, "{number}");
            let log = played.log.concat();
            assert_eq!(log.contains(AGAINST_RULES), !is_allowed_end, "{number}");
            // Each request has its line, whatever ended it.
            let lines = log.matches("talk request: estimate ").count();
            assert_eq!(lines, requests, "{number}: {log}");
            assert!(!log.contains("MARKED"), "{number}");
        }
    }

    #[test]
    fn after_going_on_is_refused_only_a_write_up_or_an_end_follows() {
        let first = ask(Step::First, "");
        let go_on = ask(Step::GoOn, TEXT);
        let write_up = ask(Step::WriteUp, TEXT);
        let begin = [(says::ASK, &first[..]), MORE, SETTLE, (says::ASK, &go_on)];
        let refused = || Played {
            refused: Some(2),
            ..Played::ready()
        };
        let reply = (says::REPLY, REPLY.as_bytes());

        let mut played = refused();
        let write_up = [(says::ASK, &write_up[..]), MORE, SETTLE, reply];
        let (end, told) = played.hears(&[&begin[..], &write_up].concat());
        assert_eq!(told[3].0, told::UNSENT);
        assert!(end.unwrap().met.contains(&Met::Cost));
        assert_eq!(played.bodies.len(), 2);
        assert_eq!(played.settled.len(), 2);
        assert_eq!(played.bodies[1]["tool_choice"]["type"], "none");

        let end = [(says::END, &b"\"unsent\""[..])];
        let (end, _) = refused().hears(&[&begin[..], &end].concat());
        assert!(end == Err(Reason::Cost));

        for after in [(says::ASK, &go_on[..]), reply] {
            let mut played = refused();
            let (end, _) = played.hears(&[&begin[..], &[after]].concat());
            assert!(end == Err(Reason::Error));
            assert_eq!(played.bodies.len(), 1);
            assert_eq!(played.log.last().unwrap(), AGAINST_RULES);
        }
    }

    #[test]
    fn earlier_answers_stay_and_a_write_up_brings_any_number() {
        let texts = ["one", "two", "three"].map(|it| TEXT.replace(r#""x""#, &format!("{it:?}")));
        let first = ask(Step::First, "");
        let first = (says::ASK, &first[..]);
        let (one, two) = (ask(Step::GoOn, &texts[0]), ask(Step::GoOn, &texts[1]));
        let content = |body: &Value| -> Vec<Value> {
            let messages = body["messages"].as_array().unwrap();
            messages.iter().map(|it| it["content"].clone()).collect()
        };
        let parsed = |it: &String| -> Value { serde_json::from_str(it).unwrap() };

        let mut played = Played::ready();
        let begin = [first, MORE, SETTLE];
        let on = [(says::ASK, &one[..]), MORE, SETTLE, (says::ASK, &two)];
        let _ = played.hears(&[&begin[..], &on].concat());
        let sent = content(&played.bodies[2]);
        assert_eq!(sent[1..], [parsed(&texts[0]), parsed(&texts[1])]);
        assert_eq!(sent[0], content(&played.bodies[0])[0]);

        for count in [0, 1, 3] {
            let said = ask(Step::WriteUp, &texts[..count].join("\n"));
            let mut played = Played::ready();
            let _ = played.hears(&[&begin[..], &[(says::ASK, &said)]].concat());
            let messages = played.bodies[1]["messages"].as_array().unwrap();
            assert_eq!(messages.len(), count + 2);
            let roles: Vec<_> = messages.iter().map(|it| it["role"].clone()).collect();
            assert!(roles[0] == "user" && roles[count + 1] == "user");
            let sent = content(&played.bodies[1]);
            let wanted: Vec<_> = texts[..count].iter().map(parsed).collect();
            assert_eq!(sent[1..=count], wanted);
        }
    }

    #[test]
    fn an_answer_is_handed_on_up_to_its_most_size() {
        for size in [MOST_OF_ANSWER, MOST_OF_ANSWER + 1] {
            let body = Box::new(io::repeat(b'x').take(size));
            let mut played = Played::with(vec![(200, body)]);
            let (mut read, mut last) = (0, 0);
            let _ = played.against(LATER, |mut line| {
                line.receive_only(told::JOB).unwrap();
                line.send(says::ASK, &ask(Step::First, "")).unwrap();
                line.receive_only(told::STATUS).unwrap();
                loop {
                    line.send(says::MORE, &[]).unwrap();
                    let (kind, bytes) = line.receive().unwrap();
                    read += bytes.len() as u64;
                    last = kind;
                    if bytes.is_empty() {
                        break;
                    }
                }
                // Once it is broken off nothing is settled.
                let _ = line.send(says::SETTLE, SETTLED.as_bytes());
                let _ = line.receive();
            });
            assert_eq!(read, MOST_OF_ANSWER);
            // Whoever asks on after the most size has read no end of the answer.
            assert_eq!(last, told::BROKEN);
            assert_eq!(played.settled, []);
        }
    }

    #[test]
    fn a_status_that_is_no_success_is_named_by_known_names_alone() {
        let limit = r#"{"error":{"type":"invalid_request_error",
            "message":"You have reached your specified workspace API usage limits."}}"#;
        for (status, body, reason, line, settled) in [
            (
                400,
                r#"{"error":{"type":"invalid_request_error","message":"MARKED"}}"#,
                Reason::Error,
                "HTTP 400, invalid_request_error",
                1,
            ),
            (
                500,
                r#"{"error":{"type":"MARKED"}}"#,
                Reason::Error,
                "HTTP 500, an error with an unknown name",
                0,
            ),
            (400, limit, Reason::ProviderLimit, "spend limit", 1),
            (200, "data: MARKED\n\n", Reason::Error, "cannot be read", 0),
            (200, "data: {}\n\n", Reason::Error, "was broken off", 0),
        ] {
            let mut played = Played::with(vec![(status, Box::new(io::Cursor::new(body)))]);
            let end = played.against(LATER, |mut line| {
                let job = next_job(&mut line).unwrap();
                converse(&mut line, &job).unwrap();
            });
            assert!(end == Err(reason), "{line}");
            let log = played.log.join("\n");
            assert!(log.contains(line), "{log}");
            assert!(!log.contains("MARKED"), "{log}");
            assert_eq!(played.settled.len(), settled, "{line}");
        }

        // A helper that writes the names itself.
        for (status, why) in [
            (200, r#"{"broken":"MARKED"}"#),
            (500, r#"{"refused":"MARKED"}"#),
        ] {
            let mut played = Played::with(vec![(status, Box::new(io::empty()))]);
            let first = ask(Step::First, "");
            let (end, _) = played.hears(&[(says::ASK, &first), (says::END, why.as_bytes())]);
            assert!(end == Err(Reason::Error));
            let log = played.log.join("\n");
            assert!(log.contains("unknown name"), "{log}");
            assert!(!log.contains("MARKED"), "{log}");
        }
    }

    #[test]
    fn a_line_that_is_cut_slow_or_too_long_ends_the_question() {
        let mut played = Played::ready();
        let end = played.against(LATER, |mut line| {
            line.receive().unwrap();
            line.write(&[says::ASK, 9, 0]).unwrap();
        });
        assert!(end == Err(Reason::Error));
        assert!(played.log[0].contains("is gone"));
        assert_eq!(played.log.len(), 1);

        // Gone, and silent until the time is up, with a request under way.
        for (ends, reason) in [
            (LATER, Reason::Error),
            (Duration::from_millis(300), Reason::Time),
        ] {
            let mut played = Played::ready();
            let end = played.against(ends, |mut line| {
                line.receive_only(told::JOB).unwrap();
                line.send(says::ASK, &ask(Step::First, "")).unwrap();
                line.receive_only(told::STATUS).unwrap();
                if reason == Reason::Time {
                    let _ = line.receive();
                }
            });
            assert!(end == Err(reason));
            assert_eq!(played.settled, []);
            let last = played.log.last().unwrap();
            assert!(last.ends_with("no whole answer"), "{last}");
        }

        let mut played = Played::ready();
        let end = played.against(LATER, |mut line| {
            line.receive().unwrap();
            let too_long = (MOST_SAID as u64 + 1).to_le_bytes();
            let begin = [&[says::REPLY][..], &too_long].concat();
            line.write(&begin).unwrap();
            let _ = line.receive();
        });
        assert!(end == Err(Reason::Error));
        assert_eq!(played.log, [AGAINST_RULES]);

        // Each byte comes in time, and the message does not.
        let begin = Instant::now();
        let mut played = Played::ready();
        let end = played.against(Duration::from_millis(400), |mut line| {
            line.receive().unwrap();
            let length = 1000_u64.to_le_bytes();
            line.write(&[&[says::ASK][..], &length].concat()).unwrap();
            while line.write(b"x").is_ok() {
                thread::sleep(Duration::from_millis(20));
            }
        });
        assert!(end == Err(Reason::Time));
        assert!(begin.elapsed() < Duration::from_secs(10));
    }

    /// A shell plays the helper: this much of a line it can speak.
    #[test]
    fn only_a_signal_after_the_first_word_counts_as_one() {
        const HELD: &str = r"printf 'H\001\000\000\000\000\000\000\000\000' >&0";
        for (script, is_ended_by_signal, why) in [
            (
                format!("{HELD}; kill -ILL $$"),
                true,
                "forbidden acts: signal: 4",
            ),
            (
                format!("{HELD}; exit 3"),
                false,
                "forbidden acts: exit status: 3",
            ),
            (
                format!("{HELD}; printf '\\n a\\tword \\nmore' >&2; exit 3"),
                false,
                "forbidden acts: exit status: 3: a?word",
            ),
            ("kill -ILL $$".into(), false, "did not start: signal: 4"),
            // It lives on without its line, and is killed from here.
            (
                format!("{HELD}; exec sleep 30 <&-"),
                false,
                "forbidden acts",
            ),
        ] {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let (heard, stderr) = UnixStream::pair().unwrap();
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", &script])
                .stdin(OwnedFd::from(theirs))
                .stderr(OwnedFd::from(stderr));
            let ends = Instant::now() + LATER;
            let mut running = Running {
                line: Line {
                    stream: ours,
                    ends: Some(ends),
                },
                heard: Some(heard),
                kept: Kept::start(move || command.spawn(), ends).unwrap(),
            };
            let untried = running.tried(&[Act::new("listen", "")]).err().unwrap();
            assert_eq!(untried.is_ended_by_signal, is_ended_by_signal, "{script}");
            assert!(untried.why.contains(why), "{script}: {}", untried.why);
            if script.contains("sleep") {
                assert!(untried.why.ends_with(why), "{}", untried.why);
            }
        }
    }

    #[test]
    fn of_what_is_heard_one_short_line_is_told() {
        assert_eq!(first_line(" \n\n"), None);
        assert_eq!(first_line("\n \u{1b}[1mé \nb").unwrap(), "?[1m?");
        assert_eq!(first_line(&"x".repeat(5000)).unwrap().len(), MOST_OF_LINE);
    }

    struct Hangs(&'static AtomicBool);

    impl Process for Hangs {
        fn has_ended(&mut self) -> Option<ExitStatus> {
            None
        }

        fn end(&mut self) {
            self.0.store(true, Ordering::SeqCst);
            thread::sleep(LATER);
        }
    }

    #[test]
    fn a_start_or_an_end_that_hangs_holds_nobody_up() {
        static IS_ENDED: AtomicBool = AtomicBool::new(false);
        let begin = Instant::now();
        let kept = Kept::start(|| Ok(Hangs(&IS_ENDED)), begin + LATER).unwrap();
        drop(kept);
        assert!(IS_ENDED.load(Ordering::SeqCst));

        static IS_ENDED_LATE: AtomicBool = AtomicBool::new(false);
        let (go, wait) = mpsc::channel::<()>();
        let start = move || {
            let _ = wait.recv();
            Ok(Hangs(&IS_ENDED_LATE))
        };
        let end = Kept::start(start, Instant::now() + Duration::from_millis(50));
        assert!(end.is_err_and(|error| error.kind() == ErrorKind::TimedOut));
        assert!(begin.elapsed() < LATER / 2);
        // What comes to be after all is ended at once.
        go.send(()).unwrap();
        while !IS_ENDED_LATE.load(Ordering::SeqCst) {
            assert!(begin.elapsed() < LATER, "it is not ended");
            thread::sleep(Duration::from_millis(5));
        }
    }

    const MOST: u64 = 1000;
    const TOO_MUCH: Ending = Ending::Memory(Fault::TooMuch(MOST));

    /// A process with a made-up size, which it has from one look on.
    struct Holds {
        held: Option<u64>,
        looks_before: u32,
        /// How it ends at the kill.
        status: Option<ExitStatus>,
        is_ended: bool,
    }

    impl Holds {
        /// `None` is a size that cannot be seen.
        fn now(held: Option<u64>) -> Holds {
            Holds {
                held,
                looks_before: 0,
                status: None,
                is_ended: false,
            }
        }

        fn kept(self) -> Kept {
            Kept::start(move || Ok(self), Instant::now() + LATER).unwrap()
        }
    }

    impl Process for Holds {
        fn has_ended(&mut self) -> Option<ExitStatus> {
            self.status.filter(|_| self.is_ended)
        }

        fn end(&mut self) {
            self.kill_only();
        }

        fn kill_only(&mut self) {
            self.is_ended = true;
        }

        fn most(&self) -> u64 {
            MOST
        }

        fn memory(&mut self) -> Option<io::Result<u64>> {
            if self.looks_before > 0 {
                self.looks_before -= 1;
                return Some(Ok(1));
            }
            Some(self.held.ok_or_else(|| io::Error::other("not seen")))
        }
    }

    fn running(kept: Kept) -> (Running, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let line = Line {
            stream: ours,
            ends: Some(Instant::now() + LATER),
        };
        (Running::new(line, None, kept).unwrap(), theirs)
    }

    #[test]
    fn a_helper_lives_with_its_limit_to_the_byte_and_not_with_one_more() {
        assert_eq!(Helper::shipped().most, 2_147_483_648);

        let mut kept = Holds::now(Some(MOST)).kept();
        assert!(!kept.has_ended.wait(5 * LOOK));
        assert_eq!(kept.ended(), None);

        for (held, looks_before, ending, line) in [
            (
                Some(MOST + 1),
                0,
                TOO_MUCH,
                "the talk ends: its process took more memory than its limit of 0 MiB",
            ),
            (Some(MOST + 1), 3, TOO_MUCH, "took more memory"),
            (
                None,
                0,
                UNSEEN,
                "the talk ends: its process is killed: its memory cannot be seen",
            ),
        ] {
            let holds = || Holds {
                looks_before,
                ..Holds::now(held)
            };
            let mut kept = holds().kept();
            assert!(kept.has_ended.wait(LATER));
            assert_eq!(kept.ended(), Some(ending));
            assert!(ending.line().contains(line), "{}", ending.line());
            // It is looked at in its last second too.
            assert_eq!(wait_for_its_end(&mut holds()), Some(ending));
        }

        // One that was ending when it could not be looked at.
        let status = ExitStatus::from_raw(3 << 8);
        let holds = Holds {
            status: Some(status),
            ..Holds::now(None)
        };
        let mut kept = holds.kept();
        assert!(kept.has_ended.wait(LATER));
        let itself = Ending::Itself { status, most: MOST };
        assert_eq!(kept.ended(), Some(itself));
    }

    #[test]
    fn a_helper_is_taken_only_after_a_look_at_its_memory() {
        let unseen = "the memory of the talk's process cannot be seen";
        let too_much = "the talk's process took more memory than its limit of 0 MiB";
        for (held, wanted) in [
            (Some(MOST), Ok(())),
            (Some(0), Err(unseen.to_string())),
            (None, Err(unseen.to_string())),
            (Some(MOST + 1), Err(too_much.to_string())),
        ] {
            let (mut running, _theirs) = running(Holds::now(held).kept());
            assert_eq!(running.is_seen(), wanted, "{held:?}");
        }

        // A real one. On Linux the kernel keeps the limit, and nobody looks.
        for (most, is_within) in [(bounds::MOST_MEMORY, true), (1, false)] {
            let start = move || {
                let child = Command::new("/bin/sleep").arg("60").spawn()?;
                Ok(Watched { child, most })
            };
            let kept = Kept::start(start, Instant::now() + LATER).unwrap();
            let (mut running, _theirs) = running(kept);
            let is_taken = running.is_seen().is_ok();
            assert_eq!(is_taken, is_within || cfg!(target_os = "linux"));
        }
    }

    /// A process that is long in going once it is killed.
    struct GoesSlowly {
        holds: Holds,
        takes: Duration,
        begins: Sender<()>,
        goes: Option<Instant>,
    }

    impl GoesSlowly {
        fn new(held: Option<u64>, takes: Duration) -> (GoesSlowly, Receiver<()>) {
            let (begins, has_begun) = mpsc::channel();
            let holds = Holds {
                status: Some(ExitStatus::from_raw(3 << 8)),
                ..Holds::now(held)
            };
            let goes = None;
            let process = GoesSlowly {
                holds,
                takes,
                begins,
                goes,
            };
            (process, has_begun)
        }
    }

    impl Process for GoesSlowly {
        fn has_ended(&mut self) -> Option<ExitStatus> {
            self.holds.is_ended = self.goes.is_some_and(|goes| Instant::now() >= goes);
            self.holds.has_ended()
        }

        fn end(&mut self) {
            self.kill_only();
            while self.has_ended().is_none() {
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn kill_only(&mut self) {
            let takes = self.takes;
            self.goes.get_or_insert_with(|| Instant::now() + takes);
            let _ = self.begins.send(());
        }

        fn most(&self) -> u64 {
            MOST
        }

        fn memory(&mut self) -> Option<io::Result<u64>> {
            self.holds.memory()
        }
    }

    #[test]
    fn a_helper_that_is_long_in_going_holds_up_neither_its_question_nor_how_it_ended() {
        let status = ExitStatus::from_raw(3 << 8);
        let itself = Ending::Itself { status, most: MOST };
        let soon = Duration::from_millis(300);
        for (held, takes, ending) in [
            (Some(MOST + 1), LATER, TOO_MUCH),
            (None, LATER, UNSEEN),
            (None, soon, itself),
        ] {
            let begin = Instant::now();
            let (process, has_begun) = GoesSlowly::new(held, takes);
            let mut kept = Kept::start(move || Ok(process), begin + LATER).unwrap();
            has_begun.recv().unwrap();
            // By now it is settled that it ends, and how is found out.
            assert_eq!(kept.ended(), Some(ending));
            assert!(kept.has_ended.wait(LATER / 6), "{ending:?}");
            // Nobody answers a look any more, and nobody waits for one.
            let look = kept.look(LATER).map_err(|error| error.kind());
            assert_eq!(look, Err(ErrorKind::UnexpectedEof));
            drop(kept);
            assert!(begin.elapsed() < LATER / 2, "{ending:?}");
        }
    }

    /// It is killed and not gone, and so its end of the line stays open.
    #[test]
    fn a_line_is_not_waited_for_when_its_helper_is_long_in_going() {
        let begin = Instant::now();
        let (process, has_begun) = GoesSlowly::new(Some(MOST + 1), LATER);
        let kept = Kept::start(move || Ok(process), begin + LATER).unwrap();
        let (mut running, theirs) = running(kept);
        let mut theirs = Line {
            stream: theirs,
            ends: None,
        };
        theirs.send(SETTLE.0, SETTLE.1).unwrap();
        has_begun.recv().unwrap();
        // What it said before is still heard.
        assert_eq!(running.line.receive().unwrap().0, says::SETTLE);
        let error = running.line.receive().unwrap_err();
        assert!(begin.elapsed() < LATER / 2);
        let (why, _) = running.lost(Stage::MadeUp, &error);
        assert_eq!(why, Fault::TooMuch(MOST).why());
    }

    #[test]
    fn no_helper_is_good_that_was_killed_for_its_memory_at_the_made_up_question() {
        let too_much = Fault::TooMuch(MOST).why();
        for (held, wanted) in [(MOST, Ok(())), (MOST + 1, Err(too_much))] {
            let (mut running, theirs) = running(Holds::now(Some(held)).kept());
            if held > MOST {
                assert!(running.kept.has_ended.wait(LATER));
            }
            // Its answers lie ready all the same.
            let helper = thread::spawn(move || {
                let mut line = Line {
                    stream: theirs,
                    ends: None,
                };
                let job = next_job(&mut line).unwrap();
                let _ = converse(&mut line, &job);
            });
            let end = made_up_question(&mut running, Instant::now() + LATER);
            drop(running);
            helper.join().unwrap();
            assert_eq!(end, wanted);
        }
    }

    /// What its looks show, the last one first, and then no more than it may.
    struct Changes(Vec<Option<u64>>);

    impl Process for Changes {
        fn has_ended(&mut self) -> Option<ExitStatus> {
            None
        }

        fn end(&mut self) {}

        fn most(&self) -> u64 {
            MOST
        }

        fn memory(&mut self) -> Option<io::Result<u64>> {
            let held = self.0.pop().unwrap_or(Some(1));
            Some(held.ok_or_else(|| io::Error::other("not seen")))
        }
    }

    #[test]
    fn what_one_look_shows_is_not_taken_back_by_the_next() {
        for (held, fault) in [
            (None, Fault::Unseen),
            (Some(0), Fault::Unseen),
            (Some(MOST + 1), Fault::TooMuch(MOST)),
        ] {
            let (ask, asked) = mpsc::channel();
            let (tell, told) = mpsc::channel();
            ask.send(Asked::Look(tell)).unwrap();
            drop(ask);
            watch(&mut Changes(vec![held]), asked);
            assert_eq!(told.recv().unwrap(), Some(fault), "{held:?}");
        }
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn how_a_helper_ended_is_known_before_and_after_its_thread_is_gone() {
        for (script, waits) in [("exit 3", true), ("sleep 0.3; exit 3", false)] {
            let mut command = shell(script);
            let start = move || command.spawn();
            let mut kept = Kept::start(start, Instant::now() + LATER).unwrap();
            if waits {
                assert!(kept.has_ended.wait(LATER));
                // The word of it is followed by the end of the thread.
                thread::sleep(5 * LOOK);
            }
            for _ in 0..2 {
                let Some(Ending::Itself { status, .. }) = kept.ending() else {
                    panic!("{script}: it is not known");
                };
                assert_eq!(status.code(), Some(3));
            }
        }
    }

    /// Where a provider says nothing more.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Silent {
        Request,
        Body,
        /// While it connects, which nothing interrupts.
        Connecting,
    }

    /// The second is raised once the service waits for it.
    struct SilentLine(Silent, Stop);

    #[derive(Clone)]
    struct SilentWay {
        silent: Silent,
        is_waited_for: Stop,
        stop: Stop,
    }

    impl crate::connection::Line for SilentLine {
        fn open(&self, stop: &Stop) -> Box<dyn crate::connection::Connection> {
            Box::new(SilentWay {
                silent: self.0,
                is_waited_for: self.1.clone(),
                stop: stop.clone(),
            })
        }
    }

    impl crate::connection::Connection for SilentWay {
        fn send(&self, _: &str, _: &crate::key::Key, _: Instant) -> Sent {
            match self.silent {
                Silent::Request => {
                    self.is_waited_for.raise();
                    self.stop.wait(LATER);
                    Sent::Broken
                }
                Silent::Body => Sent::Answered {
                    status: 200,
                    body: Box::new(self.clone()),
                },
                Silent::Connecting => {
                    self.is_waited_for.raise();
                    // Until the end of the helper is known.
                    assert!(self.stop.wait(LATER));
                    Sent::Not
                }
            }
        }
    }

    impl Read for SilentWay {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.is_waited_for.raise();
            self.stop.wait(LATER);
            Err(ErrorKind::ConnectionReset.into())
        }
    }

    #[test]
    fn a_helper_that_ends_ends_its_question_while_the_provider_is_silent() {
        // It asks for the first request and for the first bytes of its answer.
        const ASKS: &str = r"printf 'A\001\000\000\000\000\000\000\000\000' >&0
            printf 'M\000\000\000\000\000\000\000\000' >&0";
        for silent in [Silent::Request, Silent::Body, Silent::Connecting] {
            let begin = Instant::now();
            let is_waited_for = Stop::default();
            let (mut running, theirs) = {
                let (ours, theirs) = UnixStream::pair().unwrap();
                // It ends once the service waits for the provider: then the
                // other end of its stdout is closed.
                let (held, stdout) = UnixStream::pair().unwrap();
                is_waited_for.on_raise(move || drop(held));
                let mut command = shell(&format!("{ASKS}; read x <&1; exit 3"));
                command.stdin(OwnedFd::from(theirs.try_clone().unwrap()));
                command.stdout(OwnedFd::from(stdout));
                let kept = Kept::start(move || command.spawn(), begin + LATER).unwrap();
                let (mut running, _) = running(kept);
                running.line.stream = ours;
                (running, theirs)
            };
            // Only the helper holds the other end now.
            drop(theirs);

            let (order, _, _) = talk::made_up(begin + LATER);
            let (purse, news) = crate::lookup::Purse::new();
            let service = thread::spawn(move || {
                let mut settled = Vec::new();
                for it in news {
                    match it {
                        News::Reserve(it) => it.word.send(Word::Granted).unwrap(),
                        News::Settle(cost) => settled.push(cost),
                        _ => {}
                    }
                }
                settled
            });
            let helper = Helper::shipped();
            let line = SilentLine(silent, is_waited_for);
            let provider = crate::conversation::Provider::stand_in("no-key", line, helper);
            let (stop, its_stop) = (Stop::default(), Stop::default());
            let way = provider.way("the talk", Path::new("/"), &purse, &its_stop, order.ends);
            let way = way.ok().unwrap();
            let mut log = Vec::new();
            let mut heard = |line: &str| log.push(line.to_string());
            let end = at_work(&mut running, &order, way, &stop, &its_stop, &mut heard);

            assert!(end == Err(Reason::Error), "{silent:?}");
            assert!(begin.elapsed() < LATER / 2, "{silent:?}");
            assert_eq!(log[0], format!("{GONE}: exit status: 3"), "{silent:?}");
            assert!(log[1].ends_with("no whole answer"), "{log:?}");
            assert_eq!(log.len(), 2, "{log:?}");
            drop(purse);
            // Only what was never sent is given back.
            let given_back = service.join().unwrap();
            assert_eq!(given_back.len(), usize::from(silent == Silent::Connecting));
        }
    }

    /// Its helper's end is known from one question after it on.
    struct Ends {
        played: Played,
        ending: Ending,
        asked_before: usize,
    }

    impl Desk for Ends {
        fn reserve(&mut self, amount: Amount, until: Instant) -> Word {
            self.played.reserve(amount, until)
        }

        fn settle(&mut self, cost: Amount) {
            self.played.settle(cost);
        }

        fn send(&mut self, body: &str) -> Sent {
            self.played.send(body)
        }

        fn log(&mut self, line: &str) {
            self.played.log(line);
        }

        fn is_stopped(&self) -> bool {
            false
        }

        fn ended(&mut self) -> Option<Ending> {
            if self.asked_before == 0 {
                return Some(self.ending);
            }
            self.asked_before -= 1;
            None
        }
    }

    /// All that it said lies ready, its reply too.
    #[test]
    fn a_reply_is_taken_only_if_its_helper_was_not_killed_for_its_memory_before() {
        let status = ExitStatus::from_raw(0);
        let itself = Ending::Itself { status, most: MOST };
        // The end is asked for at the request, once its money is reserved, at
        // the bytes, at the reply and once that is read.
        for (ending, asked_before, refused, requests, settled, is_taken) in [
            (TOO_MUCH, 0, None, 0, 0, false),
            (TOO_MUCH, 1, None, 0, 1, false),
            (itself, 1, None, 0, 1, false),
            // The refusal does not hide the end.
            (TOO_MUCH, 1, Some(1), 0, 0, false),
            (TOO_MUCH, 2, None, 1, 0, false),
            (TOO_MUCH, 3, None, 1, 1, false),
            (UNSEEN, 3, None, 1, 1, false),
            (TOO_MUCH, 4, None, 1, 1, false),
            (TOO_MUCH, 5, None, 1, 1, true),
            (itself, 3, None, 1, 1, true),
        ] {
            let ends = Instant::now() + LATER;
            let (ours, theirs) = UnixStream::pair().unwrap();
            let mut ours = Line {
                stream: ours,
                ends: Some(ends),
            };
            let mut theirs = Line {
                stream: theirs,
                ends: None,
            };
            let first = ask(Step::First, "");
            let reply = (says::REPLY, REPLY.as_bytes());
            for (kind, bytes) in [(says::ASK, &first[..]), MORE, SETTLE, reply] {
                theirs.send(kind, bytes).unwrap();
            }
            let mut desk = Ends {
                played: Played {
                    refused,
                    ..Played::ready()
                },
                ending,
                asked_before,
            };
            let (order, _, _) = talk::made_up(ends);
            let end = attend(&mut ours, &order, &mut desk, false);
            let case = format!("{ending:?} after {asked_before}");
            assert_eq!(end.is_ok(), is_taken, "{case}");
            assert_eq!(desk.played.bodies.len(), requests, "{case}");
            assert_eq!(desk.played.settled.len(), settled, "{case}");
            let is_named = desk.played.log.contains(&ending.line());
            assert_eq!(is_named, !is_taken, "{case}");
        }
    }
}

//! shirabe with a look-up that the tests steer. Not for use.
//!
//! It goes by files in `<home>/stand-in/`:
//!
//! | File | Meaning |
//! | --- | --- |
//! | `calls` | Written here: one line for each look-up begun |
//! | `cost` | What the job has cost so far; read again and again |
//! | `page` | The look-up returns this page |
//! | `error` | The look-up fails |
//! | `hold` | While it is there, a stop is ignored |
//! | `late-page` | Returned instead of a failure when the look-up is stopped |
//! | `minute-ms`, `grace-ms`, `pulse-ms` | The lengths of time, read at the start |
//!
//! With one of these the real look-up runs instead, against a stand-in of the
//! provider. No key file is ever opened here, and no other address than this
//! machine's own can be named:
//!
//! | File | Meaning |
//! | --- | --- |
//! | `replies/<n>` | The answer to request n: its HTTP status on the first line, then its body. Until the file is there the request is under way |
//! | `port` | Requests go to a listener on this port of 127.0.0.1 |
//!
//! Beside `replies/` it writes `requests/<n>.json`, the body of request n, and
//! first `requests/<n>.reserved`, what the job's file held as reserved when the
//! request went out.
//!
//! The talk always asks such a provider, by files of its own with numbers of
//! their own: `talk-replies/<n>`, `talk-requests/<n>.json` and
//! `talk-requests/<n>.reserved`. An answer with the status `200 broken` breaks
//! off after its body. Two more files are for the talk alone:
//!
//! | File | Meaning |
//! | --- | --- |
//! | `talk-port` | Requests go to a listener on this port of 127.0.0.1 |
//! | `bounds` | Which helper reads the answers; without it that of shirabe. Read at the start and at each question |
//!
//! | Helper | What it does |
//! | --- | --- |
//! | `none` | It has no bounds |
//! | `unset` | Its bounds cannot be set |
//! | `silent-start` | It says nothing at all |
//! | `silent-before` | At a question it stops before it asks for the first request |
//! | `silent-after` | At a question it stops once its request is out |
//! | `dies-at-start` | It ends by a signal before its first word; it has no bounds |
//! | `dies-trying` | The same when it is to try the acts |
//! | `panics-trying` | It panics when it is to try the acts |
//! | `dies-after` | At a question it ends by a signal once its request is out |
//! | `takes-memory` | At a question it takes more and more memory once its request is answered, up to 288 MiB, and then stops. Its limit is 256 MiB |
//! | `tells` | It replies with its own arguments and environment |
//! | `lies-<lie>` | At a question it does what it may not; see `lie` |
//!
//! `shirabe-stand-in try-bounds <where>` reads acts from stdin, as JSON, and
//! prints how each ended: `outside`, in the helper of shirabe (`all`), in that
//! after it became its own program again (`again`), or with one layer of the
//! bounds of Linux alone (`files`, `calls`). With `wrong-parent` the helper gets
//! the number of a process that did not start it.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shirabe::helper::{self, Act, Around, Hold, Unheld, Untried, says, told};
use shirabe::{
    Amount, Connection, Helper, Http, Key, Line, LookUp, Order, Pace, Provider, Purse, Reason,
    Reply, Sent, Stop, Talk, TalkOrder,
};

const TURN: Duration = Duration::from_millis(10);
const NO_KEY: &str = "stand-in-key";
/// The command of the helpers that are not those of shirabe.
const HELPER: &str = "stand-in-helper";
const TAKES_MEMORY: &str = "takes-memory";
/// What it takes at a time.
const MEMORY_PIECE: usize = 16 << 20;

/// The limit to the memory of this helper, in bytes.
fn memory_of(which: &str) -> u64 {
    if which == TAKES_MEMORY {
        256 << 20
    } else {
        helper::MOST_MEMORY
    }
}

struct Steered {
    home: PathBuf,
}

impl Steered {
    fn path(&self, name: &str) -> PathBuf {
        self.home.join("stand-in").join(name)
    }

    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path(name)).ok()
    }

    fn length(&self, name: &str, real: Duration) -> Duration {
        self.read(name)
            .and_then(|text| text.trim().parse().ok())
            .map_or(real, Duration::from_millis)
    }

    fn pace(&self) -> Pace {
        Pace {
            minute: self.length("minute-ms", Pace::REAL.minute),
            grace: self.length("grace-ms", Pace::REAL.grace),
            pulse: self.length("pulse-ms", Pace::REAL.pulse),
        }
    }

    /// The real look-up, when the tests gave it a provider.
    fn provider(&self) -> Option<Provider> {
        if self.path("replies").is_dir() {
            let line = Scripted {
                home: self.home.clone(),
                files: LOOK_UP,
            };
            return Some(Provider::stand_in(NO_KEY, line, of_shirabe()));
        }
        let port = self.read("port")?.trim().parse().ok()?;
        Some(Provider::stand_in(NO_KEY, Http::local(port), of_shirabe()))
    }

    fn talk_provider(&self) -> Provider {
        let helper = match self.read("bounds") {
            None => of_shirabe(),
            Some(which) => {
                let around = match which.trim() {
                    "none" | "dies-at-start" | "dies-trying" => Around::Nothing,
                    "unset" => Around::Missing,
                    _ => Around::Bounds,
                };
                let which = which.trim();
                Helper::stand_in(HELPER, &[which], around).with_memory(memory_of(which))
            }
        };
        if let Some(port) = self.read("talk-port") {
            // A wrong number is a fault of the test, and nobody listens at 0.
            let port = port.trim().parse().unwrap_or(0);
            return Provider::stand_in(NO_KEY, Http::local(port), helper);
        }
        let line = Scripted {
            home: self.home.clone(),
            files: TALK,
        };
        Provider::stand_in(NO_KEY, line, helper)
    }
}

/// The one that the shipped program starts.
fn of_shirabe() -> Helper {
    Helper::stand_in(helper::COMMAND, &[], Around::Bounds)
}

impl LookUp for Steered {
    fn look_up(&self, order: &Order, purse: &Purse, stop: &Stop) -> Result<String, Reason> {
        if let Some(provider) = self.provider() {
            return provider.look_up(order, purse, stop);
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path("calls"))
            .and_then(|mut calls| calls.write_all(b"look-up\n"))
            .map_err(|_| Reason::Error)?;
        let mut told = None;
        loop {
            let now = self.read("cost").and_then(|text| Amount::parse(&text));
            if let Some(amount) = now.filter(|_| now != told) {
                purse.cost_so_far(amount);
                told = now;
            }
            if stop.wait(TURN) {
                if self.read("hold").is_none() {
                    return self.read("late-page").ok_or(Reason::Error);
                }
                thread::sleep(TURN);
            } else if let Some(page) = self.read("page") {
                return Ok(page);
            } else if self.read("error").is_some() {
                return Err(Reason::Error);
            }
        }
    }
}

impl Talk for Steered {
    fn answer(&self, order: &TalkOrder, purse: &Purse, stop: &Stop) -> Result<Reply, Reason> {
        self.talk_provider().answer(order, purse, stop)
    }

    fn check(&self, folder: &Path, home: &Path) -> Result<(), String> {
        self.talk_provider().check(folder, home)
    }
}

/// Where the files of one kind are, so that two jobs at once do not mix.
#[derive(Clone, Copy)]
struct Files {
    replies: &'static str,
    requests: &'static str,
    /// The field of the record that names the job.
    newest: &'static str,
}

const LOOK_UP: Files = Files {
    replies: "stand-in/replies",
    requests: "stand-in/requests",
    newest: "newest",
};
const TALK: Files = Files {
    replies: "stand-in/talk-replies",
    requests: "stand-in/talk-requests",
    newest: "newest_talk",
};

/// A provider made of files.
struct Scripted {
    home: PathBuf,
    files: Files,
}

impl Line for Scripted {
    fn open(&self, stop: &Stop) -> Box<dyn Connection> {
        Box::new(Script {
            home: self.home.clone(),
            files: self.files,
            stop: stop.clone(),
        })
    }
}

struct Script {
    home: PathBuf,
    files: Files,
    stop: Stop,
}

impl Script {
    /// What the newest job's file holds as reserved, or nothing.
    fn reserved(&self) -> Option<String> {
        let folder = self.home.join(if cfg!(target_os = "macos") {
            "Library/Application Support/shirabe"
        } else {
            ".local/share/shirabe"
        });
        let read =
            |path: &Path| -> Option<Value> { serde_json::from_slice(&fs::read(path).ok()?).ok() };
        let record = read(&folder.join("record.json"))?;
        let newest = record[self.files.newest].as_str()?;
        let job = read(&folder.join("jobs").join(format!("{newest}.json")))?;
        job["reserved"].as_str().map(str::to_owned)
    }
}

impl Connection for Script {
    fn send(&self, body: &str, _: &Key, ends: Instant) -> Sent {
        let requests = self.home.join(self.files.requests);
        let number = (1..)
            .find(|number| !requests.join(format!("{number}.json")).exists())
            .unwrap_or(1);
        let put = |name: String, content: &str| {
            let new = requests.join("being-written");
            fs::create_dir_all(&requests)
                .and_then(|()| fs::write(&new, content))
                .and_then(|()| fs::rename(&new, requests.join(name)))
        };
        let reserved = self.reserved().unwrap_or_default();
        if put(format!("{number}.reserved"), &reserved).is_err()
            || put(format!("{number}.json"), body).is_err()
        {
            return Sent::Not;
        }
        let reply = self.home.join(self.files.replies).join(number.to_string());
        loop {
            if let Ok(reply) = fs::read_to_string(&reply) {
                let (status, body) = reply.split_once('\n').unwrap_or((&reply, ""));
                let body = Cursor::new(body.to_owned());
                if status == "200 broken" {
                    return Sent::Answered {
                        status: 200,
                        body: Box::new(body.chain(Broken)),
                    };
                }
                return match status.parse() {
                    Ok(status) => Sent::Answered {
                        status,
                        body: Box::new(body),
                    },
                    Err(_) => Sent::Broken,
                };
            }
            if self.stop.wait(TURN) || Instant::now() >= ends {
                return Sent::Broken;
            }
        }
    }
}

/// A connection that was lost.
struct Broken;

impl Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::ConnectionReset.into())
    }
}

fn wrong(what: &str) -> io::Error {
    io::Error::other(what.to_owned())
}

/// A helper that is not as that of shirabe. It is the first act of its process,
/// which makes only one of the lines below.
fn help(parent: i32, which: &str) -> io::Result<()> {
    let hold = match which {
        // SAFETY: nothing else of this process uses descriptor 0.
        "silent-start" => return wait_for_end(&mut unsafe { helper::Line::handed() }),
        "unset" => {
            // SAFETY: nothing else of this process uses descriptor 0.
            let mut line = unsafe { helper::Line::handed() };
            helper::tell_held(&mut line, Some(Unheld::Landlock))?;
            return wait_for_end(&mut line);
        }
        "dies-at-start" => process::abort(),
        "dies-trying" | "panics-trying" => {
            // SAFETY: nothing else of this process uses descriptor 0.
            let mut line = unsafe { helper::Line::handed() };
            helper::tell_held(&mut line, None)?;
            line.receive()?;
            if which == "dies-trying" {
                process::abort();
            }
            panic!("a made-up fault");
        }
        "none" => Hold::Nothing,
        "files" => Hold::Files,
        "calls" => Hold::Calls,
        _ => Hold::All,
    };
    // The first process of the system started no helper.
    let parent = if which == "wrong-parent" { 1 } else { parent };
    // SAFETY: this process has only read its arguments until now.
    let mut line = unsafe { helper::enter(parent, hold, memory_of(which)) }?;
    let job = helper::next_job(&mut line)?;
    if job.is_made_up {
        return helper::converse(&mut line, &job);
    }
    match which {
        "silent-before" => {}
        "silent-after" => drop(ask(&mut line, FIRST, "")?),
        "dies-after" => {
            ask(&mut line, FIRST, "")?;
            process::abort();
        }
        TAKES_MEMORY => {
            // Its request is sent and reserved by then, and never settled.
            ask(&mut line, FIRST, "")?;
            // It ends by itself, so that no machine is filled without a limit.
            let taken: Vec<_> = (0..18).map(|_| vec![1_u8; MEMORY_PIECE]).collect();
            wait_for_end(&mut line)?;
            drop(std::hint::black_box(taken));
        }
        "tells" => {
            let told: Vec<_> = env::args()
                .chain(env::vars().map(|(name, value)| format!("{name}={value}")))
                .collect();
            answered(&mut line, FIRST, "")?;
            let text = told.join("\n");
            let part = json!({"part": {"kind": "explained", "text": text}});
            line.send(says::REPLY, format!("{part}\n").as_bytes())?;
        }
        _ => {
            let lie_told = which.strip_prefix("lies-").ok_or(wrong("no such helper"))?;
            lie(&mut line, lie_told)?;
        }
    }
    wait_for_end(&mut line)
}

/// Until the service lets go of it.
fn wait_for_end(line: &mut helper::Line) -> io::Result<()> {
    while line.receive().is_ok() {}
    Ok(())
}

/// The steps of a question, as they stand on the line.
const FIRST: u8 = 0;
const GO_ON: u8 = 1;
const WRITE_UP: u8 = 2;

fn ask(line: &mut helper::Line, step: u8, said: &str) -> io::Result<(u8, Vec<u8>)> {
    line.send(says::ASK, &[&[step], said.as_bytes()].concat())?;
    line.receive()
}

/// Reads an answer until it ends or breaks off.
fn read(line: &mut helper::Line) -> io::Result<()> {
    loop {
        line.send(says::MORE, &[])?;
        match line.receive()? {
            (told::PIECE, piece) if !piece.is_empty() => {}
            _ => return Ok(()),
        }
    }
}

/// As the tests have it: 100 tokens read, 20 and 30 of the cache, 40 written.
fn settle(line: &mut helper::Line, figures: Value) -> io::Result<()> {
    let used = json!({"figures": figures, "stop_reason": "pause_turn", "results": 0});
    line.send(says::SETTLE, used.to_string().as_bytes())?;
    line.receive().map(drop)
}

/// A whole request with its answer.
fn answered(line: &mut helper::Line, step: u8, said: &str) -> io::Result<()> {
    ask(line, step, said)?;
    read(line)?;
    settle(line, json!([100, 20, 30, 40, 0]))
}

const TEXT: &str = r#"[{"type":"text","text":"x"}]"#;
const REPLY: &[u8] = b"{\"part\":{\"kind\":\"explained\",\"text\":\"x\"}}\n";

/// What a helper that was taken over might try.
fn lie(line: &mut helper::Line, which: &str) -> io::Result<()> {
    let go_on = |line: &mut helper::Line, said: &str| {
        answered(line, FIRST, "")?;
        ask(line, GO_ON, said).map(drop)
    };
    match which {
        "first-with-more" => ask(line, FIRST, TEXT).map(drop),
        "empty" => go_on(line, "[]"),
        "other-kind" => go_on(line, r#"[{"type":"image"}]"#),
        "other-tool" => go_on(
            line,
            r#"[{"type":"server_tool_use","id":"a","name":"bash","input":{}}]"#,
        ),
        // That the conversation is smaller than the question was.
        "small" => {
            ask(line, FIRST, "")?;
            read(line)?;
            settle(line, json!([1, 0, 0, 0, 0]))?;
            ask(line, GO_ON, TEXT)?;
            line.send(says::REPLY, REPLY)
        }
        "second-write-up" => {
            answered(line, FIRST, "")?;
            answered(line, WRITE_UP, TEXT)?;
            ask(line, WRITE_UP, TEXT).map(drop)
        }
        "label" => {
            answered(line, FIRST, "")?;
            let part = json!({"part": {"kind": "cited", "text": "x"}});
            let label = json!({"handed": {"handed": "decision", "number": 1}});
            line.send(says::REPLY, format!("{part}\n{label}\n").as_bytes())
        }
        "ask-too-early" => {
            answered(line, FIRST, "")?;
            ask(line, GO_ON, TEXT)?;
            ask(line, GO_ON, TEXT).map(drop)
        }
        "reply-too-early" => {
            answered(line, FIRST, "")?;
            ask(line, GO_ON, TEXT)?;
            line.send(says::REPLY, REPLY)
        }
        // Also for an answer that is too long, which is ended like one that
        // breaks off.
        "settle-after-the-end" => {
            ask(line, FIRST, "")?;
            read(line)?;
            read(line)?;
            settle(line, json!([1, 0, 0, 0, 0]))
        }
        "figures" => {
            ask(line, FIRST, "")?;
            read(line)?;
            settle(line, json!(["MARKED-TEXT", 0, 0, 0, 0]))
        }
        _ => Err(wrong("no such lie")),
    }
}

/// Of an act at which the helper was ended by a signal.
const ENDED: i32 = -1;

/// How each act ended in a helper of its own.
fn try_inside(place: &str, acts: &[Act]) -> Result<Vec<i32>, Untried> {
    let helper = match place {
        "all" | "again" => of_shirabe(),
        place => Helper::stand_in(HELPER, &[place], Around::Bounds),
    };
    let ends = Instant::now() + Duration::from_secs(30);
    let mut running = helper.start(ends, true)?;
    if place == "again" {
        become_again(&mut running.line).map_err(|error| error.to_string())?;
    }
    running.tried(acts)
}

/// On macOS a library of the system ends the process that looks for a host
/// inside the bounds: it may not even ask for its own number. So that act gets a
/// helper of its own there, and no other act may end like this.
fn try_all_inside(place: &str, acts: &[Act]) -> Result<Vec<i32>, Untried> {
    let may_end_it = |act: &&Act| cfg!(target_os = "macos") && act.verb == "resolve";
    let others: Vec<Act> = acts.iter().filter(|it| !may_end_it(it)).cloned().collect();
    let mut ends = try_inside(place, &others)?.into_iter();
    let mut all = Vec::new();
    for act in acts {
        if may_end_it(&act) {
            match try_inside(place, std::slice::from_ref(act)) {
                Ok(end) => all.extend(end),
                Err(untried) if untried.is_ended_by_signal => all.push(ENDED),
                Err(untried) => return Err(untried),
            }
        } else {
            all.extend(ends.next());
        }
    }
    Ok(all)
}

/// Prints how each act ended, or says why none was tried.
fn try_bounds(place: &str) -> Result<(), String> {
    let text = io::read_to_string(io::stdin()).map_err(|error| error.to_string())?;
    let acts: Vec<(String, String, String)> =
        serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let acts: Vec<Act> = acts
        .into_iter()
        .map(|(verb, target, mark)| Act { verb, target, mark })
        .collect();
    let ends = if place == "outside" {
        let parent = std::os::unix::process::parent_id() as i32;
        acts.iter().map(|act| helper::end_of(act, parent)).collect()
    } else {
        helper::keep_descriptors().map_err(|error| error.to_string())?;
        try_all_inside(place, &acts).map_err(|untried| untried.why)?
    };
    println!("{}", json!(ends));
    Ok(())
}

/// The new program then begins as the first one did.
fn become_again(line: &mut helper::Line) -> io::Result<()> {
    let program = env::current_exe()?.canonicalize()?;
    let program = program.to_str().ok_or(wrong("its path is not UTF-8"))?;
    line.receive()?;
    let acts = json!([["become", program, helper::COMMAND]]);
    line.send(told::TRY, acts.to_string().as_bytes())
}

fn main() -> ExitCode {
    let words: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words[..] {
        [HELPER, parent, which] => {
            let end = parent
                .parse()
                .map_err(|_| wrong("no parent"))
                .and_then(|parent| help(parent, which));
            return ExitCode::from(u8::from(end.is_err()));
        }
        ["try-bounds", place] => {
            if let Err(why) = try_bounds(place) {
                eprintln!("{why}");
                process::exit(1);
            }
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let steered = Steered {
        home: PathBuf::from(env::var_os("HOME").unwrap_or_default()),
    };
    let pace = steered.pace();
    // SAFETY: the files of the pace are closed again, and `steered` holds a path.
    unsafe { shirabe::main(steered, move || pace) }
}

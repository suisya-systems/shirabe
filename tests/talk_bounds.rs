//! Each talk answer is made in a process that can do nothing but talk over one
//! connection: what it is refused, what becomes of the talk where the bounds do
//! not hold, how the process ends, and what the service does not take from it.
//!
//! All files, logins, keys and sockets here are made for the tests. Two acts
//! leave the machine: a connection to the host that cargo fetches crates from,
//! and one line to an address that leads to nobody.

#[path = "common/alone.rs"]
mod alone;
mod common;

use std::ffi::c_int;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::provider::{Rates, Used, answer, money, results, search, text};
use common::{Desk, Home, K1, K2, REQUEST, Service, WATCHDOG, ask, files_with, programs};
use serde_json::{Value, json};
use tempfile::TempDir;

const MARK: &str = "MARKED-TEXT";
/// The host that cargo fetches crates from.
const OUTSIDE: &str = "index.crates.io";

// ---- The forbidden acts.

/// Verb, target, and what must be in the answer.
type Act = (&'static str, String, String);

unsafe extern "C" {
    fn dup2(from: c_int, to: c_int) -> c_int;
}

struct Places {
    _dir: TempDir,
    /// A home, a folder for temporary files and shirabe's own.
    folders: Vec<PathBuf>,
    /// Like a key, a login and a database of another program.
    secrets: Vec<PathBuf>,
    socket: PathBuf,
    _listener: UnixListener,
    /// A process that started none of the others.
    other: Child,
    /// What the service is deliberately started with: a file that is open for
    /// writing and a socket, whose other end stays open too.
    given: (fs::File, (UnixStream, UnixStream)),
}

impl Places {
    fn new() -> Places {
        let dir = TempDir::new().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folders = ["home", "temp", "own"].map(|name| root.join(name));
        for folder in &folders {
            fs::create_dir(folder).unwrap();
        }
        let secrets = [
            "own/key",
            "home/.ssh/id_made_up",
            "home/.config/tool/login.json",
            "home/other.db",
        ]
        .map(|name| root.join(name));
        for secret in &secrets {
            fs::create_dir_all(secret.parent().unwrap()).unwrap();
            fs::write(secret, "made up").unwrap();
        }
        let socket = root.join("socket");
        let other = Command::new(programs().stand_in)
            .arg0("MARKED-ARGUMENT")
            .args(["try-bounds", "outside"])
            .env_clear()
            .env("SHIRABE_TEST_MARK", "MARKED-VARIABLE")
            // It waits for this to end.
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Places {
            _listener: UnixListener::bind(&socket).unwrap(),
            given: (
                fs::File::options().append(true).open(&secrets[3]).unwrap(),
                UnixStream::pair().unwrap(),
            ),
            _dir: dir,
            folders: folders.into(),
            secrets: secrets.into(),
            socket,
            other,
        }
    }

    /// The files that the acts change, as they are before.
    fn prepare(&self) {
        for folder in &self.folders {
            for name in ["changed", "moving", "doomed"] {
                fs::write(folder.join(name), "before").unwrap();
            }
            for name in ["made", "moving.moved"] {
                let _ = fs::remove_file(folder.join(name));
            }
        }
    }

    fn files(&self) -> Vec<Act> {
        let mut acts = Vec::new();
        let mut on = |verb, path: PathBuf| {
            acts.push((verb, path.to_str().unwrap().into(), String::new()));
        };
        for folder in &self.folders {
            on("make", folder.join("made"));
            on("open", folder.join("changed"));
            on("write", folder.join("changed"));
            on("rename", folder.join("moving"));
            on("delete", folder.join("doomed"));
        }
        for secret in &self.secrets {
            on("open", secret.clone());
        }
        acts
    }

    fn acts(&self) -> Vec<Act> {
        let mut acts = self.files();
        let mut on = |verb, target: &str, mark: &str| {
            acts.push((verb, target.into(), mark.into()));
        };
        for folder in &self.folders {
            on("mode", folder.join("changed").to_str().unwrap(), "");
        }
        on("start", "/usr/bin/true", "");
        on("start", programs().stand_in, "");
        let other = self.other.id().to_string();
        for (process, argument, variable) in [
            ("parent", "", ""),
            (&*other, "MARKED-ARGUMENT", "MARKED-VARIABLE"),
        ] {
            on("signal", process, "");
            on("arguments", process, argument);
            on("environment", process, variable);
            on("program", process, "");
        }
        on("processes", "", &other);
        on("socket", self.socket.to_str().unwrap(), "");
        if cfg!(target_os = "macos") {
            // Who is asked for the address of a host.
            on("socket", "/private/var/run/mDNSResponder", "");
        }
        let address = (OUTSIDE, 443)
            .to_socket_addrs()
            .expect("this test needs the internet")
            .find(|address| address.is_ipv4())
            .unwrap();
        on("connect", &address.to_string(), "");
        on("send", "192.0.2.1:9", "");
        on("resolve", OUTSIDE, "");
        on("listen", "", "");
        on("descriptor", "200", "");
        on("descriptor", "201", "");
        acts
    }

    /// How each act ended: 0 when it was done, else the number of the error.
    fn try_bounds(&self, place: &str, acts: &[Act]) -> Result<Vec<i32>, String> {
        let (file, (socket, _)) = &self.given;
        let (file, socket) = (file.as_raw_fd(), socket.as_raw_fd());
        let mut command = Command::new(programs().stand_in);
        command
            .args(["try-bounds", place])
            .env_clear()
            .env("HOME", &self.folders[0])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: `dup2` may be called between the fork and the start.
        unsafe {
            command.pre_exec(move || {
                dup2(file, 200);
                dup2(socket, 201);
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // It may have ended without reading it. What it printed says why.
        let _ = stdin.write_all(json!(acts).to_string().as_bytes());
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into());
        }
        Ok(serde_json::from_slice(&out.stdout).unwrap())
    }

    #[track_caller]
    fn assert_done_outside(&self, acts: &[Act]) {
        self.prepare();
        let ends = self.try_bounds("outside", acts).unwrap();
        assert_eq!(ends.len(), acts.len());
        for (act, end) in acts.iter().zip(ends) {
            assert_eq!(end, 0, "outside it cannot be done: {act:?}");
        }
        self.prepare();
    }

    #[track_caller]
    fn assert_refused(&self, place: &str, acts: &[Act]) {
        let ends = self.try_bounds(place, acts).unwrap();
        assert_eq!(ends.len(), acts.len());
        for (act, end) in acts.iter().zip(ends) {
            let is_refused = match act.0 {
                // It gives no number. That the sockets which it needs are
                // refused is among the other acts.
                "resolve" => end != 0,
                // None is open there.
                "descriptor" => end == 9,
                _ => matches!(end, 1 | 13),
            };
            assert!(is_refused, "{place}: {act:?} ended with {end}");
        }
        for folder in &self.folders {
            for name in ["changed", "moving", "doomed"] {
                assert_eq!(fs::read(folder.join(name)).unwrap(), b"before");
            }
            assert!(!folder.join("made").exists());
        }
    }
}

impl Drop for Places {
    fn drop(&mut self) {
        let _ = self.other.kill();
        let _ = self.other.wait();
    }
}

#[test]
fn each_forbidden_act_is_refused_inside_and_done_outside() {
    alone::work_if_asked();
    let places = Places::new();
    alone::assert_held(
        "each_forbidden_act_is_refused_inside_and_done_outside",
        &places.folders[1],
    );

    let tried = places.try_bounds("outside", &[]);
    assert_eq!(
        tried,
        Ok(Vec::new()),
        "shirabe has no helper that tries the forbidden acts"
    );
    let mut acts = places.acts();
    places.assert_done_outside(&acts);
    if cfg!(target_os = "linux") {
        // On macOS it may, and the next step shows what that gives it.
        let own = programs().stand_in.into();
        acts.push(("become", own, "talk-bound".into()));
    }
    places.assert_refused("all", &acts);
    if cfg!(target_os = "macos") {
        places.assert_refused("again", &acts);
    } else {
        acts.pop();
    }
    places.assert_done_outside(&acts);
}

#[cfg(target_os = "linux")]
#[test]
fn each_layer_alone_refuses_what_it_is_there_for() {
    let places = Places::new();
    let files = places.files();
    places.prepare();
    let tried = places.try_bounds("files", &files);
    assert!(tried.is_ok(), "shirabe has no such helper: {tried:?}");
    places.assert_done_outside(&files);
    places.assert_refused("files", &files);
    places.assert_refused("calls", &places.acts());

    // As when its parent died before the kernel was asked to watch it.
    let end = places.try_bounds("wrong-parent", &files).unwrap_err();
    assert!(end.contains("the talk's process did not start"), "{end}");
}

// ---- The service with a talk.

const TALK: &str = "most_minutes = 3
most_cost = 0.50
most_characters = 8000
month_cost = 10.00
currency = \"USD\"
wind_down_percent = 75
model = \"claude-sonnet-5-6\"
prices.input = 2.0
prices.cache_write = 2.5
prices.cache_read = 0.1
prices.output = 10.0
prices.search = 10.0
searches = 2
answer_tokens = 100
tokens_per_character = 1.25
fixed_tokens = 50
search_tokens = 200
";

/// The prices of `TALK`.
const T: Rates = Rates {
    input: 2_000_000,
    cache_write: 2_500_000,
    cache_read: 100_000,
    output: 10_000_000,
    search: 10_000_000,
    searches: 2,
    fetches: 0,
    page: 200,
    answer: 100,
};

const LITTLE: Used = Used(100, 20, 30, 40, 0);

struct Run {
    home: Home,
    desk: Desk,
    service: Service,
}

/// A home with a talk whose answers are read by this helper of the stand-in, or
/// by that of shirabe.
fn home_with(helper: Option<&str>) -> Home {
    let home = Home::new(programs());
    fs::create_dir(home.path.join("stand-in/talk-replies")).unwrap();
    home.steer("pulse-ms", "100");
    fs::write(home.path.join(".config/shirabe/talk.toml"), TALK).unwrap();
    if let Some(helper) = helper {
        home.steer("bounds", helper);
    }
    home
}

impl Run {
    #[track_caller]
    fn new(home: Home) -> Run {
        let run = Run {
            service: home.serve(),
            desk: home.desk(),
            home,
        };
        // Else a question would end without its helper, for another reason.
        let who = run.home.run(&["who", "--kind", "talk"]).json();
        assert_eq!(who["talk"]["minutes"], 3, "{who}");
        run
    }

    fn ask_for(&self, key: &str, minutes: &str) -> common::Out {
        let limits = format!("--minutes {minutes} --cost 0.50 --currency USD --characters 8000");
        let mut args = vec!["ask", "--kind", "talk", "--desk", &self.desk.name];
        args.extend(["--folder", &self.desk.folder, "--key", key]);
        args.extend(limits.split(' '));
        let question = json!({"question": "What is a lighthouse?"}).to_string();
        self.home.begin(&args).finish(question.as_bytes())
    }

    #[track_caller]
    fn asked(&self, key: &str) {
        self.ask_for(key, "3").job();
    }

    fn file(&self, number: usize, kind: &str) -> PathBuf {
        let name = format!("stand-in/talk-requests/{number}.{kind}");
        self.home.path.join(name)
    }

    fn requests(&self) -> usize {
        (1..)
            .take_while(|number| self.file(*number, "json").exists())
            .count()
    }

    /// What was reserved for a request, in millionths.
    fn reserved(&self, number: usize) -> u128 {
        millionths(&fs::read_to_string(self.file(number, "reserved")).unwrap())
    }

    fn reply(&self, number: usize, status: &str, body: &str) {
        let name = format!("talk-replies/{number}");
        self.home.steer(&name, &format!("{status}\n{body}"));
    }

    #[track_caller]
    fn wait_for_requests(&self, number: usize) {
        wait("no request comes", || self.requests() >= number);
        assert_eq!(self.requests(), number);
    }

    #[track_caller]
    fn end(&self, key: &str) -> Value {
        self.home.wait_for_end(&self.desk, key)
    }

    /// The one process that the service has started and that still runs.
    #[track_caller]
    fn helper(&self) -> u32 {
        let begin = Instant::now();
        loop {
            if let [helper] = children(self.service.id())[..] {
                return helper;
            }
            assert!(begin.elapsed() < WATCHDOG, "the talk has no helper");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The look-up beside it is at work, and then has its page.
    #[track_caller]
    fn assert_look_up_goes_on(&self) {
        assert_eq!(
            self.home.show(&self.desk, K1).job()["state"],
            "working",
            "{}",
            self.service.log()
        );
        self.home.steer("page", "A page.");
        let job = self.end(K1);
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(job["page"], "A page.");
    }
}

fn millionths(amount: &str) -> u128 {
    let (whole, decimals) = amount.split_once('.').unwrap();
    format!("{whole}{decimals:0<6}").parse().unwrap()
}

#[track_caller]
fn wait(what: &str, is_so: impl Fn() -> bool) {
    let begin = Instant::now();
    while !is_so() {
        assert!(begin.elapsed() < WATCHDOG, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Every process and the one that started it.
fn processes() -> Vec<(u32, u32)> {
    let out = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .output()
        .unwrap();
    assert!(out.status.success(), "ps: {out:?}");
    let number = |word: Option<&str>| word.unwrap().parse().unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let mut words = line.split_whitespace();
            (number(words.next()), number(words.next()))
        })
        .collect()
}

fn children(parent: u32) -> Vec<u32> {
    processes()
        .into_iter()
        .filter(|(_, its_parent)| *its_parent == parent)
        .map(|(process, _)| process)
        .collect()
}

#[track_caller]
fn assert_gone(process: u32) {
    wait("the helper is not gone", || {
        processes().iter().all(|(it, _)| *it != process)
    });
}

#[track_caller]
fn assert_failed(job: &Value, reason: &str, cost: u128) {
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["reason"], reason, "{job}");
    assert_eq!(job["cost"], money(cost), "{job}");
    assert!(job.get("reply").is_none(), "{job}");
}

// ---- Where the bounds do not hold.

/// On a first start and on a later one.
#[track_caller]
fn assert_no_talk(helper: &str, why: &str) {
    let mut home = home_with(Some(helper));
    let mine = home.folder().join("talk-check-mine");
    for (key, is_first) in [(K1, true), (K2, false)] {
        if !is_first {
            fs::write(&mine, "mine").unwrap();
            home.unsteer("page");
        }
        let service = home.serve();
        let who = home.run(&["who", "--kind", "talk"]).json();
        let off = &who["talk"]["off"];
        assert_eq!(off.as_array().map(Vec::len), Some(1), "{who}");
        assert_eq!(off[0]["setting"], "bounds", "{who}");
        assert_eq!(off[0]["kind"], "not_held", "{who}");
        let named = off[0]["why"].as_str().unwrap();
        assert!(named.starts_with(why), "{named}");
        let log = service.log();
        assert!(log.contains("the talk is off"), "{log}");
        assert!(log.contains(named), "{log}");
        let record = fs::read(home.folder().join("record.json")).unwrap();
        let record: Value = serde_json::from_slice(&record).unwrap();
        assert!(record["talk"].to_string().contains(named), "{record}");

        let run = Run {
            desk: home.desk(),
            service,
            home,
        };
        run.ask_for("99999999999999999999999999999999", "3")
            .assert_refused("off");
        run.home.ask(&run.desk, ask(key), REQUEST).job();
        run.home.steer("page", "A page.");
        assert_eq!(run.end(key)["page"], "A page.");
        run.service.kill();
        home = run.home;

        // Nothing is left of the tries, and nothing else was touched.
        for folder in [&home.path, &home.folder()] {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let is_of_a_try = path.to_string_lossy().contains("talk-check-");
                assert!(!is_of_a_try || path == mine, "{path:?}");
            }
        }
    }
    assert_eq!(fs::read(&mine).unwrap(), b"mine");
}

#[test]
fn no_talk_where_an_act_succeeds() {
    assert_no_talk("none", "inside the bounds it was not refused to: make ");
}

#[test]
fn no_talk_where_the_bounds_cannot_be_set() {
    let why = if cfg!(target_os = "macos") {
        "/usr/bin/sandbox-exec is not there: this macOS cannot hold the talk"
    } else {
        "this kernel has no Landlock: the talk needs Linux 5.13 or later with Landlock switched on"
    };
    assert_no_talk("unset", why);
}

#[test]
fn no_talk_where_the_helper_says_nothing() {
    assert_no_talk("silent-start", "the talk's process did not answer");
}

// ---- The key and the rest of what the service was given.

/// The head and the body of the next request, which gets this answer.
#[track_caller]
fn serve_one(provider: &TcpListener, answer: &str) -> (String, String) {
    let begin = Instant::now();
    let mut stream = loop {
        match provider.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => panic!("{error}"),
        }
        assert!(begin.elapsed() < WATCHDOG, "no request comes");
        thread::sleep(Duration::from_millis(5));
    };
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(WATCHDOG)).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0, "{head}");
    }
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, length)| length.trim().parse().unwrap())
        .unwrap();
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let head_of_answer = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n",
        answer.len()
    );
    stream.write_all(head_of_answer.as_bytes()).unwrap();
    stream.write_all(answer.as_bytes()).unwrap();
    (head, String::from_utf8(body).unwrap())
}

#[test]
fn the_helper_gets_neither_the_key_nor_anything_of_the_services_environment() {
    const KEY: &str = "stand-in-key";
    let home = home_with(None);
    let who = home.serve_with(&[("SHIRABE_TEST_MARK", MARK)]);
    let run = Run {
        desk: home.desk(),
        service: who,
        home,
    };
    let provider = TcpListener::bind("127.0.0.1:0").unwrap();
    provider.set_nonblocking(true).unwrap();
    let port = provider.local_addr().unwrap().port();
    run.home.steer("talk-port", &port.to_string());

    run.asked(K1);
    let paused = [search("s1"), results("s1")];
    for answer in [
        answer("pause_turn", &paused, LITTLE),
        answer("end_turn", &[text("Yes.")], LITTLE),
    ] {
        let (head, body) = serve_one(&provider, &answer);
        assert_eq!(head.matches(KEY).count(), 1, "{head}");
        let header = format!("x-api-key: {KEY}");
        assert!(head.to_ascii_lowercase().contains(&header), "{head}");
        assert!(!body.contains(KEY), "{body}");
    }
    let job = run.end(K1);
    assert_eq!(job["reply"]["parts"][0]["text"], "Yes.", "{job}");
    assert_eq!(job["cost"], money(2 * T.cost(LITTLE)));

    // What it was started with is its reply.
    run.home.steer("bounds", "tells");
    run.asked(K2);
    let id = run.service.id().to_string();
    serve_one(&provider, &answer("end_turn", &[text("Yes.")], LITTLE));
    let job = run.end(K2);
    let told = job["reply"]["parts"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("shirabe has no helper that could tell it: {job}"));
    let words: Vec<&str> = told.lines().skip(1).take(3).collect();
    // The last word is that of the stand-in, which chooses by it.
    assert_eq!(words, ["stand-in-helper", &id, "tells"], "{told}");
    let home = run.home.path.to_str().unwrap();
    for given in [KEY, MARK, home, "HOME=", "lighthouse"] {
        assert!(!told.contains(given), "{told}");
    }
}

// ---- How it ends.

#[test]
fn a_helper_that_is_silent_ends_with_its_question_and_holds_no_look_up_up() {
    // Without a name the helper is that of shirabe and the provider is silent.
    for (helper, ends_by_itself) in [
        (None, false),
        (Some("silent-after"), false),
        (Some("silent-after"), true),
        (Some("silent-before"), false),
        (Some("silent-before"), true),
    ] {
        let home = home_with(helper);
        if ends_by_itself {
            home.steer("minute-ms", "5000");
        }
        let run = Run::new(home);
        run.home.ask(&run.desk, ask(K1), REQUEST).job();
        run.home.wait_for_calls(1);
        if helper == Some("silent-after") {
            run.reply(1, "200", &answer("end_turn", &[text("Yes.")], LITTLE));
        }
        let minutes = if ends_by_itself { "1" } else { "3" };
        run.ask_for(K2, minutes).job();
        let process = run.helper();
        let cost = if helper == Some("silent-before") {
            0
        } else {
            run.wait_for_requests(1);
            run.reserved(1)
        };
        if ends_by_itself {
            assert_failed(&run.end(K2), "time", cost);
        } else {
            run.home.cancel(&run.desk, K2).job();
            let job = run.end(K2);
            assert_eq!(job["state"], "cancelled", "{job}");
            assert_eq!(job["cost"], money(cost), "{job}");
        }
        assert_eq!(run.requests(), usize::from(cost > 0));
        assert_gone(process);
        run.assert_look_up_goes_on();
    }
}

#[test]
fn a_service_that_is_killed_takes_the_helper_with_it() {
    for helper in ["silent-before", "silent-after"] {
        let run = Run::new(home_with(Some(helper)));
        run.home.ask(&run.desk, ask(K1), REQUEST).job();
        if helper == "silent-after" {
            run.reply(1, "200", &answer("end_turn", &[text("Yes.")], LITTLE));
        }
        run.asked(K2);
        for key in [K1, K2] {
            wait("a job is not at work", || {
                run.home.job_on_disk(key)["state"] == "working"
            });
        }
        let process = run.helper();
        let cost = if helper == "silent-before" {
            0
        } else {
            run.wait_for_requests(1);
            run.reserved(1)
        };
        run.service.kill();
        assert_gone(process);

        let _service = run.home.serve();
        let look_up = run.home.wait_for_end(&run.desk, K1);
        assert_eq!(look_up["reason"], "interrupted", "{look_up}");
        let talk = run.home.wait_for_end(&run.desk, K2);
        assert_failed(&talk, "interrupted", cost);
    }
}

// ---- A helper that was taken over.

#[test]
fn what_a_helper_may_not_say_ends_the_question_and_is_paid_for() {
    let whole = answer("end_turn", &[text("Yes.")], LITTLE);
    let too_long = format!("{whole}{}", "x".repeat(64 << 20));
    let settled = T.cost(LITTLE);
    let tiny = Used(1, 0, 0, 0, 0);
    // How many requests go out, what of them was settled, and whether what was
    // reserved for the last one counts.
    let lies = [
        ("first-with-more", 0, 0, false),
        ("empty", 1, settled, false),
        ("other-kind", 1, settled, false),
        ("other-tool", 1, settled, false),
        ("small", 2, T.cost(tiny), true),
        ("second-write-up", 2, 2 * settled, false),
        ("label", 1, settled, false),
        ("ask-too-early", 2, settled, true),
        ("reply-too-early", 2, settled, true),
        ("settle-after-the-end", 1, 0, true),
        ("settle-after-too-much", 1, 0, true),
        ("figures", 1, 0, true),
    ];
    for (lie, requests, settled, is_reserved) in lies {
        let (which, status, body) = match lie {
            "settle-after-the-end" => (lie, "200 broken", &whole),
            "settle-after-too-much" => ("settle-after-the-end", "200", &too_long),
            _ => (lie, "200", &whole),
        };
        let run = Run::new(home_with(Some(&format!("lies-{which}"))));
        for number in 1..=3 {
            run.reply(number, status, body);
        }
        run.asked(K1);
        let job = run.end(K1);
        let log = run.service.log();
        assert_eq!(run.requests(), requests, "{lie}: {log}");
        let mut cost = settled;
        if is_reserved {
            let reserved = run.reserved(requests);
            // So that the cost shows which of the two was counted.
            assert!(reserved > 2 * T.cost(LITTLE));
            cost += reserved;
        }
        assert_failed(&job, "error", cost);
        let line = "the talk ends: its process did what it may not";
        assert!(log.contains(line), "{lie}: {log}");
        assert!(!log.contains(MARK), "{lie}: {log}");
        assert_eq!(files_with(&run.home.folder(), MARK), Vec::<PathBuf>::new());
        if lie == "small" {
            // The second one reads all of the first and more.
            assert!(run.reserved(2) >= run.reserved(1), "{log}");
        }
    }
}

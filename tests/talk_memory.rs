//! The limit to the memory of the talk's helper: an answer of the most size
//! comes through under it, and a helper that takes more and more is ended while
//! all else goes on. First, with nothing of shirabe, that the system can hold
//! such a limit at all.

mod common;

use std::ffi::c_int;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{self, Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, thread};

use common::provider::{Used, answer, cited, money, search, text};
use common::{Desk, Home, K1, K2, K3, REQUEST, Service, WATCHDOG, ask, programs};
use serde_json::{Value, json};

const TEST: &str = "a_helper_gets_memory_for_the_largest_answer_and_not_without_end";
const K4: &str = "44444444444444444444444444444444";
const MIB: usize = 1 << 20;

// ---- The system, with nothing of shirabe.

const ROLE: &str = "SHIRABE_TEST_MEMORY";
/// What the process of the test may hold, and how much it asks for.
const ALONE_MOST: usize = 512 * MIB;
const ALONE_ASKS: usize = 1024 * MIB;

#[cfg(target_os = "linux")]
mod system {
    use super::*;

    #[repr(C)]
    struct Limit {
        current: u64,
        most: u64,
    }

    unsafe extern "C" {
        fn setrlimit(resource: c_int, limit: *const Limit) -> c_int;
    }

    fn limit(most: usize) -> io::Result<()> {
        const RLIMIT_AS: c_int = 9;
        let most = most as u64;
        let limit = Limit {
            current: most,
            most,
        };
        // SAFETY: `limit` has the C layout and outlives the call.
        match unsafe { setrlimit(RLIMIT_AS, &limit) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// It sets itself a limit, is refused more, and cannot raise it.
    pub fn work() {
        let asks = || Vec::<u8>::new().try_reserve_exact(ALONE_ASKS);
        asks().expect("without a limit it gets as much");
        limit(ALONE_MOST).unwrap();
        asks().expect_err("the limit does not hold");
        limit(ALONE_ASKS).expect_err("the limit can be raised, as by root");
    }

    pub fn assert_held(mut child: Child) {
        let status = child.wait().unwrap();
        let mut log = String::new();
        child.stderr.unwrap().read_to_string(&mut log).unwrap();
        assert!(status.success(), "{status}: {log}");
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::c_void;
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    unsafe extern "C" {
        fn proc_pid_rusage(process: c_int, kind: c_int, buffer: *mut c_void) -> c_int;
    }

    /// The memory that a process holds, as the system counts it.
    fn held(process: u32) -> u64 {
        // The form with the number 0: a UUID, then ten numbers.
        let mut usage = [0_u64; 12];
        // SAFETY: of this form the system writes as many bytes as `usage` has.
        let end = unsafe { proc_pid_rusage(process as c_int, 0, usage.as_mut_ptr().cast()) };
        assert_eq!(end, 0, "its memory cannot be seen");
        usage[9]
    }

    /// It takes memory and keeps it until the test lets go of it.
    pub fn work() {
        let pieces = ALONE_ASKS / (16 * MIB);
        let taken: Vec<_> = (0..pieces)
            .map(|_| {
                thread::sleep(Duration::from_millis(5));
                vec![1_u8; 16 * MIB]
            })
            .collect();
        let _ = io::stdin().read(&mut [0]);
        drop(std::hint::black_box(taken));
    }

    pub fn assert_held(mut child: Child) {
        let begin = Instant::now();
        while held(child.id()) <= ALONE_MOST as u64 {
            assert!(begin.elapsed() < WATCHDOG, "its memory is not seen");
            thread::sleep(Duration::from_millis(20));
        }
        child.kill().unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(9));
    }
}

fn assert_the_system_can_hold_a_limit() {
    let child = Command::new(env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, "")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    system::assert_held(child);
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

const LITTLE: Used = Used(100, 20, 30, 40, 0);
/// Of one answer, and of all paused ones of a question together.
const MOST_OF_ANSWER: usize = 64 * MIB;

struct Run {
    home: Home,
    desk: Desk,
    service: Service,
}

impl Run {
    fn new() -> Run {
        let home = Home::new(programs());
        fs::create_dir(home.path.join("stand-in/talk-replies")).unwrap();
        home.steer("pulse-ms", "100");
        fs::write(home.path.join(".config/shirabe/talk.toml"), TALK).unwrap();
        let service = home.serve();
        let who = home.run(&["who", "--kind", "talk"]).json();
        assert_eq!(who["talk"]["minutes"], 3, "{who}");
        Run {
            desk: home.desk(),
            service,
            home,
        }
    }

    #[track_caller]
    fn asked(&self, key: &str) {
        let mut args = vec!["ask", "--kind", "talk", "--desk", &self.desk.name];
        args.extend(["--folder", &self.desk.folder, "--key", key]);
        let limits = "--minutes 3 --cost 0.50 --currency USD --characters 8000";
        args.extend(limits.split(' '));
        let question = json!({"question": "What is a lighthouse?"}).to_string();
        let out = self.home.begin(&args).finish(question.as_bytes());
        out.job();
    }

    fn reply(&self, number: usize, body: &str) {
        let name = format!("talk-replies/{number}");
        self.home.steer(&name, &format!("200\n{body}"));
    }

    fn request_file(&self, name: &str) -> PathBuf {
        self.home.path.join("stand-in/talk-requests").join(name)
    }

    /// The end of a question, which has 3 minutes. Each turn looks at its
    /// helper.
    #[track_caller]
    fn end(&self, key: &str, mut look: impl FnMut(u32)) -> Value {
        let begin = Instant::now();
        loop {
            let job = self.home.show(&self.desk, key).job();
            if job["cost_final"] == true {
                return job;
            }
            assert!(begin.elapsed() < 3 * WATCHDOG, "still {job}");
            if let [helper] = children(self.service.id())[..] {
                look(helper);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn children(parent: u32) -> Vec<u32> {
    let out = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .output()
        .unwrap();
    assert!(out.status.success(), "ps: {out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let numbers = text.lines().map(|line| {
        let mut words = line.split_whitespace().map(|it| it.parse().unwrap());
        (words.next().unwrap(), words.next().unwrap())
    });
    numbers
        .filter(|(_, its_parent): &(u32, u32)| *its_parent == parent)
        .map(|(process, _)| process)
        .collect()
}

/// A paused answer with results of 2000 characters each, 60 MiB in all.
fn paused() -> String {
    let content = "x".repeat(2000);
    let found: Vec<Value> = (0..60 * MIB / 2130)
        .map(|number| {
            json!({
                "type": "web_search_result",
                "url": format!("https://example.com/{number:06}"),
                "title": format!("Found {number:06}"),
                "encrypted_content": content,
                "page_age": null,
            })
        })
        .collect();
    let results = json!({"type": "web_search_tool_result", "tool_use_id": "s", "content": found});
    answer("pause_turn", &[search("s"), results], LITTLE)
}

/// Blocks of one character with one source each, 64 MiB in all.
fn in_cited_blocks() -> String {
    let (key, words) = ("k".repeat(150), "w".repeat(150));
    let blocks = |count: usize| -> String {
        let block = |number| {
            let citation = json!({
                "type": "web_search_result_location",
                "url": format!("https://example.com/{number:06}"),
                "title": format!("Found {number:06}"),
                "encrypted_index": key,
                "cited_text": words,
            });
            cited("x", &[citation])
        };
        let blocks: Vec<Value> = (0..count).map(block).collect();
        answer("end_turn", &blocks, LITTLE)
    };
    // The number of a block takes up to three digits more further on, in each
    // of its five events.
    let of_one = blocks(100).len() / 100 + 15;
    blocks(MOST_OF_ANSWER / of_one)
}

#[track_caller]
fn assert_about(size: usize, body: &str) {
    let least = size - size / 20;
    assert!((least..=size).contains(&body.len()), "{}", body.len());
}

/// What Linux says of the most memory that the helper ever had, and of its
/// limits: the last words of a process that is gone again.
#[derive(Default)]
struct Noted {
    peak: String,
    limits: String,
}

impl Noted {
    fn look(&mut self, helper: u32) {
        let line = |file: &str, name: &str| {
            let text = fs::read_to_string(format!("/proc/{helper}/{file}")).ok()?;
            let line = text.lines().find(|line| line.starts_with(name))?;
            Some(line.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        if let Some(peak) = line("status", "VmPeak:") {
            self.peak = peak;
        }
        if let Some(limits) = line("limits", "Max address space") {
            self.limits = limits;
        }
    }
}

#[test]
fn a_helper_gets_memory_for_the_largest_answer_and_not_without_end() {
    if env::var_os(ROLE).is_some() {
        system::work();
        process::exit(0);
    }
    assert_the_system_can_hold_a_limit();

    // An honest answer of the most size, in the helper of shirabe.
    let run = Run::new();
    let (first, second) = (paused(), in_cited_blocks());
    assert_about(60 * MIB, &first);
    assert_about(MOST_OF_ANSWER, &second);
    run.reply(1, &first);
    run.reply(2, &second);
    drop((first, second));
    run.asked(K1);
    let mut noted = Noted::default();
    let job = run.end(K1, |helper| noted.look(helper));
    if cfg!(target_os = "linux") {
        // Past the capture of the test, so that it stands in the log of CI.
        let line = format!("\nthe largest answer: {}\n", noted.peak);
        io::stderr().write_all(line.as_bytes()).unwrap();
    }
    assert_eq!(job["state"], "done", "{}", run.service.log());
    let parts = job["reply"]["parts"].as_array().unwrap();
    let address = &parts[0]["sources"][0]["web"]["address"];
    assert_eq!(address, "https://example.com/000000", "{}", parts[0]);

    // One that takes more and more, beside a look-up.
    run.home.ask(&run.desk, ask(K2), REQUEST).job();
    run.home.wait_for_calls(1);
    run.home.steer("bounds", "takes-memory");
    run.reply(3, &answer("end_turn", &[text("Yes.")], LITTLE));
    run.asked(K3);
    let job = run.end(K3, |_| {});
    let log = run.service.log();
    assert!(
        log.contains("memory than its limit of 256 MiB"),
        "no limit to its memory ended it: {job}, {log}"
    );
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["reason"], "error", "{job}");
    let reserved = fs::read_to_string(run.request_file("3.reserved")).unwrap();
    assert_eq!(job["cost"], reserved.trim(), "{log}");
    assert_ne!(job["cost"], "0.00", "{log}");
    assert!(!run.request_file("4.json").exists());
    let begin = Instant::now();
    while !children(run.service.id()).is_empty() {
        assert!(begin.elapsed() < WATCHDOG, "the helper is not gone");
        thread::sleep(Duration::from_millis(20));
    }

    // The next question, with the helper of shirabe again.
    run.home.unsteer("bounds");
    run.reply(4, &answer("end_turn", &[text("Yes.")], LITTLE));
    run.asked(K4);
    let job = run.end(K4, |_| {});
    assert_eq!(job["reply"]["parts"][0]["text"], "Yes.", "{job}");
    assert_ne!(job["cost"], money(0));

    let look_up = run.home.show(&run.desk, K2).job();
    assert_eq!(look_up["state"], "working", "{look_up}");
    run.home.steer("page", "A page.");
    let look_up = run.home.wait_for_end(&run.desk, K2);
    assert_eq!(look_up["state"], "done", "{look_up}");
    assert_eq!(look_up["page"], "A page.");

    if cfg!(target_os = "linux") {
        let wanted = "Max address space 2147483648 2147483648 bytes";
        assert_eq!(noted.limits, wanted);
    }
}

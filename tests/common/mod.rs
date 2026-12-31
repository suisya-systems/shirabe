//! Runs the two programs as a caller and a service manager would.

// Each test file uses a part of this.
#![allow(dead_code)]

pub mod provider;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

pub const K1: &str = "11111111111111111111111111111111";
pub const K2: &str = "22222222222222222222222222222222";
pub const K3: &str = "33333333333333333333333333333333";
pub const OTHER_DESK: &str = "dddddddddddddddddddddddddddddddd";
pub const REQUEST: &str = "What is a lighthouse?\n\"灯台\" \\ and its light.\n";

/// Tests change some of these by their text, so the ceilings' `60` and `5.00`
/// stand here once.
pub const SETTINGS: &str = "most_minutes = 60
most_cost = 5.00
most_wait_hours = 72
currency = \"USD\"
wind_down_percent = 75
model = \"claude-opus-5-6\"
prices.input = 4.0
prices.cache_write = 5.0
prices.cache_read = 0.2
prices.output = 20.0
prices.search = 10.0
request_searches = 2
request_fetches = 1
page_tokens = 100
answer_tokens = 200
";

/// More than a pipe holds: once it is written, its reader has begun to read.
pub const MORE_THAN_A_PIPE: usize = 1 << 20;

/// Only ends a test that hangs.
pub const WATCHDOG: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub struct Programs {
    pub shirabe: &'static str,
    pub stand_in: &'static str,
}

/// The first line of every test. The paths are looked up in a way that builds
/// where a program does not exist.
pub fn programs() -> Programs {
    let shirabe: Option<&'static str> = option_env!("CARGO_BIN_EXE_shirabe");
    let stand_in: Option<&'static str> = option_env!("CARGO_BIN_EXE_shirabe-stand-in");
    match (shirabe, stand_in) {
        (Some(shirabe), Some(stand_in)) => Programs { shirabe, stand_in },
        _ => panic!("the programs shirabe and shirabe-stand-in are not both there"),
    }
}

/// A person's home on a machine of its own.
pub struct Home {
    programs: Programs,
    _dir: TempDir,
    pub path: PathBuf,
    logs: AtomicU32,
}

pub struct Out {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    /// The JSON object that a call printed.
    #[track_caller]
    pub fn json(&self) -> Value {
        assert_eq!(self.code, Some(0), "stderr: {}", self.stderr);
        assert_eq!(self.stderr, "");
        serde_json::from_str(&self.stdout).expect("stdout is no JSON")
    }

    #[track_caller]
    pub fn job(&self) -> Value {
        let json = self.json();
        assert!(json["job"].is_object(), "no job in {json}");
        json["job"].clone()
    }

    #[track_caller]
    pub fn assert_refused(&self, refusal: &str) {
        let json = self.json();
        assert_eq!(json["refused"], refusal, "{json}");
        assert!(json.get("job").is_none(), "{json}");
    }

    /// The call failed: nothing on stdout, and why on stderr.
    #[track_caller]
    pub fn assert_ended(&self, code: i32) {
        assert_eq!(self.code, Some(code), "stderr: {}", self.stderr);
        assert_eq!(self.stdout, "");
        assert_ne!(self.stderr, "");
    }
}

/// What an `ask` gives besides the desk and the folder.
#[derive(Clone, Copy)]
pub struct Ask<'a> {
    pub key: &'a str,
    pub minutes: &'a str,
    pub cost: &'a str,
    pub currency: &'a str,
    pub wait_hours: &'a str,
}

pub fn ask(key: &str) -> Ask<'_> {
    Ask {
        key,
        minutes: "10",
        cost: "1.00",
        currency: "USD",
        wait_hours: "24",
    }
}

#[derive(Clone)]
pub struct Desk {
    pub name: String,
    pub folder: String,
}

impl Home {
    /// With the first values of the settings, and a look-up that takes its time.
    pub fn new(programs: Programs) -> Home {
        let dir = TempDir::new().unwrap();
        let path = dir.path().canonicalize().unwrap().join("home");
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("stand-in")).unwrap();
        let home = Home {
            programs,
            _dir: dir,
            path,
            logs: AtomicU32::new(0),
        };
        home.set(SETTINGS);
        home
    }

    pub fn settings(&self) -> PathBuf {
        self.path.join(".config/shirabe/settings.toml")
    }

    pub fn set(&self, settings: &str) {
        fs::create_dir_all(self.settings().parent().unwrap()).unwrap();
        fs::write(self.settings(), settings).unwrap();
    }

    /// Where the folder is to be on this system.
    pub fn folder(&self) -> PathBuf {
        self.path.join(if cfg!(target_os = "macos") {
            "Library/Application Support/shirabe"
        } else {
            ".local/share/shirabe"
        })
    }

    pub fn job_file(&self, key: &str) -> PathBuf {
        self.folder().join("jobs").join(format!("{key}.json"))
    }

    pub fn job_files(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.folder().join("jobs"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Steers the look-up of the stand-in.
    pub fn steer(&self, name: &str, content: &str) {
        replace(&self.path.join("stand-in").join(name), content.as_bytes());
    }

    pub fn unsteer(&self, name: &str) {
        fs::remove_file(self.path.join("stand-in").join(name)).unwrap();
    }

    /// How many look-ups were begun.
    pub fn calls(&self) -> usize {
        fs::read_to_string(self.path.join("stand-in/calls"))
            .map_or(0, |calls| calls.lines().count())
    }

    /// A job says `working` just before its look-up begins.
    #[track_caller]
    pub fn wait_for_calls(&self, calls: usize) {
        let begin = Instant::now();
        while self.calls() < calls {
            assert!(begin.elapsed() < WATCHDOG, "no look-up was begun");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(self.calls(), calls);
    }

    pub fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command.args(args).env_clear().env("HOME", &self.path);
        command
    }

    pub fn begin(&self, args: &[&str]) -> Call {
        Call::begin(self.command(self.programs.shirabe, args))
    }

    /// A command that gets nothing on stdin.
    pub fn run(&self, args: &[&str]) -> Out {
        self.begin(args).finish(b"")
    }

    /// What `who` prints. The service must have been started with good settings.
    #[track_caller]
    pub fn desk(&self) -> Desk {
        let who = self.run(&["who"]).json();
        Desk {
            name: who["desk"].as_str().unwrap().into(),
            folder: who["folder"].as_str().unwrap().into(),
        }
    }

    pub fn begin_ask(&self, desk: &Desk, ask: Ask) -> Call {
        self.begin(&ask_args(desk, ask))
    }

    pub fn ask(&self, desk: &Desk, ask: Ask, request: &str) -> Out {
        self.begin_ask(desk, ask).finish(request.as_bytes())
    }

    pub fn answer(&self, desk: &Desk, key: &str, answer: &str) -> Out {
        self.begin(&answer_args(desk, key))
            .finish(answer.as_bytes())
    }

    pub fn show(&self, desk: &Desk, key: &str) -> Out {
        self.run(&["show", "--desk", &desk.name, "--key", key])
    }

    pub fn cancel(&self, desk: &Desk, key: &str) -> Out {
        self.run(&["cancel", "--desk", &desk.name, "--key", key])
    }

    pub fn forget(&self, desk: &Desk, key: &str) -> Out {
        self.run(&["forget", "--desk", &desk.name, "--key", key])
    }

    /// Shows the job until it is as wanted.
    #[track_caller]
    pub fn wait_for(&self, desk: &Desk, key: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let begin = Instant::now();
        loop {
            let job = self.show(desk, key).job();
            if wanted(&job) {
                return job;
            }
            assert!(begin.elapsed() < WATCHDOG, "still {job}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[track_caller]
    pub fn wait_for_state(&self, desk: &Desk, key: &str, state: &str) -> Value {
        self.wait_for(desk, key, |job| job["state"] == state)
    }

    /// Starts the service with the steered look-up and waits until it serves.
    #[track_caller]
    pub fn serve(&self) -> Service {
        self.serve_with(&[])
    }

    /// The same with these variables in its environment.
    #[track_caller]
    pub fn serve_with(&self, variables: &[(&str, &str)]) -> Service {
        let mut service = self.begin_service_with(self.programs.stand_in, variables);
        service.wait_until_serving();
        service
    }

    /// The same with the shipped program.
    #[track_caller]
    pub fn serve_shipped(&self) -> Service {
        let mut service = self.begin_service(self.programs.shirabe);
        service.wait_until_serving();
        service
    }

    /// Starts the service where it is to stop by itself.
    pub fn serve_to_end(&self) -> Ended {
        self.begin_service(self.programs.shirabe).wait()
    }

    fn begin_service(&self, program: &str) -> Service {
        self.begin_service_with(program, &[])
    }

    fn begin_service_with(&self, program: &str, variables: &[(&str, &str)]) -> Service {
        let number = self.logs.fetch_add(1, Ordering::Relaxed);
        let log = self.path.join(format!("log-{number}"));
        let child = self
            .command(program, &["serve"])
            .envs(variables.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&log).unwrap())
            .spawn()
            .unwrap();
        Service { child, log }
    }
}

pub fn ask_args<'a>(desk: &'a Desk, ask: Ask<'a>) -> [&'a str; 15] {
    [
        "ask",
        "--desk",
        &desk.name,
        "--folder",
        &desk.folder,
        "--key",
        ask.key,
        "--minutes",
        ask.minutes,
        "--cost",
        ask.cost,
        "--currency",
        ask.currency,
        "--wait-hours",
        ask.wait_hours,
    ]
}

pub fn answer_args<'a>(desk: &'a Desk, key: &'a str) -> [&'a str; 9] {
    [
        "answer",
        "--desk",
        &desk.name,
        "--folder",
        &desk.folder,
        "--key",
        key,
        "--question",
        "q1",
    ]
}

/// A command under way, its stdin still open.
pub struct Call {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Call {
    fn begin(mut command: Command) -> Call {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        Call { child, stdin }
    }

    pub fn send(&mut self, bytes: &[u8]) {
        self.stdin.as_mut().unwrap().write_all(bytes).unwrap();
    }

    /// Ends what is sent. `finish` then only waits for the answer.
    pub fn close(&mut self) {
        self.stdin = None;
    }

    pub fn has_ended(&mut self) -> bool {
        self.child.try_wait().unwrap().is_some()
    }

    /// Sends the rest and closes stdin. A command that has ended without
    /// reading it has said why.
    pub fn finish(mut self, bytes: &[u8]) -> Out {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(bytes);
        }
        self.out()
    }

    /// The answer of a command that does not wait for its stdin.
    #[track_caller]
    pub fn out_with_stdin_open(mut self) -> Out {
        let begin = Instant::now();
        while !self.has_ended() {
            assert!(begin.elapsed() < WATCHDOG, "it waits for stdin");
            thread::sleep(Duration::from_millis(5));
        }
        self.out()
    }

    fn out(self) -> Out {
        let output = self.child.wait_with_output().unwrap();
        Out {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

/// A running service. It is killed when the test lets go of it.
pub struct Service {
    child: Child,
    log: PathBuf,
}

pub struct Ended {
    pub status: ExitStatus,
    pub log: String,
}

impl Service {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap()
    }

    #[track_caller]
    fn wait_until_serving(&mut self) {
        let begin = Instant::now();
        while !self.log().lines().any(|line| line == "shirabe: serving") {
            let ended = self.child.try_wait().unwrap();
            assert!(ended.is_none(), "{ended:?}: {}", self.log());
            assert!(begin.elapsed() < WATCHDOG, "it does not serve");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Ends it as a loss of power would.
    pub fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// Waits until it ends by itself.
    #[track_caller]
    pub fn wait(mut self) -> Ended {
        let begin = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Ended {
                    status,
                    log: self.log(),
                };
            }
            assert!(begin.elapsed() < WATCHDOG, "the service does not end");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Puts a whole file in place, so that no reader sees a half.
pub fn replace(path: &Path, content: &[u8]) {
    let new = path.with_extension("being-written");
    fs::write(&new, content).unwrap();
    fs::rename(new, path).unwrap();
}

/// Every path below a folder with its mode and its bytes.
pub fn snapshot(folder: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    fn add(root: &Path, at: &Path, all: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
        let metadata = at.symlink_metadata().unwrap();
        let bytes = if metadata.is_file() {
            fs::read(at).unwrap()
        } else {
            Vec::new()
        };
        let name = at.strip_prefix(root).unwrap().to_owned();
        all.insert(name, (metadata.permissions().mode(), bytes));
        if metadata.is_dir() {
            for entry in fs::read_dir(at).unwrap() {
                add(root, &entry.unwrap().path(), all);
            }
        }
    }
    let mut all = BTreeMap::new();
    add(folder, folder, &mut all);
    all
}

/// The files below a folder that hold these bytes.
pub fn files_with(folder: &Path, text: &str) -> Vec<PathBuf> {
    snapshot(folder)
        .into_iter()
        .filter(|(_, (_, bytes))| {
            bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        })
        .map(|(path, _)| path)
        .collect()
}

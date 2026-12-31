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
//! `talk-requests/<n>.reserved`.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use shirabe::{
    Amount, Connection, Http, Key, Line, LookUp, Order, Pace, Provider, Purse, Reason, Reply, Sent,
    Stop, Talk, TalkOrder,
};

const TURN: Duration = Duration::from_millis(10);
const NO_KEY: &str = "stand-in-key";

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
            return Some(Provider::stand_in(NO_KEY, line));
        }
        let port = self.read("port")?.trim().parse().ok()?;
        Some(Provider::stand_in(NO_KEY, Http::local(port)))
    }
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
        let line = Scripted {
            home: self.home.clone(),
            files: TALK,
        };
        Provider::stand_in(NO_KEY, line).answer(order, purse, stop)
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
                return match status.parse() {
                    Ok(status) => Sent::Answered {
                        status,
                        body: Box::new(Cursor::new(body.to_owned())),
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

fn main() -> ExitCode {
    let steered = Steered {
        home: PathBuf::from(env::var_os("HOME").unwrap_or_default()),
    };
    let pace = steered.pace();
    shirabe::main(steered, move || pace)
}

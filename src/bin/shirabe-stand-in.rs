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

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use shirabe::{Amount, LookUp, Pace, Reason, Stop};

const TURN: Duration = Duration::from_millis(10);

struct Steered(PathBuf);

impl Steered {
    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.0.join(name)).ok()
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
}

impl LookUp for Steered {
    fn look_up(&self, _: &str, cost: &dyn Fn(Amount), stop: &Stop) -> Result<String, Reason> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join("calls"))
            .and_then(|mut calls| calls.write_all(b"look-up\n"))
            .map_err(|_| Reason::Error)?;
        let mut told = None;
        loop {
            let now = self.read("cost").and_then(|text| Amount::parse(&text));
            if let Some(amount) = now.filter(|_| now != told) {
                cost(amount);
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

fn main() -> ExitCode {
    let steered = Steered(PathBuf::from(env::var_os("HOME").unwrap_or_default()).join("stand-in"));
    let pace = steered.pace();
    shirabe::main(steered, move || pace)
}

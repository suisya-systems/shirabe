//! shirabe takes one question of each kind at a time and says what became of it.
//! The design is in `docs/design.md`.

mod amount;
mod args;
mod bounded;
mod bounds;
mod commands;
mod connection;
mod conversation;
mod folder;
mod job;
mod key;
mod lookup;
mod page;
mod service;
mod settings;
mod stream;
mod talk;

use std::env;
use std::ffi::c_int;
#[cfg(target_os = "linux")]
use std::ffi::c_ulong;
use std::io;
use std::process::{ExitCode, abort};
use std::sync::Arc;

pub use amount::Amount;
pub use bounded::Helper;
pub use connection::{Connection, Http, Line, Sent};
pub use conversation::Provider;
pub use job::Reason;
pub use key::Key;
pub use lookup::{LookUp, Order, Purse, Stop};
pub use service::Pace;
pub use talk::{Reply, Talk, TalkOrder};

use args::Command;
use commands::Stopped;
use folder::Trouble;
use service::End;

/// What `shirabe-stand-in` makes helpers of its own from, for the tests.
pub mod helper {
    pub use crate::bounded::{
        Around, COMMAND, Line, Untried, converse, enter, next_job, says, tell_held, told,
    };
    pub use crate::bounds::{Act, Hold, MOST_MEMORY, Unheld, end_of, keep_descriptors};
}

const FAILED: u8 = 1;
const MALFORMED: u8 = 2;
/// The service files tell systemd and launchd not to start it again after this.
const MEND_FIRST: u8 = 78;

/// The whole program, but for what asks the provider.
///
/// # Safety
///
/// It must be called once, from the `main` of a program, while nothing of the
/// process owns a descriptor or uses stdin, `asks` and `pace` included: as the
/// talk's helper the program closes them all.
pub unsafe fn main(asks: impl LookUp + Talk, pace: impl FnOnce() -> Pace) -> ExitCode {
    // Before anything is read: a dump of the memory would keep a text of a job
    // outside the folder, where `forget` cannot reach it.
    if let Err(error) = forbid_dumps() {
        eprintln!("shirabe: memory dumps cannot be forbidden: {error}");
        return ExitCode::from(FAILED);
    }
    let mut words = env::args_os().skip(1);
    if words.next().is_some_and(|word| word == bounded::COMMAND) {
        let parent = words.next().and_then(|word| word.to_str()?.parse().ok());
        // SAFETY: nobody owns a descriptor, as the caller says, and none was
        // opened since.
        return unsafe { bounded::help(parent) };
    }
    let stopped = match args::parse(env::args_os().skip(1)) {
        Ok(Command::Serve) => return serve(asks, pace()),
        Ok(command) => commands::run(command).and_then(|line| commands::print(&line)),
        Err(malformed) => Err(Stopped::Malformed(malformed)),
    };
    match stopped {
        Ok(()) => ExitCode::SUCCESS,
        Err(Stopped::Failed(why)) => {
            eprintln!("shirabe: {why}");
            ExitCode::from(FAILED)
        }
        Err(Stopped::Malformed(why)) => {
            eprintln!("shirabe: {why}\n{}", args::USAGE);
            ExitCode::from(MALFORMED)
        }
    }
}

fn serve(asks: impl LookUp + Talk, pace: Pace) -> ExitCode {
    let end = match folder::home() {
        Ok(home) => {
            let asks = Arc::new(asks);
            service::serve(&home, asks.clone(), asks, pace)
        }
        Err(trouble) => End::Trouble(trouble),
    };
    match end {
        End::Taken => {
            eprintln!("shirabe: another service runs in this folder");
            ExitCode::from(FAILED)
        }
        End::Trouble(Trouble::Mend(why)) => {
            eprintln!("shirabe: {why}");
            ExitCode::from(MEND_FIRST)
        }
        End::Trouble(Trouble::Failed(why)) => {
            eprintln!("shirabe: {why}");
            // By a signal: launchd starts a program again after a crash alone.
            abort()
        }
    }
}

#[cfg(not(target_pointer_width = "64"))]
compile_error!("the C declarations below are those of 64-bit systems");

#[repr(C)]
struct ResourceLimit {
    current: u64,
    most: u64,
}

const RLIMIT_CORE: c_int = 4;
#[cfg(target_os = "linux")]
const PR_SET_DUMPABLE: c_int = 4;

unsafe extern "C" {
    fn setrlimit(resource: c_int, limit: *const ResourceLimit) -> c_int;
    #[cfg(target_os = "linux")]
    fn prctl(option: c_int, ...) -> c_int;
}

fn forbid_dumps() -> io::Result<()> {
    let none = ResourceLimit {
        current: 0,
        most: 0,
    };
    // SAFETY: `none` has the C layout of `struct rlimit` and outlives the call.
    if unsafe { setrlimit(RLIMIT_CORE, &none) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // The size above does not bind a dump that is piped to a program.
    #[cfg(target_os = "linux")]
    {
        let (no, unused): (c_ulong, c_ulong) = (0, 0);
        // SAFETY: this option takes one number and touches no memory of ours.
        if unsafe { prctl(PR_SET_DUMPABLE, no, unused, unused, unused) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

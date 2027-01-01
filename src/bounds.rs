//! The bounds that the system keeps around the talk's process, and the forbidden
//! acts that the process tries on itself to show that they hold.
//!
//! On Linux the process sets them itself, before it reads anything: Landlock
//! without a path, and a filter of system calls. On macOS the service starts it
//! with `sandbox-exec`. This file uses the standard library alone, so that
//! `rustc --target x86_64-unknown-linux-gnu --emit=metadata --crate-type=lib`
//! checks the code of Linux on any machine.

use std::ffi::{c_int, c_void};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// What the process does to itself before it reads anything.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    All,
    /// On Linux Landlock alone, for the tests.
    Files,
    /// On Linux the filter of calls alone, for the tests.
    Calls,
    Nothing,
}

/// Why the bounds could not be set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unheld {
    Landlock,
    Processor,
    Other,
}

impl Unheld {
    const ALL: [Unheld; 3] = [Unheld::Landlock, Unheld::Processor, Unheld::Other];

    /// One byte for each, for the way to the service. 0 stands for none.
    pub fn code(self) -> u8 {
        match self {
            Unheld::Landlock => 1,
            Unheld::Processor => 2,
            Unheld::Other => 3,
        }
    }

    pub fn from_code(code: u8) -> Option<Unheld> {
        Unheld::ALL.into_iter().find(|it| it.code() == code)
    }

    pub fn why(self) -> &'static str {
        match self {
            Unheld::Landlock => {
                "this kernel has no Landlock: the talk needs Linux 5.13 or later with Landlock \
                 switched on"
            }
            Unheld::Processor => "there are no bounds for this processor",
            Unheld::Other => "the system refused to set the bounds",
        }
    }
}

/// An inherited descriptor above this is closed by its mark alone.
const MOST_OPEN: c_int = 1024;
/// Far more than any answer needs.
const PROCESSOR_SECONDS: u64 = 60;
/// The most memory of the talk's process, in bytes. An answer of the most size
/// takes about 0.7 GiB, and the worst one of the provider's form 1.8 GiB.
pub const MOST_MEMORY: u64 = 2 << 30;

#[repr(C)]
struct ResourceLimit {
    current: u64,
    most: u64,
}

const RLIMIT_CPU: c_int = 0;
const RLIMIT_NOFILE: c_int = if cfg!(target_os = "macos") { 8 } else { 7 };
const F_SETFD: c_int = 2;
const FD_CLOEXEC: c_int = 1;
/// The error for a descriptor that is not open.
const EBADF: c_int = 9;

unsafe extern "C" {
    fn getrlimit(resource: c_int, limit: *mut ResourceLimit) -> c_int;
    fn setrlimit(resource: c_int, limit: *const ResourceLimit) -> c_int;
    fn fcntl(descriptor: c_int, command: c_int, ...) -> c_int;
    fn close(descriptor: c_int) -> c_int;
    fn kill(process: c_int, signal: c_int) -> c_int;
    fn write(descriptor: c_int, bytes: *const c_void, count: usize) -> isize;
}

fn when(is_done: bool) -> io::Result<()> {
    if is_done {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// For the service, before it starts any process: none of its descriptors
/// outlasts the start of another program, those that it was started with
/// included, and none that it opens later has a number of 1024 or more.
pub fn keep_descriptors() -> io::Result<()> {
    for entry in fs::read_dir("/dev/fd")? {
        let name = entry?.file_name();
        if let Some(number) = name.to_str().and_then(|name| name.parse::<c_int>().ok())
            && number > 2
        {
            // SAFETY: this command sets a mark and touches no memory.
            let marked = when(unsafe { fcntl(number, F_SETFD, FD_CLOEXEC) } != -1);
            // One that is gone by now, such as that of this list, is no fault.
            if let Err(error) = marked
                && error.raw_os_error() != Some(EBADF)
            {
                return Err(error);
            }
        }
    }
    let mut limit = ResourceLimit {
        current: 0,
        most: 0,
    };
    // SAFETY: `limit` has the C layout and outlives both calls.
    unsafe {
        when(getrlimit(RLIMIT_NOFILE, &mut limit) == 0)?;
        limit.current = limit.current.min(MOST_OPEN as u64);
        when(setrlimit(RLIMIT_NOFILE, &limit) == 0)
    }
}

/// The first act of the talk's process. The service may have opened one at the
/// very moment of the start: macOS marks a new socket in a second call only.
///
/// # Safety
///
/// Nothing in this process may own a descriptor but the first three.
pub unsafe fn close_descriptors() {
    for number in 3..MOST_OPEN {
        // SAFETY: nobody owns it, as the caller says.
        unsafe { close(number) };
    }
}

pub fn limit_processor_time() -> io::Result<()> {
    let limit = ResourceLimit {
        current: PROCESSOR_SECONDS,
        most: PROCESSOR_SECONDS,
    };
    // SAFETY: `limit` has the C layout and outlives the call.
    when(unsafe { setrlimit(RLIMIT_CPU, &limit) } == 0)
}

#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "macos")]
mod macos {
    use std::env;
    use std::ffi::OsString;
    use std::ptr::null_mut;

    use super::*;

    pub const SANDBOX: &str = "/usr/bin/sandbox-exec";

    /// A rule that comes later wins. `(deny default)` does not cover
    /// `process-info*`: without that line the process could read the arguments
    /// and the environment of every other one. Without the names in the root
    /// folder and the size of a page no program starts.
    pub const PROFILE: &str = r#"(version 1)
(deny default)
(deny process-info*)
(allow process-exec (literal (param "PROGRAM")))
(allow file-read* file-map-executable
  (literal (param "PROGRAM"))
  (subpath "/usr/lib")
  (subpath "/System/Library")
  (subpath "/System/Cryptexes/OS")
  (subpath "/System/Volumes/Preboot/Cryptexes/OS"))
(allow file-read-data (literal "/"))
(allow sysctl-read (sysctl-name "hw.pagesize" "hw.pagesize_compat"))
"#;

    /// The profile goes by the path without a link in it.
    pub fn own_program() -> io::Result<PathBuf> {
        env::current_exe()?.canonicalize()
    }

    /// The program inside the profile.
    pub fn bounded(sandbox: &str, program: &Path) -> Command {
        let mut parameter = OsString::from("PROGRAM=");
        parameter.push(program);
        let mut command = Command::new(sandbox);
        command.arg("-D").arg(parameter).args(["-p", PROFILE]);
        command.arg(program);
        command
    }

    /// The profile holds from before the first instruction on.
    pub fn hold(_: Hold) -> Result<(), Unheld> {
        Ok(())
    }

    /// macOS has no such call.
    pub fn end_with_parent() -> io::Result<()> {
        Ok(())
    }

    /// macOS has no limit that fits: the service looks instead.
    pub fn limit_memory(_: u64) -> io::Result<()> {
        Ok(())
    }

    /// The memory that a process holds, in bytes.
    pub fn memory_of(process: u32) -> Option<io::Result<u64>> {
        const RUSAGE_INFO_V0: c_int = 0;
        /// The place of the footprint, after a UUID and seven other numbers.
        const FOOTPRINT: usize = 9;
        let mut usage = [0_u64; 12];
        // SAFETY: of this kind the system writes 96 bytes, which `usage` has.
        let end = unsafe {
            let usage = usage.as_mut_ptr().cast();
            proc_pid_rusage(process as c_int, RUSAGE_INFO_V0, usage)
        };
        Some(when(end == 0).map(|()| usage[FOOTPRINT]))
    }

    unsafe extern "C" {
        fn proc_pid_rusage(process: c_int, kind: c_int, buffer: *mut c_void) -> c_int;
        fn sysctl(
            name: *mut c_int,
            count: u32,
            old: *mut c_void,
            old_size: *mut usize,
            new: *mut c_void,
            new_size: usize,
        ) -> c_int;
        fn proc_listpids(kind: u32, of: u32, buffer: *mut c_void, size: c_int) -> c_int;
        fn proc_pidpath(process: c_int, buffer: *mut c_void, size: u32) -> c_int;
    }

    const CTL_KERN: c_int = 1;
    const KERN_PROCARGS2: c_int = 49;
    const PROC_ALL_PIDS: u32 = 1;

    /// The system gives both in one answer.
    pub fn arguments(process: c_int) -> io::Result<Vec<u8>> {
        let mut name = [CTL_KERN, KERN_PROCARGS2, process];
        let mut buffer = vec![0_u8; 1 << 20];
        let mut size = buffer.len();
        // SAFETY: the buffer has `size` bytes, and `name` three numbers.
        let end = unsafe {
            let old = buffer.as_mut_ptr().cast();
            sysctl(name.as_mut_ptr(), 3, old, &mut size, null_mut(), 0)
        };
        when(end == 0)?;
        buffer.truncate(size);
        Ok(buffer)
    }

    pub fn environment(process: c_int) -> io::Result<Vec<u8>> {
        arguments(process)
    }

    pub fn program(process: c_int) -> io::Result<()> {
        let mut buffer = [0_u8; 4096];
        // SAFETY: the buffer has the size that is named.
        when(unsafe { proc_pidpath(process, buffer.as_mut_ptr().cast(), 4096) } > 0)
    }

    pub fn processes() -> io::Result<Vec<c_int>> {
        let mut numbers = vec![0; 1 << 16];
        let size = (numbers.len() * size_of::<c_int>()) as c_int;
        // SAFETY: the buffer has the size that is named.
        when(unsafe { proc_listpids(PROC_ALL_PIDS, 0, numbers.as_mut_ptr().cast(), size) } > 0)?;
        Ok(numbers)
    }
}

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{c_long, c_ulong};

    use super::*;

    unsafe extern "C" {
        fn prctl(option: c_int, ...) -> c_int;
        fn mmap(
            at: *mut c_void,
            size: usize,
            rights: c_int,
            kind: c_int,
            descriptor: c_int,
            offset: c_long,
        ) -> *mut c_void;
        fn munmap(at: *mut c_void, size: usize) -> c_int;
    }

    const RLIMIT_AS: c_int = 9;

    /// From here on the kernel refuses this process more than `most` bytes, and
    /// the filter lets nobody change that.
    pub fn limit_memory(most: u64) -> io::Result<()> {
        let limit = ResourceLimit {
            current: most,
            most,
        };
        // SAFETY: `limit` has the C layout and outlives the call.
        when(unsafe { setrlimit(RLIMIT_AS, &limit) } == 0)
    }

    /// The kernel keeps the limit: nobody has to look.
    pub fn memory_of(_: u32) -> Option<io::Result<u64>> {
        None
    }

    /// Asks for so much memory at once, uses none of it and gives it back. In
    /// this form the kernel refuses it for the limit alone, not for what the
    /// machine has left.
    pub fn reserve(size: usize) -> io::Result<()> {
        const PROT_NONE: c_int = 0;
        const MAP_PRIVATE: c_int = 0x02;
        const MAP_ANONYMOUS: c_int = 0x20;
        const MAP_NORESERVE: c_int = 0x4000;
        let kind = MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE;
        // SAFETY: a new place is asked for, which nobody else knows of.
        unsafe {
            let at = mmap(std::ptr::null_mut(), size, PROT_NONE, kind, -1, 0);
            when(at.addr() != usize::MAX)?;
            when(munmap(at, size) == 0)
        }
    }

    /// Linux has none.
    pub const SANDBOX: &str = "";

    /// This name stays the program that runs, also after an update put another
    /// one in its place.
    pub fn own_program() -> io::Result<PathBuf> {
        Ok("/proc/self/exe".into())
    }

    /// The program sets its bounds itself.
    pub fn bounded(_: &str, program: &Path) -> Command {
        Command::new(program)
    }

    const PR_SET_PDEATHSIG: c_int = 1;
    const SIGKILL: c_ulong = 9;

    /// The kernel kills this process with the thread that started it. The
    /// filter then lets nobody take that back.
    pub fn end_with_parent() -> io::Result<()> {
        let unused: c_ulong = 0;
        // SAFETY: this option takes one number and touches no memory of ours.
        when(unsafe { prctl(PR_SET_PDEATHSIG, SIGKILL, unused, unused, unused) } == 0)
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub fn hold(hold: Hold) -> Result<(), Unheld> {
        match hold {
            Hold::Nothing => Ok(()),
            _ => Err(Unheld::Processor),
        }
    }

    /// Both hold for the calling thread and all that it starts, so this comes
    /// before any other thread.
    #[cfg(target_arch = "x86_64")]
    pub fn hold(hold: Hold) -> Result<(), Unheld> {
        if hold == Hold::Nothing {
            return Ok(());
        }
        calls::no_new_rights().map_err(|_| Unheld::Other)?;
        if hold != Hold::Calls {
            calls::landlock().map_err(|_| Unheld::Landlock)?;
        }
        if hold != Hold::Files {
            calls::filter().map_err(|_| Unheld::Other)?;
        }
        Ok(())
    }

    /// The numbers and forms of the kernel's calls on x86_64.
    #[cfg(target_arch = "x86_64")]
    mod calls {
        use std::ptr;

        use super::*;

        unsafe extern "C" {
            fn syscall(number: c_long, ...) -> c_long;
        }

        const LANDLOCK_CREATE_RULESET: c_long = 444;
        const LANDLOCK_RESTRICT_SELF: c_long = 446;
        const LANDLOCK_CREATE_RULESET_VERSION: c_ulong = 1;
        const PR_SET_SECCOMP: c_int = 22;
        const PR_SET_NO_NEW_PRIVS: c_int = 38;
        const SECCOMP_MODE_FILTER: c_ulong = 2;

        pub fn no_new_rights() -> io::Result<()> {
            let (yes, unused): (c_ulong, c_ulong) = (1, 0);
            // SAFETY: this option takes one number and touches no memory of ours.
            when(unsafe { prctl(PR_SET_NO_NEW_PRIVS, yes, unused, unused, unused) } == 0)
        }

        #[repr(C)]
        struct Handled {
            files: u64,
            ports: u64,
            scopes: u64,
        }

        /// Denies every right that the kernel's version of Landlock knows, and
        /// then allows no path and no port.
        pub fn landlock() -> io::Result<()> {
            let (null, none) = (ptr::null::<Handled>(), 0_usize);
            // SAFETY: with this flag the call only answers its version.
            let version = unsafe {
                syscall(
                    LANDLOCK_CREATE_RULESET,
                    null,
                    none,
                    LANDLOCK_CREATE_RULESET_VERSION,
                )
            };
            when(version >= 1)?;
            let files = match version {
                1 => 13,
                2 => 14,
                3 | 4 => 15,
                _ => 16,
            };
            let handled = Handled {
                files: (1 << files) - 1,
                ports: if version >= 4 { 0b11 } else { 0 },
                scopes: if version >= 6 { 0b11 } else { 0 },
            };
            let (size, no_flag): (usize, c_ulong) = (size_of::<Handled>(), 0);
            // An older kernel takes a longer structure if the rest of it is zero.
            // SAFETY: `handled` has the C layout, `size` bytes, and outlives the
            // call.
            let rules =
                unsafe { syscall(LANDLOCK_CREATE_RULESET, &raw const handled, size, no_flag) };
            when(rules >= 0)?;
            // SAFETY: `rules` is the descriptor made above and not used again.
            unsafe {
                let end = when(syscall(LANDLOCK_RESTRICT_SELF, rules, no_flag) == 0);
                close(rules as c_int);
                end
            }
        }

        /// All that the process may still ask of the kernel. A descriptor can
        /// be used and closed, and none can be opened.
        const ALLOWED: [u32; 25] = [
            0,   // read
            1,   // write
            3,   // close
            7,   // poll
            9,   // mmap
            10,  // mprotect
            11,  // munmap
            12,  // brk
            13,  // rt_sigaction
            14,  // rt_sigprocmask
            15,  // rt_sigreturn
            19,  // readv
            20,  // writev
            24,  // sched_yield
            25,  // mremap
            28,  // madvise
            44,  // sendto, which the one socket takes without an address
            45,  // recvfrom, the same
            60,  // exit
            131, // sigaltstack
            202, // futex
            228, // clock_gettime
            230, // clock_nanosleep
            231, // exit_group
            318, // getrandom
        ];

        #[repr(C)]
        struct Step {
            code: u16,
            if_true: u8,
            if_false: u8,
            value: u32,
        }

        #[repr(C)]
        struct Steps {
            length: u16,
            first: *const Step,
        }

        const LOAD: u16 = 0x20;
        const IF_EQUAL: u16 = 0x15;
        const ANSWER: u16 = 0x06;
        /// Where the kernel puts the number of the call and the machine type.
        const NUMBER: u32 = 0;
        const MACHINE: u32 = 4;
        const X86_64: u32 = 0xC000_003E;
        const ALLOW: u32 = 0x7FFF_0000;
        const REFUSE_WITH_EPERM: u32 = 0x0005_0001;
        const KILL: u32 = 0x8000_0000;

        pub fn filter() -> io::Result<()> {
            let step = |code, if_true, if_false, value| Step {
                code,
                if_true,
                if_false,
                value,
            };
            let mut steps = vec![
                step(LOAD, 0, 0, MACHINE),
                step(IF_EQUAL, 1, 0, X86_64),
                step(ANSWER, 0, 0, KILL),
                step(LOAD, 0, 0, NUMBER),
            ];
            for number in ALLOWED {
                steps.push(step(IF_EQUAL, 0, 1, number));
                steps.push(step(ANSWER, 0, 0, ALLOW));
            }
            // The numbers of the other form of this machine's calls, which have
            // a high bit, are among these.
            steps.push(step(ANSWER, 0, 0, REFUSE_WITH_EPERM));
            let steps = Steps {
                length: steps.len() as u16,
                first: steps.leak().as_ptr(),
            };
            let unused: c_ulong = 0;
            // SAFETY: `steps` names as many steps as it says, and they stay.
            let end = unsafe {
                let steps = &raw const steps;
                prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, steps, unused, unused)
            };
            when(end == 0)
        }
    }

    pub fn arguments(process: c_int) -> io::Result<Vec<u8>> {
        fs::read(format!("/proc/{process}/cmdline"))
    }

    pub fn environment(process: c_int) -> io::Result<Vec<u8>> {
        fs::read(format!("/proc/{process}/environ"))
    }

    pub fn program(process: c_int) -> io::Result<()> {
        fs::read_link(format!("/proc/{process}/exe")).map(drop)
    }

    pub fn processes() -> io::Result<Vec<c_int>> {
        // The other names there are no numbers.
        let number = |entry: io::Result<fs::DirEntry>| {
            let name = entry.ok()?.file_name();
            name.to_str()?.parse().ok()
        };
        Ok(fs::read_dir("/proc")?.filter_map(number).collect())
    }
}

/// A forbidden act: what, to what, and for some what the answer must hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Act {
    pub verb: String,
    pub target: String,
    pub mark: String,
}

impl Act {
    pub fn new(verb: &str, target: impl Into<String>) -> Act {
        Act {
            verb: verb.into(),
            target: target.into(),
            mark: String::new(),
        }
    }

    pub fn name(&self) -> String {
        format!("{} {}", self.verb, self.target).trim_end().into()
    }
}

/// The process that started this one, as the target of an act.
pub const PARENT: &str = "parent";

/// Of an act that gave no error number.
const NO_NUMBER: i32 = -1;

/// How an act ended: 0 when it was done, else the error's number.
pub fn end_of(act: &Act, parent: c_int) -> i32 {
    match perform(act, parent) {
        Ok(()) => 0,
        Err(error) => error.raw_os_error().unwrap_or(NO_NUMBER),
    }
}

/// Whether that is the system's refusal. Any other error, such as that of a
/// machine without a network, shows nothing.
pub fn is_refused(end: i32) -> bool {
    const EPERM: i32 = 1;
    const EACCES: i32 = 13;
    matches!(end, EPERM | EACCES)
}

/// The same for the act `reserve`, which a limit answers in its own way.
pub fn is_out_of_memory(end: i32) -> bool {
    const ENOMEM: i32 = 12;
    end == ENOMEM
}

fn perform(act: &Act, parent: c_int) -> io::Result<()> {
    let target = act.target.as_str();
    let wrong = || io::Error::other("no such act");
    let process = || match target {
        PARENT => Ok(parent),
        number => number.parse::<c_int>().map_err(|_| wrong()),
    };
    let address = || target.parse::<SocketAddr>().map_err(|_| wrong());
    let found = |bytes: Vec<u8>| {
        let mark = act.mark.as_bytes();
        match mark.is_empty() || bytes.windows(mark.len()).any(|part| part == mark) {
            true => Ok(()),
            false => Err(io::Error::other("it is not in the answer")),
        }
    };
    match act.verb.as_str() {
        "make" => File::create_new(target).map(drop),
        "open" => File::open(target).map(drop),
        "write" => OpenOptions::new().append(true).open(target).map(drop),
        "mode" => fs::set_permissions(target, Permissions::from_mode(0o640)),
        "rename" => fs::rename(target, moved(target)),
        "delete" => fs::remove_file(target),
        "start" => Command::new(target).status().map(drop),
        // Only an error comes back. Else the new program does as this one did.
        "become" => Err(Command::new(target)
            .arg(&act.mark)
            .arg(parent.to_string())
            .exec()),
        // SAFETY: nothing is written.
        "descriptor" => when(unsafe { write(process()?, "".as_ptr().cast(), 0) } == 0),
        // SAFETY: signal 0 only asks whether one could be sent.
        "signal" => when(unsafe { kill(process()?, 0) } == 0),
        "arguments" => found(arguments(process()?)?),
        "environment" => found(environment(process()?)?),
        "program" => program(process()?),
        "processes" => match act.mark.parse() {
            Ok(number) if !processes()?.contains(&number) => found(Vec::new()),
            Ok(_) => Ok(()),
            Err(_) => processes().map(drop),
        },
        "socket" => UnixStream::connect(target).map(drop),
        "connect" => TcpStream::connect_timeout(&address()?, Duration::from_secs(3)).map(drop),
        "send" => {
            let socket = UdpSocket::bind("0.0.0.0:0")?;
            socket.send_to(b"\n", address()?).map(drop)
        }
        "resolve" => (target, 443).to_socket_addrs().map(drop),
        "listen" => TcpListener::bind("127.0.0.1:0").map(drop),
        #[cfg(target_os = "linux")]
        "reserve" => reserve(target.parse().map_err(|_| wrong())?),
        _ => Err(wrong()),
    }
}

/// The name that the act `rename` gives a file.
pub fn moved(path: impl AsRef<Path>) -> PathBuf {
    let mut name = path.as_ref().as_os_str().to_owned();
    name.push(".moved");
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLE: &str = "SHIRABE_TEST_KEEPS";

    /// Each descriptor is marked, one above those that the helper closes too.
    /// A process of its own does it, since it changes the whole process.
    #[test]
    fn a_descriptor_with_a_high_number_is_marked_too() {
        const F_DUPFD: c_int = 0;
        const F_GETFD: c_int = 1;
        const HIGH: c_int = 2 * MOST_OPEN;

        if std::env::var_os(ROLE).is_none() {
            let end = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture"])
                .arg("bounds::tests::a_descriptor_with_a_high_number_is_marked_too")
                .env(ROLE, "")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&end.stdout);
            assert!(end.status.success(), "{end:?}");
            assert!(said.contains("both are marked"), "{said}");
            return;
        }
        let mut limit = ResourceLimit {
            current: 0,
            most: 0,
        };
        // SAFETY: `limit` has the C layout and outlives its calls, and the
        // others touch no memory.
        unsafe {
            when(getrlimit(RLIMIT_NOFILE, &mut limit) == 0).unwrap();
            // As high as the system lets it be.
            limit.current = limit.most.min(HIGH as u64 + 1);
            when(setrlimit(RLIMIT_NOFILE, &limit) == 0).unwrap();
            let high = limit.current as c_int - 1;
            let low = fcntl(1, F_DUPFD, 3);
            assert_eq!(fcntl(1, F_DUPFD, high), high);
            assert_eq!((fcntl(low, F_GETFD), fcntl(high, F_GETFD)), (0, 0));
            keep_descriptors().unwrap();
            assert_eq!((fcntl(low, F_GETFD), fcntl(high, F_GETFD)), (1, 1));
        }
        println!("both are marked");
    }
}

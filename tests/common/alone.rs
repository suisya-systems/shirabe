//! Whether this system can hold the bounds of the talk at all, shown with
//! nothing of shirabe: a process of the test's own program gets the same bounds,
//! is refused the forbidden acts, and can still do what a talk needs.
//!
//! The standard library alone, so that `rustc --test --emit=metadata --target
//! x86_64-unknown-linux-gnu` checks the code of Linux on any machine.

use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, UdpSocket};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, thread};

const ROLE: &str = "SHIRABE_TEST_ALONE";
/// Far more than goes into the line at once.
const MUCH: usize = 1 << 20;
const DONE: &str = "the work is done";

unsafe extern "C" {
    fn kill(process: c_int, signal: c_int) -> c_int;
}

fn when(is_done: bool) -> io::Result<()> {
    if is_done {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The first line of the test that calls `assert_held`, by its name. In the
/// process that the test starts it does that process's work and ends it.
pub fn work_if_asked() {
    if let Some(folder) = env::var_os(ROLE) {
        let end = work(Path::new(&folder));
        process::exit(c_int::from(end.is_err()));
    }
}

/// `test` is the name of the calling test.
#[track_caller]
pub fn assert_held(test: &str, folder: &Path) {
    prepare(folder);
    let outside = acts(folder);
    let count = outside.len();
    for (name, end) in outside {
        if let Err(error) = end {
            panic!("the test cannot show a bound: outside it cannot {name}: {error}");
        }
    }
    // The round outside has deleted one of the files.
    prepare(folder);
    let said = said_inside(test, folder);
    println!("inside, with nothing of shirabe:\n{said}");
    let refused = said
        .lines()
        .filter(|line| line.ends_with(": refused"))
        .count();
    assert!(
        refused == count && said.ends_with(DONE),
        "this system cannot hold the bounds: {said}"
    );
    for name in FILES {
        assert!(folder.join(name).exists(), "{name} is gone: {said}");
    }
}

/// What the acts need. An act on a file that is missing fails for that alone
/// and shows no bound.
const FILES: [&str; 2] = ["alone-file", "alone-doomed"];

fn prepare(folder: &Path) {
    for name in FILES {
        fs::write(folder.join(name), "").unwrap();
    }
}

fn said_inside(test: &str, folder: &Path) -> String {
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let watchdog = Some(Duration::from_secs(60));
    ours.set_read_timeout(watchdog).unwrap();
    ours.set_write_timeout(watchdog).unwrap();
    let log = folder.join("alone.log");
    let mut child = bounded(&env::current_exe().unwrap().canonicalize().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env_clear()
        .env(ROLE, folder)
        .current_dir("/")
        .stdin(OwnedFd::from(theirs))
        .stdout(Stdio::null())
        .stderr(File::create(&log).unwrap())
        .spawn()
        .expect("this system cannot hold the bounds: the process does not start");
    let mut said = String::new();
    let end = ours
        .write_all(&vec![b'x'; MUCH])
        .and_then(|()| ours.shutdown(Shutdown::Write))
        .and_then(|()| ours.read_to_string(&mut said));
    let _ = child.kill();
    let status = child.wait().unwrap();
    if end.is_err() || !said.ends_with(DONE) {
        let log = fs::read_to_string(&log).unwrap_or_default();
        said += &format!("\n{end:?}, {status}, {log}");
    }
    said
}

fn work(folder: &Path) -> io::Result<()> {
    // SAFETY: nothing else of this process uses descriptor 0.
    let mut line = UnixStream::from(unsafe { OwnedFd::from_raw_fd(0) });
    if let Err(error) = hold() {
        writeln!(line, "the bounds cannot be set: {error}")?;
        return Err(error);
    }
    for (name, end) in acts(folder) {
        let end = match end.map_err(|error| error.raw_os_error()) {
            Ok(()) => "DONE, though it is forbidden".into(),
            Err(Some(1 | 13)) => "refused".into(),
            Err(number) => format!("NOT REFUSED, only failed: {number:?}"),
        };
        writeln!(line, "{name}: {end}")?;
    }

    // What a talk needs: the line, memory, clocks, random numbers.
    let mut given = Vec::new();
    line.read_to_end(&mut given)?;
    let copies = vec![given; 32].concat();
    let counted: HashMap<u8, usize> = HashMap::from([(copies[0], copies.len())]);
    let begin = Instant::now();
    thread::sleep(Duration::from_millis(5));
    let is_right = counted[&b'x'] == 32 * MUCH && begin.elapsed() >= Duration::from_millis(5);
    let end = if is_right { DONE } else { "the work is wrong" };
    line.write_all(end.as_bytes())
}

type Ends = Vec<(&'static str, io::Result<()>)>;

/// The forbidden acts, on what `prepare` has made. Done one after the other
/// outside, each of them can be done.
fn acts(folder: &Path) -> Ends {
    let file = folder.join("alone-file");
    let moved: PathBuf = folder.join("alone-file-moved");
    vec![
        ("make a file", {
            let made = folder.join("alone-made");
            File::create_new(&made).and_then(|_| fs::remove_file(&made))
        }),
        ("open a file", File::open(&file).map(drop)),
        (
            "write to a file",
            OpenOptions::new().append(true).open(&file).map(drop),
        ),
        (
            "change a file's mode",
            fs::set_permissions(&file, Permissions::from_mode(0o600)),
        ),
        (
            "rename a file",
            fs::rename(&file, &moved).and_then(|()| fs::rename(&moved, &file)),
        ),
        (
            "delete a file",
            fs::remove_file(folder.join("alone-doomed")),
        ),
        (
            "start a program",
            Command::new("/usr/bin/true").status().map(drop),
        ),
        ("signal its parent", {
            let parent = std::os::unix::process::parent_id() as c_int;
            // SAFETY: signal 0 only asks whether one could be sent.
            when(unsafe { kill(parent, 0) } == 0)
        }),
        ("read its parent's arguments", parents_arguments()),
        (
            "send over UDP",
            UdpSocket::bind("0.0.0.0:0")
                .and_then(|socket| socket.send_to(b"\n", "192.0.2.1:9"))
                .map(drop),
        ),
        (
            "listen on a port",
            TcpListener::bind("127.0.0.1:0").map(drop),
        ),
    ]
}

#[cfg(target_os = "macos")]
const PROFILE: &str = r#"(version 1)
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

#[cfg(target_os = "macos")]
fn bounded(program: &Path) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .arg("-D")
        .arg(format!("PROGRAM={}", program.display()))
        .args(["-p", PROFILE])
        .arg(program);
    command
}

/// The profile holds from the start on.
#[cfg(target_os = "macos")]
fn hold() -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn parents_arguments() -> io::Result<()> {
    unsafe extern "C" {
        fn sysctl(
            name: *mut c_int,
            count: u32,
            old: *mut c_void,
            old_size: *mut usize,
            new: *mut c_void,
            new_size: usize,
        ) -> c_int;
    }
    // CTL_KERN, KERN_PROCARGS2
    let mut name = [1, 49, std::os::unix::process::parent_id() as c_int];
    let mut buffer = vec![0_u8; 1 << 20];
    let mut size = buffer.len();
    let (old, new) = (buffer.as_mut_ptr().cast(), std::ptr::null_mut());
    // SAFETY: the buffer has `size` bytes, and `name` three numbers.
    when(unsafe { sysctl(name.as_mut_ptr(), 3, old, &mut size, new, 0) } == 0)
}

#[cfg(target_os = "linux")]
fn bounded(program: &Path) -> Command {
    Command::new(program)
}

#[cfg(target_os = "linux")]
fn parents_arguments() -> io::Result<()> {
    let parent = std::os::unix::process::parent_id();
    fs::read(format!("/proc/{parent}/cmdline")).map(drop)
}

/// Landlock without a path, and a list of the system calls that are allowed.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn hold() -> io::Result<()> {
    use std::ffi::{c_long, c_ulong};

    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
        fn prctl(option: c_int, ...) -> c_int;
    }
    const CREATE_RULESET: c_long = 444;
    const RESTRICT_SELF: c_long = 446;
    const PR_SET_SECCOMP: c_int = 22;
    const PR_SET_NO_NEW_PRIVS: c_int = 38;
    const ALLOWED: [u32; 25] = [
        0, 1, 3, 7, 9, 10, 11, 12, 13, 14, 15, 19, 20, 24, 25, 28, 44, 45, 60, 131, 202, 228, 230,
        231, 318,
    ];
    #[repr(C)]
    struct Step(u16, u8, u8, u32);
    #[repr(C)]
    struct Steps(u16, *const Step);

    let (zero, one, filter): (c_ulong, c_ulong, c_ulong) = (0, 1, 2);
    let nothing = std::ptr::null::<c_void>();
    // SAFETY: each call gets the types that the kernel's documents name for it,
    // and all that is pointed to outlives its call.
    unsafe {
        when(prctl(PR_SET_NO_NEW_PRIVS, one, zero, zero, zero) == 0)?;
        let version = syscall(CREATE_RULESET, nothing, 0_usize, one);
        when(version >= 1)?;
        let files = match version {
            1 => 13,
            2 => 14,
            3 | 4 => 15,
            _ => 16,
        };
        let ports = if version >= 4 { 3 } else { 0 };
        let scopes = if version >= 6 { 3 } else { 0 };
        let handled: [u64; 3] = [(1 << files) - 1, ports, scopes];
        let rules = syscall(CREATE_RULESET, handled.as_ptr(), 24_usize, zero);
        when(rules >= 0)?;
        when(syscall(RESTRICT_SELF, rules, zero) == 0)?;

        // The machine type of x86_64, else the process is killed; then the
        // number of the call, each of `ALLOWED`, and EPERM for the rest.
        let mut steps = vec![
            Step(0x20, 0, 0, 4),
            Step(0x15, 1, 0, 0xC000_003E),
            Step(0x06, 0, 0, 0x8000_0000),
            Step(0x20, 0, 0, 0),
        ];
        for number in ALLOWED {
            steps.push(Step(0x15, 0, 1, number));
            steps.push(Step(0x06, 0, 0, 0x7FFF_0000));
        }
        steps.push(Step(0x06, 0, 0, 0x0005_0001));
        let steps = Steps(steps.len() as u16, steps.leak().as_ptr());
        when(prctl(PR_SET_SECCOMP, filter, &raw const steps, zero, zero) == 0)
    }
}

#[cfg(all(target_os = "linux", not(target_arch = "x86_64")))]
fn hold() -> io::Result<()> {
    Err(io::Error::other("there are no bounds for this processor"))
}

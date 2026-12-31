//! The folder that holds the record, and the only code that writes in it.

use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::args::is_hex;
use crate::job::{Job, Kind};
use crate::settings::{Ceilings, Fault, TalkCeilings};

/// Why something could not be done. The text holds no key and no text of a job.
pub enum Trouble {
    /// Only the person can mend it, so starting the service again is of no use.
    Mend(String),
    Failed(String),
}

impl Trouble {
    pub fn text(&self) -> &str {
        match self {
            Trouble::Mend(text) | Trouble::Failed(text) => text,
        }
    }
}

fn failed(what: &str) -> impl FnOnce(io::Error) -> Trouble {
    move |error| {
        let text = format!("{what}: {error}");
        // Permissions stay as they are until the person changes them.
        if error.kind() == io::ErrorKind::PermissionDenied {
            Trouble::Mend(text)
        } else {
            Trouble::Failed(text)
        }
    }
}

/// `record.json`
#[derive(Serialize, Deserialize)]
pub struct Record {
    pub desk: String,
    /// What the service last started with: the ceilings, or why it stopped.
    pub most: Result<Ceilings, Vec<Fault>>,
    /// Always there, if only as `null`: one that is lost is not taken for no job.
    #[serde(deserialize_with = "present")]
    pub newest: Option<String>,
    /// The same two for the talk. A record from before there was a talk has
    /// neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talk: Option<Result<TalkCeilings, Vec<Fault>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_talk: Option<String>,
}

impl Record {
    /// Whether its names have their form. The newest keys become part of a path.
    fn is_whole(&self) -> bool {
        is_hex(&self.desk)
            && self.newest.as_deref().is_none_or(is_hex)
            && self.newest_talk.as_deref().is_none_or(is_hex)
    }

    /// It counts only for a job of its own kind: an `ask` that was cut off may
    /// have left a key here that the other kind took later.
    pub fn newest(&self, kind: Kind) -> Option<&String> {
        match kind {
            Kind::LookUp => self.newest.as_ref(),
            Kind::Talk => self.newest_talk.as_ref(),
        }
    }

    pub fn set_newest(&mut self, kind: Kind, key: String) {
        match kind {
            Kind::LookUp => self.newest = Some(key),
            Kind::Talk => self.newest_talk = Some(key),
        }
    }
}

/// Without this serde would read a missing field as `None`.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer)
}

/// `alive.json`
#[derive(Serialize, Deserialize)]
struct Alive {
    seen_at: u64,
}

pub fn home() -> Result<PathBuf, Trouble> {
    match env::var_os("HOME").map(PathBuf::from) {
        Some(home) if home.is_absolute() => Ok(home),
        _ => Err(Trouble::Mend("HOME is not set to a full path".into())),
    }
}

pub fn settings_path(home: &Path) -> PathBuf {
    home.join(".config/shirabe/settings.toml")
}

/// A file of its own, so that no fault in it can reach the look-ups.
pub fn talk_settings_path(home: &Path) -> PathBuf {
    home.join(".config/shirabe/talk.toml")
}

fn place(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/shirabe")
    } else {
        home.join(".local/share/shirabe")
    }
}

pub struct Folder {
    path: PathBuf,
    name: String,
}

impl Folder {
    /// For the commands, which never make anything of the folder themselves.
    pub fn open(home: &Path) -> Result<Folder, Trouble> {
        let folder = Folder::at(&place(home))?;
        if !is_private(&folder.jobs(), "the folder of jobs")? {
            return Err(folder.lost());
        }
        Ok(folder)
    }

    /// For the service. What it makes here is empty; `begin` fills it.
    pub fn make(home: &Path) -> Result<Folder, Trouble> {
        let path = place(home);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(failed("the folder cannot be made"))?;
        }
        make_private(&path)?;
        let folder = Folder::at(&path)?;
        is_private(&folder.jobs(), "the folder of jobs")?;
        Ok(folder)
    }

    fn at(path: &Path) -> Result<Folder, Trouble> {
        if !is_private(path, "the folder")? {
            return Err(Trouble::Failed(
                "there is no folder yet: the service has never been started here".into(),
            ));
        }
        let path = path
            .canonicalize()
            .map_err(failed("the folder cannot be found"))?;
        let name = path
            .to_str()
            .ok_or_else(|| Trouble::Mend("the folder's path is not UTF-8".into()))?
            .to_owned();
        Ok(Folder { path, name })
    }

    /// The folder as it is printed, and as `--folder` must give it.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn jobs(&self) -> PathBuf {
        self.path.join("jobs")
    }

    fn job_path(&self, key: &str) -> PathBuf {
        self.jobs().join(format!("{key}.json"))
    }

    fn lost(&self) -> Trouble {
        Trouble::Mend(
            "a part of the record is lost, or the service was never started here; \
             nothing is made anew in its place"
                .into(),
        )
    }

    pub fn record(&self) -> Result<Record, Trouble> {
        self.record_if_any()?.ok_or_else(|| self.lost())
    }

    fn record_if_any(&self) -> Result<Option<Record>, Trouble> {
        match read::<Record>(&self.path.join("record.json"), "the record")? {
            Some(record) if !record.is_whole() => {
                Err(Trouble::Mend("the record is damaged".into()))
            }
            record => Ok(record),
        }
    }

    pub fn seen_at(&self) -> Result<Option<u64>, Trouble> {
        let alive: Option<Alive> = read(&self.path.join("alive.json"), "the sign of life")?;
        Ok(alive.map(|alive| alive.seen_at))
    }

    pub fn job(&self, key: &str) -> Result<Option<Job>, Trouble> {
        match read::<Job>(&self.job_path(key), "the file of a job")? {
            Some(job) if !job.is_whole() => Err(Trouble::Mend(
                "the file of a job does not hold what its state needs".into(),
            )),
            job => Ok(job),
        }
    }

    /// Every key in the record.
    pub fn keys(&self) -> Result<Vec<String>, Trouble> {
        let what = "the folder of jobs cannot be read";
        let mut keys = Vec::new();
        for entry in fs::read_dir(self.jobs()).map_err(failed(what))? {
            let name = entry.map_err(failed(what))?.file_name();
            let key = name.to_str().and_then(|name| name.strip_suffix(".json"));
            keys.extend(key.filter(|key| is_hex(key)).map(str::to_owned));
        }
        Ok(keys)
    }

    /// Held by the service as long as it runs. `None` when another one holds it.
    pub fn serving(&self) -> Result<Option<File>, Trouble> {
        let file = open_lock(&self.path.join("serving"))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => {
                Err(failed("the service's lock cannot be taken")(error))
            }
        }
    }

    /// Waits for the lock that every change is made under.
    pub fn lock(&self) -> Result<Locked<'_>, Trouble> {
        self.take_lock(true)
    }

    /// The same for the start of the service, where `begin` judges what a
    /// missing folder of jobs means.
    pub fn lock_to_begin(&self) -> Result<Locked<'_>, Trouble> {
        self.take_lock(false)
    }

    fn take_lock(&self, needs_jobs: bool) -> Result<Locked<'_>, Trouble> {
        self.is_still_there(needs_jobs)?;
        let file = open_lock(&self.path.join("lock"))?;
        file.lock().map_err(failed("the lock cannot be taken"))?;
        // The wait may have been long.
        self.is_still_there(needs_jobs)?;
        // Left by a call that was killed; it may hold a text.
        for left in [self.path.join("new"), self.jobs().join("new")] {
            match fs::remove_file(left) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(failed("a file left behind cannot be removed")(error));
                }
                _ => {}
            }
        }
        Ok(Locked {
            folder: self,
            _file: file,
        })
    }

    /// The service runs for long, and either folder may have been taken away or
    /// replaced since it looked.
    fn is_still_there(&self, needs_jobs: bool) -> Result<(), Trouble> {
        let has_folder = is_private(&self.path, "the folder")?;
        let has_jobs = is_private(&self.jobs(), "the folder of jobs")?;
        if has_folder && (has_jobs || !needs_jobs) {
            Ok(())
        } else {
            Err(self.lost())
        }
    }
}

/// The folder while this process holds its lock.
pub struct Locked<'a> {
    folder: &'a Folder,
    _file: File,
}

impl Locked<'_> {
    /// The record the service starts with, made at its first start alone.
    pub fn begin(&self) -> Result<Record, Trouble> {
        let folder = self.folder;
        let has_jobs = is_private(&folder.jobs(), "the folder of jobs")?;
        if let Some(record) = folder.record_if_any()? {
            return if has_jobs {
                Ok(record)
            } else {
                Err(folder.lost())
            };
        }
        let has_served = folder.path.join("alive.json").symlink_metadata().is_ok();
        let has_files = has_jobs
            && fs::read_dir(folder.jobs())
                .map_err(failed("the folder of jobs cannot be read"))?
                .next()
                .is_some();
        if has_served || has_files {
            return Err(folder.lost());
        }
        make_private(&folder.jobs())?;
        Ok(Record {
            desk: random_name()?,
            most: Err(Vec::new()),
            newest: None,
            talk: None,
            newest_talk: None,
        })
    }

    pub fn write_record(&self, record: &Record) -> Result<(), Trouble> {
        self.write(&self.folder.path, "record.json", record)
    }

    pub fn write_job(&self, key: &str, job: &Job) -> Result<(), Trouble> {
        self.write(&self.folder.jobs(), &format!("{key}.json"), job)
    }

    /// For a job that is found as it should be: whoever wrote it may have been
    /// killed before its new file was sure to outlast a loss of power.
    pub fn keep_jobs(&self) -> Result<(), Trouble> {
        File::open(self.folder.jobs())
            .and_then(|jobs| jobs.sync_all())
            .map_err(failed("the record cannot be written"))
    }

    pub fn write_alive(&self) -> Result<(), Trouble> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let seen_at = now.map_or(0, |now| now.as_secs());
        self.write(&self.folder.path, "alive.json", &Alive { seen_at })
    }

    /// Puts a whole file in place of another, so that no reader sees a half.
    fn write<T: Serialize>(
        &self,
        directory: &Path,
        name: &str,
        content: &T,
    ) -> Result<(), Trouble> {
        let new = directory.join("new");
        let write = || {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            file.write_all(&serde_json::to_vec(content)?)?;
            file.sync_all()?;
            fs::rename(&new, directory.join(name))?;
            File::open(directory)?.sync_all()
        };
        write().map_err(failed("the record cannot be written"))
    }
}

fn open_lock(path: &Path) -> Result<File, Trouble> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(failed("a lock cannot be opened"))
}

fn make_private(path: &Path) -> Result<(), Trouble> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            Err(failed("a folder cannot be made")(error))
        }
        _ => Ok(()),
    }
}

/// False when nothing is there. Anything but a folder of its owner alone is an
/// error; it is never put right here.
fn is_private(path: &Path, what: &str) -> Result<bool, Trouble> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(failed(&format!("{what} cannot be looked at"))(error)),
    };
    if metadata.is_symlink() {
        Err(Trouble::Mend(format!("{what} is a link")))
    } else if !metadata.is_dir() {
        Err(Trouble::Mend(format!("{what} is no folder")))
    } else if metadata.permissions().mode() & 0o077 != 0 {
        Err(Trouble::Mend(format!(
            "{what} is open to others than its owner"
        )))
    } else {
        Ok(true)
    }
}

/// `None` when there is no such file. What is wrong with a file is told without
/// its content or name.
fn read<T: DeserializeOwned>(path: &Path, what: &str) -> Result<Option<T>, Trouble> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(Trouble::Mend(format!("{what} is not a plain file"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(&format!("{what} cannot be looked at"))(error)),
    }
    let bytes = fs::read(path)
        .map_err(|error| Trouble::Mend(format!("{what} cannot be read: {}", error.kind())))?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| Trouble::Mend(format!("{what} is damaged")))
}

fn random_name() -> Result<String, Trouble> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(failed("no random name can be made"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

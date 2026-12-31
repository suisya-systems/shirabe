//! The caller's commands. They read and write the folder and start no work.

use std::io::{self, Read, Write};

use serde::Serialize;

use crate::args::{Command, Malformed};
use crate::folder::{self, Folder, Record, Trouble};
use crate::job::{Job, Limits, State, View};
use crate::settings::{self, Ceilings};

const INTERFACE: u32 = 1;

/// Why a call prints nothing on stdout.
pub enum Stopped {
    Malformed(Malformed),
    Failed(String),
}

impl From<Trouble> for Stopped {
    fn from(trouble: Trouble) -> Stopped {
        Stopped::Failed(trouble.text().into())
    }
}

#[derive(Serialize)]
struct Answer<'a> {
    interface: u32,
    desk: &'a str,
    folder: &'a str,
    #[serde(flatten)]
    said: Said,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Said {
    Most(Ceilings),
    Job(View),
    Refused(Refusal),
}

/// Said only where the call took nothing.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    Limit,
    Busy,
    Key,
    Question,
    Desk,
}

/// Runs one command and returns the line to print.
pub fn run(command: Command) -> Result<String, Stopped> {
    let home = folder::home()?;
    let open = || -> Result<(Folder, Record), Stopped> {
        let folder = Folder::open(&home)?;
        let record = folder.record()?;
        Ok((folder, record))
    };
    let (mut folder, mut record) = open()?;
    let said = match command {
        Command::Serve => return Err(Stopped::Failed("the service is no command".into())),
        Command::Who => Said::Most(ceilings(&record)?.clone()),
        Command::Ask {
            desk,
            folder: asked_folder,
            key,
            limits,
        } => {
            let is_here = |folder: &Folder, record: &Record| {
                record.desk == desk && folder.name() == asked_folder
            };
            if !is_here(&folder, &record) {
                Said::Refused(Refusal::Desk)
            } else if !ceilings(&record)?.allow(&limits) {
                Said::Refused(Refusal::Limit)
            } else {
                let request = text_on_stdin()?;
                let lock = folder.lock()?;
                // The caller may have been slow: look at everything again.
                let (now, now_record) = open()?;
                let is_still_here = is_here(&now, &now_record);
                record = now_record;
                if !is_still_here {
                    drop(lock);
                    // The answer names the desk that is there now.
                    folder = now;
                    Said::Refused(Refusal::Desk)
                } else {
                    match folder.job(&key)? {
                        Some(job) if job.is_same_ask(&limits, &request) => {
                            lock.keep_jobs()?;
                            view(&folder, job)?
                        }
                        Some(_) => Said::Refused(Refusal::Key),
                        None => match may_begin(&folder, &record, &limits)? {
                            Some(refusal) => Said::Refused(refusal),
                            None => {
                                // In this order: a job that the pointer does not
                                // name would never be seen by the service.
                                record.newest = Some(key.clone());
                                lock.write_record(&record)?;
                                let job = Job::asked(limits, request);
                                lock.write_job(&key, &job)?;
                                view(&folder, job)?
                            }
                        },
                    }
                }
            }
        }
        Command::Show { desk, key } => {
            if record.desk == desk {
                Said::Job(View::new(folder.job(&key)?, folder.seen_at()?))
            } else {
                Said::Refused(Refusal::Desk)
            }
        }
        Command::Answer {
            desk,
            folder: asked_folder,
        } => {
            if record.desk == desk && folder.name() == asked_folder {
                // No job can have a question yet.
                text_on_stdin()?;
                Said::Refused(Refusal::Question)
            } else {
                Said::Refused(Refusal::Desk)
            }
        }
        Command::Cancel { desk, key } => {
            if record.desk == desk {
                end(&folder, &key, Job::cancel, State::Cancelled)?
            } else {
                Said::Refused(Refusal::Desk)
            }
        }
        Command::Forget { desk, key } => {
            if record.desk == desk {
                end(&folder, &key, Job::forget, State::Forgotten)?
            } else {
                Said::Refused(Refusal::Desk)
            }
        }
    };
    let answer = Answer {
        interface: INTERFACE,
        desk: &record.desk,
        folder: folder.name(),
        said,
    };
    serde_json::to_string(&answer)
        .map_err(|_| Stopped::Failed("the answer cannot be written as JSON".into()))
}

fn view(folder: &Folder, job: Job) -> Result<Said, Trouble> {
    Ok(Said::Job(View::new(Some(job), folder.seen_at()?)))
}

fn ceilings(record: &Record) -> Result<&Ceilings, Stopped> {
    record
        .most
        .as_ref()
        .map_err(|faults| Stopped::Failed(settings::list(faults)))
}

/// Whether a job that is not in the record may be written now.
fn may_begin(
    folder: &Folder,
    record: &Record,
    limits: &Limits,
) -> Result<Option<Refusal>, Stopped> {
    if !ceilings(record)?.allow(limits) {
        return Ok(Some(Refusal::Limit));
    }
    let newest = match &record.newest {
        Some(newest) => folder.job(newest)?,
        None => None,
    };
    if newest.is_some_and(|job| !job.has_ended()) {
        return Ok(Some(Refusal::Busy));
    }
    // The pointer may be wrong, as in a record put back from an older copy.
    for key in folder.keys()? {
        if matches!(folder.job(&key), Ok(Some(job)) if !job.has_ended()) {
            return Ok(Some(Refusal::Busy));
        }
    }
    Ok(None)
}

/// `cancel` and `forget`: ends the job, or closes a key that is not known yet.
fn end(folder: &Folder, key: &str, how: fn(&mut Job), closed: State) -> Result<Said, Trouble> {
    let lock = folder.lock()?;
    let before = folder.job(key)?;
    let after = match before.clone() {
        Some(mut job) => {
            how(&mut job);
            job
        }
        None => Job::closed(closed),
    };
    if before.as_ref() == Some(&after) {
        lock.keep_jobs()?;
    } else {
        lock.write_job(key, &after)?;
    }
    view(folder, after)
}

fn text_on_stdin() -> Result<String, Stopped> {
    let mut bytes = Vec::new();
    io::stdin()
        .read_to_end(&mut bytes)
        .map_err(|error| Stopped::Failed(format!("stdin cannot be read: {error}")))?;
    String::from_utf8(bytes)
        .map_err(|_| Stopped::Malformed("the text on stdin is not UTF-8".into()))
}

pub fn print(line: &str) -> Result<(), Stopped> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .map_err(|error| Stopped::Failed(format!("stdout cannot be written: {error}")))
}

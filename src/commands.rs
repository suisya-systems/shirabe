//! The caller's commands. They read and write the folder and start no work.

use std::io::{self, Read, Write};

use serde::Serialize;

use crate::args::{Command, Malformed};
use crate::folder::{self, Folder, Record, Trouble};
use crate::job::{Job, Kind, Limits, State, View};
use crate::settings::{self, Ceilings, Fault, TalkCeilings};
use crate::talk::Question;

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
    Talk(TalkIs),
    Job(View),
    Refused(Refusal),
}

/// Whether the talk is on: its ceilings, or why it is off.
#[derive(Serialize)]
#[serde(untagged)]
enum TalkIs {
    On(TalkCeilings),
    Off { off: Vec<Fault> },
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
    /// The settings turn the talk off.
    Off,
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
        Command::Who { kind: Kind::LookUp } => Said::Most(ceilings(&record)?.clone()),
        Command::Who { kind: Kind::Talk } => {
            ceilings(&record)?;
            Said::Talk(match talk(&record)? {
                Ok(ceilings) => TalkIs::On(ceilings.clone()),
                Err(faults) => TalkIs::Off {
                    off: faults.clone(),
                },
            })
        }
        Command::Ask {
            desk,
            folder: asked_folder,
            key,
            kind,
            limits,
        } => {
            let is_here = |folder: &Folder, record: &Record| {
                record.desk == desk && folder.name() == asked_folder
            };
            if !is_here(&folder, &record) {
                Said::Refused(Refusal::Desk)
            } else if let Some(refusal) = refusal(&record, kind, &limits)? {
                Said::Refused(refusal)
            } else {
                let request = text_on_stdin()?;
                if hands_in_too_much(kind, &limits, &request)? {
                    Said::Refused(Refusal::Limit)
                } else {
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
                            Some(job) if job.is_same_ask(kind, &limits, &request) => {
                                lock.keep_jobs()?;
                                view(&folder, job)?
                            }
                            Some(_) => Said::Refused(Refusal::Key),
                            None => match may_begin(&folder, &record, kind, &limits)? {
                                Some(refusal) => Said::Refused(refusal),
                                None => {
                                    // In this order: a job that the pointer does
                                    // not name would never be seen by the service.
                                    record.set_newest(kind, key.clone());
                                    lock.write_record(&record)?;
                                    let job = Job::asked(kind, limits, request);
                                    lock.write_job(&key, &job)?;
                                    view(&folder, job)?
                                }
                            },
                        }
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

fn talk(record: &Record) -> Result<&Result<TalkCeilings, Vec<Fault>>, Stopped> {
    record.talk.as_ref().ok_or_else(|| {
        Stopped::Failed("the service has not been started since the talk was added".into())
    })
}

/// Whether the settings in force stand against a job of this kind.
fn refusal(record: &Record, kind: Kind, limits: &Limits) -> Result<Option<Refusal>, Stopped> {
    let most = ceilings(record)?;
    let is_within = match kind {
        Kind::LookUp => most.allow(limits),
        Kind::Talk => match talk(record)? {
            Ok(most) => most.allow(limits),
            Err(_) => return Ok(Some(Refusal::Off)),
        },
    };
    Ok((!is_within).then_some(Refusal::Limit))
}

/// Whether the texts of a talk question are longer than its limit.
fn hands_in_too_much(kind: Kind, limits: &Limits, request: &str) -> Result<bool, Stopped> {
    if kind == Kind::LookUp {
        return Ok(false);
    }
    let question = Question::parse(request).ok_or_else(|| {
        Stopped::Malformed("the text on stdin is not a question in the form that is asked".into())
    })?;
    Ok(limits
        .characters
        .is_none_or(|most| question.characters() > most))
}

/// Whether a job that is not in the record may be written now.
fn may_begin(
    folder: &Folder,
    record: &Record,
    kind: Kind,
    limits: &Limits,
) -> Result<Option<Refusal>, Stopped> {
    if let Some(refusal) = refusal(record, kind, limits)? {
        return Ok(Some(refusal));
    }
    let is_under_way = |job: &Job| job.kind == kind && !job.has_ended();
    let newest = match record.newest(kind) {
        Some(newest) => folder.job(newest)?,
        None => None,
    };
    if newest.as_ref().is_some_and(is_under_way) {
        return Ok(Some(Refusal::Busy));
    }
    // The pointer may be wrong, as in a record put back from an older copy.
    for key in folder.keys()? {
        if matches!(folder.job(&key), Ok(Some(job)) if is_under_way(&job)) {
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

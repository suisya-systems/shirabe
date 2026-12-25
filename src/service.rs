//! The resident service: one job at a time, and a sign of life.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::amount::Amount;
use crate::folder::{Folder, Record, Trouble, settings_path};
use crate::job::{Job, Limits, Reason, State};
use crate::lookup::{LookUp, Stop};
use crate::settings;

/// How often the service looks for a job, or for an end put to the one at work.
const LOOK: Duration = Duration::from_millis(500);

/// The lengths of time that a test cannot wait for.
#[derive(Clone, Copy)]
pub struct Pace {
    /// A minute of a job's time limit.
    pub minute: Duration,
    /// How long a look-up may take to end once it is told to stop.
    pub grace: Duration,
    /// Between two signs of life.
    pub pulse: Duration,
}

impl Pace {
    pub const REAL: Pace = Pace {
        minute: Duration::from_secs(60),
        grace: Duration::from_secs(60),
        pulse: Duration::from_secs(30),
    };
}

/// How the service ended. It never ends because it is done.
pub enum End {
    /// Another service runs.
    Taken,
    Trouble(Trouble),
}

impl From<Trouble> for End {
    fn from(trouble: Trouble) -> End {
        End::Trouble(trouble)
    }
}

pub fn serve(home: &Path, look_up: Arc<dyn LookUp>, pace: Pace) -> End {
    match run(home, look_up, pace) {
        Ok(never) => match never {},
        Err(end) => end,
    }
}

enum Never {}

fn run(home: &Path, look_up: Arc<dyn LookUp>, pace: Pace) -> Result<Never, End> {
    let folder = Folder::make(home)?;
    // Before anything is written, so that a second service changes nothing.
    let Some(_serving) = folder.serving()? else {
        return Err(End::Taken);
    };
    let mut unread = start(&folder, home)?;
    eprintln!("shirabe: serving");

    let mut work: Option<Work> = None;
    let mut last_pulse = Instant::now();
    loop {
        revisit(&folder, &mut unread, work.as_ref())?;
        match &mut work {
            Some(at_work) => {
                if at_work.go_on(&folder, pace)? {
                    // Its last numbers are missing if its file was damaged.
                    if folder.job(&at_work.key).is_err() {
                        unread.push(at_work.key.clone());
                    }
                    work = None;
                }
            }
            None => {
                work = next(&folder, &look_up)?;
                if work.is_none() {
                    thread::sleep(LOOK.min(pace.pulse));
                }
            }
        }
        if last_pulse.elapsed() >= pace.pulse {
            folder.lock()?.write_alive()?;
            last_pulse = Instant::now();
        }
    }
}

/// Reads the settings, settles what the last run left, and says in the record
/// what is in force. With a fault in the settings it still does the rest, so
/// that no job says it is at work while no service runs. Returns the keys of the
/// jobs that cannot be read.
fn start(folder: &Folder, home: &Path) -> Result<Vec<String>, Trouble> {
    let lock = folder.lock_to_begin()?;
    let mut record = lock.begin()?;
    let read = settings::read(&settings_path(home));
    for remark in &read.remarks {
        eprintln!("shirabe: {remark}");
    }

    let mut unread = Vec::new();
    let mut has_stray = false;
    for key in folder.keys()? {
        match folder.job(&key) {
            Ok(Some(mut job)) => {
                if job.settle() {
                    lock.write_job(&key, &job)?;
                }
                has_stray |= is_stray(&key, &job, &record);
            }
            Ok(None) => {}
            Err(_) => unread.push(key),
        }
    }
    if !unread.is_empty() {
        let damaged = unread.len();
        eprintln!("shirabe: files of jobs that cannot be read, left alone: {damaged}");
    }

    record.most = read.ceilings;
    lock.write_record(&record)?;
    if let Err(faults) = &record.most {
        return Err(Trouble::Mend(settings::list(faults)));
    }
    if has_stray {
        return Err(stray());
    }
    lock.write_alive()?;
    Ok(unread)
}

/// A job that waits, but that the record does not name as its newest, would
/// never begin. This program leaves none; an older copy put back may.
fn is_stray(key: &str, job: &Job, record: &Record) -> bool {
    !job.has_ended() && record.newest.as_deref() != Some(key)
}

fn stray() -> Trouble {
    Trouble::Mend(
        "a job waits that the record does not name as its newest; \
         forget that job, then start the service again"
            .into(),
    )
}

/// Settles the jobs whose files could not be read and were mended since,
/// whatever job is the newest by now.
fn revisit(folder: &Folder, unread: &mut Vec<String>, work: Option<&Work>) -> Result<(), Trouble> {
    let is_at_work = |key: &String| work.is_some_and(|work| work.key == *key);
    if !unread
        .iter()
        .any(|key| !is_at_work(key) && folder.job(key).is_ok())
    {
        return Ok(());
    }
    let lock = folder.lock()?;
    let record = folder.record()?;
    let mut left = Vec::new();
    for key in unread.drain(..) {
        if is_at_work(&key) {
            left.push(key);
            continue;
        }
        match folder.job(&key) {
            Ok(Some(mut job)) => {
                if job.settle() {
                    lock.write_job(&key, &job)?;
                }
                if is_stray(&key, &job, &record) {
                    return Err(stray());
                }
            }
            Ok(None) => {}
            Err(_) => left.push(key),
        }
    }
    *unread = left;
    Ok(())
}

/// Begins the newest job if it waits.
fn next(folder: &Folder, look_up: &Arc<dyn LookUp>) -> Result<Option<Work>, Trouble> {
    let Some(key) = folder.record()?.newest else {
        return Ok(None);
    };
    // One that cannot be read is left alone, here and below. One that has ended
    // may still lack its last numbers, if its file was damaged until now.
    if !matches!(folder.job(&key), Ok(Some(job)) if !(job.has_ended() && job.cost_final)) {
        return Ok(None);
    }
    let lock = folder.lock()?;
    let Ok(Some(mut job)) = folder.job(&key) else {
        return Ok(None);
    };
    if job.settle() {
        // At work, but not with this service: a damaged file was mended.
        lock.write_job(&key, &job)?;
        return Ok(None);
    }
    let (State::Waiting, Some(limits), Some(request)) =
        (job.state, job.limits.clone(), job.request.clone())
    else {
        return Ok(None);
    };
    job.state = State::Working;
    lock.write_job(&key, &job)?;
    drop(lock);
    Ok(Some(Work::begin(key, limits, request, look_up.clone())?))
}

enum News {
    Cost(Amount),
    End(Result<String, Reason>),
}

/// The one job at work.
struct Work {
    key: String,
    limits: Limits,
    began: Instant,
    cost: Amount,
    news: Receiver<News>,
    stop: Stop,
    stopped_at: Option<Instant>,
    last_written: Instant,
}

impl Work {
    fn begin(
        key: String,
        limits: Limits,
        request: String,
        look_up: Arc<dyn LookUp>,
    ) -> Result<Work, Trouble> {
        let (tell, news) = mpsc::channel();
        let stop = Stop::default();
        let its_stop = stop.clone();
        thread::Builder::new()
            .spawn(move || {
                let cost = |cost| {
                    let _ = tell.send(News::Cost(cost));
                };
                let end = look_up.look_up(&request, &cost, &its_stop);
                let _ = tell.send(News::End(end));
            })
            .map_err(|error| Trouble::Failed(format!("no look-up can be started: {error}")))?;
        let now = Instant::now();
        Ok(Work {
            key,
            limits,
            began: now,
            cost: Amount::ZERO,
            news,
            stop,
            stopped_at: None,
            last_written: now,
        })
    }

    /// Waits a moment for news and writes down what there is. True once the
    /// look-up has ended.
    fn go_on(&mut self, folder: &Folder, pace: Pace) -> Result<bool, Trouble> {
        let mut end = None;
        let mut write = self.last_written.elapsed() >= pace.pulse;
        match self.news.recv_timeout(LOOK.min(pace.pulse)) {
            Ok(News::Cost(cost)) => {
                write |= cost != self.cost;
                self.cost = cost;
            }
            Ok(News::End(result)) => end = Some(result),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Trouble::Failed("the look-up ended without a word".into()));
            }
        }
        let has_ended = end.is_some();

        let lock = folder.lock()?;
        // Read again before each write: a `cancel` or `forget` may have come.
        let is_over = match folder.job(&self.key) {
            Ok(Some(mut job)) => {
                let was = job.state;
                job.worked_seconds = self.began.elapsed().as_secs();
                job.cost = self.cost;
                self.judge(&mut job, end, pace);
                job.cost_final = has_ended;
                if write || has_ended || job.state != was {
                    lock.write_job(&self.key, &job)?;
                    self.last_written = Instant::now();
                }
                job.has_ended()
            }
            // Its file was lost or damaged: nothing can be written of this work.
            _ => true,
        };
        drop(lock);

        if is_over && !has_ended {
            self.stop.raise();
            let stopped_at = *self.stopped_at.get_or_insert_with(Instant::now);
            if stopped_at.elapsed() >= pace.grace {
                return Err(Trouble::Failed("the look-up does not stop".into()));
            }
        }
        Ok(has_ended)
    }

    /// Ends the job if it is still at work and its limits or its look-up say so.
    /// A job that was ended from outside gets no page and no reason any more.
    fn judge(&self, job: &mut Job, end: Option<Result<String, Reason>>, pace: Pace) {
        if job.state != State::Working {
            return;
        }
        let minutes = u32::try_from(self.limits.minutes).unwrap_or(u32::MAX);
        if self.cost > self.limits.cost {
            job.fail(Reason::Cost);
        } else if self.began.elapsed() >= pace.minute.saturating_mul(minutes) {
            job.fail(Reason::Time);
        } else {
            match end {
                Some(Ok(page)) => {
                    job.state = State::Done;
                    job.page = Some(page);
                }
                Some(Err(reason)) => job.fail(reason),
                None => {}
            }
        }
    }
}

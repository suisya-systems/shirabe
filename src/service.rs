//! The resident service: one job at a time, and a sign of life.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::amount::Amount;
use crate::folder::{Folder, Locked, Record, Trouble, settings_path};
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
    start(&folder, home)?;
    eprintln!("shirabe: serving");

    let mut work: Option<Work> = None;
    let mut last_pulse = Instant::now();
    loop {
        match &mut work {
            Some(at_work) => {
                if at_work.go_on(&folder, pace)? {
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
            pulse(&folder, work.as_ref())?;
            last_pulse = Instant::now();
        }
    }
}

/// A sign of life says that all is well, so everything is looked at first, as
/// at the start: a file may have been lost, damaged or mended since.
fn pulse(folder: &Folder, work: Option<&Work>) -> Result<(), Trouble> {
    let lock = folder.lock()?;
    let record = folder.record()?;
    let at_work = work.map(|work| work.key.as_str());
    if look_through(folder, &lock, &record, at_work)?.has_stray {
        return Err(stray());
    }
    lock.write_alive()
}

/// Reads the settings, settles what the last run left, and says in the record
/// what is in force. With a fault in the settings it still does the rest, so
/// that no job says it is at work while no service runs.
fn start(folder: &Folder, home: &Path) -> Result<(), Trouble> {
    let lock = folder.lock_to_begin()?;
    let mut record = lock.begin()?;
    let read = settings::read(&settings_path(home));
    for remark in &read.remarks {
        eprintln!("shirabe: {remark}");
    }

    let Found { damaged, has_stray } = look_through(folder, &lock, &record, None)?;
    if damaged > 0 {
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
    lock.write_alive()
}

struct Found {
    /// How many files of jobs cannot be read.
    damaged: usize,
    /// Whether a job waits that the record does not name as its newest. It would
    /// never begin. This program leaves none; an older copy put back may.
    has_stray: bool,
}

/// Settles every job that no look-up is at work on.
fn look_through(
    folder: &Folder,
    lock: &Locked,
    record: &Record,
    at_work: Option<&str>,
) -> Result<Found, Trouble> {
    let mut found = Found {
        damaged: 0,
        has_stray: false,
    };
    for key in folder.keys()? {
        if at_work == Some(key.as_str()) {
            continue;
        }
        match folder.job(&key) {
            Ok(Some(mut job)) => {
                if job.settle() {
                    lock.write_job(&key, &job)?;
                }
                found.has_stray |= !job.has_ended() && record.newest.as_ref() != Some(&key);
            }
            Ok(None) => {}
            Err(_) => found.damaged += 1,
        }
    }
    Ok(found)
}

fn stray() -> Trouble {
    Trouble::Mend(
        "a job waits that the record does not name as its newest; \
         forget that job, then start the service again"
            .into(),
    )
}

/// Begins the newest job if it waits.
fn next(folder: &Folder, look_up: &Arc<dyn LookUp>) -> Result<Option<Work>, Trouble> {
    let Some(key) = folder.record()?.newest else {
        return Ok(None);
    };
    // One that cannot be read is left alone, here and below.
    if !matches!(folder.job(&key), Ok(Some(job)) if !job.has_ended()) {
        return Ok(None);
    }
    let lock = folder.lock()?;
    if folder.record()?.newest.as_ref() != Some(&key) {
        return Ok(None);
    }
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

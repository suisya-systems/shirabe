//! The resident service: one job at a time, and a sign of life.

use std::mem;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::amount::Amount;
use crate::folder::{Folder, Locked, Record, Trouble, settings_path};
use crate::job::{Job, Limits, Reason, State};
use crate::lookup::{LookUp, News, Order, Purse, Reservation, Stop, Word};
use crate::settings::{self, Asking, Settings};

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
    let Some(serving) = folder.serving()? else {
        return Err(End::Taken);
    };
    // Held until the process is gone, not until this function returns: a look-up
    // may still have a request under way then, and the next service would settle
    // its job.
    mem::forget(serving);
    let settings = start(&folder, home)?;
    if let Some(remark) = look_up.remark(folder.path()) {
        eprintln!("shirabe: {remark}");
    }
    let desk = Desk {
        look_up,
        currency: settings.ceilings.currency,
        asking: Arc::new(settings.asking),
        pace,
    };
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
                work = next(&folder, &desk)?;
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

/// What every job is begun with, from the start of the service on.
struct Desk {
    look_up: Arc<dyn LookUp>,
    /// The one that the prices are in.
    currency: String,
    asking: Arc<Asking>,
    pace: Pace,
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
fn start(folder: &Folder, home: &Path) -> Result<Settings, Trouble> {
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

    record.most = match &read.settings {
        Ok(settings) => Ok(settings.ceilings.clone()),
        Err(faults) => Err(faults.clone()),
    };
    lock.write_record(&record)?;
    let settings = read
        .settings
        .map_err(|faults| Trouble::Mend(settings::list(&faults)))?;
    if has_stray {
        return Err(stray());
    }
    lock.write_alive()?;
    Ok(settings)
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
fn next(folder: &Folder, desk: &Desk) -> Result<Option<Work>, Trouble> {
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
    if limits.currency != desk.currency {
        // It waited while the setting was changed: its cost cannot be counted.
        eprintln!("shirabe: a job is not begun: its currency is not the one of the prices");
        job.fail(Reason::Error);
        job.cost_final = true;
        lock.write_job(&key, &job)?;
        return Ok(None);
    }
    job.state = State::Working;
    lock.write_job(&key, &job)?;
    drop(lock);
    Ok(Some(Work::begin(folder, desk, key, limits, request)?))
}

/// The one job at work.
struct Work {
    key: String,
    limits: Limits,
    began: Instant,
    ends: Instant,
    cost: Amount,
    /// The most that the request under way may cost.
    reserved: Option<Amount>,
    news: Receiver<News>,
    stop: Stop,
    stopped_at: Option<Instant>,
    last_written: Instant,
}

impl Work {
    fn begin(
        folder: &Folder,
        desk: &Desk,
        key: String,
        limits: Limits,
        request: String,
    ) -> Result<Work, Trouble> {
        let began = Instant::now();
        let minutes = u32::try_from(limits.minutes).unwrap_or(u32::MAX);
        let time = desk.pace.minute.saturating_mul(minutes);
        let percent = u32::try_from(desk.asking.wind_down_percent).unwrap_or(100);
        let order = Order {
            request,
            limits: limits.clone(),
            winds_down: began + time / 100 * percent,
            ends: began + time,
            asking: desk.asking.clone(),
            folder: folder.path().to_owned(),
        };
        let ends = order.ends;
        let (purse, news) = Purse::new();
        let stop = Stop::default();
        let its_stop = stop.clone();
        let look_up = desk.look_up.clone();
        thread::Builder::new()
            .spawn(move || {
                let end = look_up.look_up(&order, &purse, &its_stop);
                // The time limit goes by this moment, however long the service
                // then waits for the lock.
                purse.tell(News::End(end, Instant::now()));
            })
            .map_err(|error| Trouble::Failed(format!("no look-up can be started: {error}")))?;
        Ok(Work {
            key,
            limits,
            began,
            ends,
            cost: Amount::ZERO,
            reserved: None,
            news,
            stop,
            stopped_at: None,
            last_written: began,
        })
    }

    /// Waits a moment for news and writes down what there is. True once the
    /// look-up has ended.
    fn go_on(&mut self, folder: &Folder, pace: Pace) -> Result<bool, Trouble> {
        let first = match self.news.recv_timeout(LOOK.min(pace.pulse)) {
            Ok(news) => Some(news),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Trouble::Failed("the look-up ended without a word".into()));
            }
        };

        let lock = folder.lock()?;
        // The wait for the lock may have been long: what came meanwhile counts
        // before the time does.
        let now = Instant::now();
        let before = (self.cost, self.reserved);
        let mut reservation = None;
        let mut end = None;
        for news in first.into_iter().chain(self.news.try_iter()) {
            match news {
                News::Cost(cost) => self.cost = cost,
                News::Reserve(asked) => reservation = Some(asked),
                News::GiveBack => self.reserved = None,
                News::Settle(cost) => {
                    self.cost = self.cost.plus(cost);
                    self.reserved = None;
                }
                News::End(result, at) => end = Some((result, at)),
            }
        }
        let has_ended = end.is_some();
        if has_ended && let Some(reserved) = self.reserved.take() {
            // The request was cut off: what it really cost nobody knows.
            self.cost = self.cost.plus(reserved);
        }

        // Read again before each write: a `cancel` or `forget` may have come.
        let mut word = Word::Over;
        let is_over = match folder.job(&self.key) {
            Ok(Some(mut job)) => {
                let was = job.state;
                let until = end.as_ref().map_or(now, |(_, at)| *at);
                job.worked_seconds = until.duration_since(self.began).as_secs();
                self.judge(&mut job, end.map(|(result, _)| result), until);
                if job.state == State::Working
                    && let Some(asked) = &reservation
                {
                    word = self.reserve(asked);
                }
                job.cost = self.cost;
                job.reserved = self.reserved;
                job.cost_final = has_ended;
                if before != (self.cost, self.reserved)
                    || has_ended
                    || job.state != was
                    || self.last_written.elapsed() >= pace.pulse
                {
                    lock.write_job(&self.key, &job)?;
                    self.last_written = Instant::now();
                }
                job.has_ended()
            }
            // Its file was lost or damaged: nothing can be written of this work.
            _ => true,
        };
        drop(lock);
        if let Some(asked) = reservation {
            // Only now, when it is on disk. A look-up that is gone needs no word.
            let _ = asked.word.send(word);
        }

        if is_over && !has_ended {
            self.stop.raise();
            let stopped_at = *self.stopped_at.get_or_insert_with(Instant::now);
            if stopped_at.elapsed() >= pace.grace {
                return Err(Trouble::Failed("the look-up does not stop".into()));
            }
        }
        Ok(has_ended)
    }

    /// Reserves for a request what it may cost at most, if it can still be sent.
    fn reserve(&mut self, asked: &Reservation) -> Word {
        if Instant::now() >= asked.until {
            Word::Late
        } else if self.cost.plus(asked.amount) > self.limits.cost {
            Word::TooMuch
        } else {
            self.reserved = Some(asked.amount);
            Word::Granted
        }
    }

    /// Ends the job if it is still at work and its limits or its look-up say so.
    /// `at` is when the look-up returned, or now while it works. A job that was
    /// ended from outside gets no page and no reason any more.
    fn judge(&self, job: &mut Job, end: Option<Result<String, Reason>>, at: Instant) {
        if job.state != State::Working {
            return;
        }
        if self.cost > self.limits.cost {
            job.fail(Reason::Cost);
        } else if at >= self.ends {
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

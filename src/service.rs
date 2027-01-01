//! The resident service: one job of each kind at a time, and a sign of life.

use std::mem;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::amount::Amount;
use crate::folder::{Folder, Locked, Record, Trouble, settings_path, talk_settings_path};
use crate::job::{Job, Kind, Limits, Reason, State};
use crate::lookup::{self, LookUp, News, Order, Purse, Reservation, Short, Stop, Word};
use crate::settings::{self, Asking, Fault, Settings, TalkAsking, TalkSettings};
use crate::talk::{Met, Question, Talk, TalkOrder};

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

pub fn serve(home: &Path, look_up: Arc<dyn LookUp>, talk: Arc<dyn Talk>, pace: Pace) -> End {
    match run(home, look_up, talk, pace) {
        Ok(never) => match never {},
        Err(end) => end,
    }
}

enum Never {}

fn run(
    home: &Path,
    look_up: Arc<dyn LookUp>,
    talk: Arc<dyn Talk>,
    pace: Pace,
) -> Result<Never, End> {
    let folder = Folder::make(home)?;
    // Before anything is written, so that a second service changes nothing.
    let Some(serving) = folder.serving()? else {
        return Err(End::Taken);
    };
    // Held until the process is gone, not until this function returns: a look-up
    // may still have a request under way then, and the next service would settle
    // its job.
    mem::forget(serving);
    let (settings, talk_settings) = start(&folder, home, &*talk)?;
    if let Some(remark) = look_up.remark(folder.path()) {
        eprintln!("shirabe: {remark}");
    }
    let desk = Desk {
        look_up,
        currency: settings.ceilings.currency,
        asking: Arc::new(settings.asking),
        talk: talk_settings.map(|settings| TalkDesk {
            talk,
            currency: settings.ceilings.currency,
            month: settings.ceilings.month,
            asking: Arc::new(settings.asking),
        }),
        pace,
    };
    eprintln!("shirabe: serving");

    // A place for each kind, so that neither waits for the other.
    let mut places: [(Kind, Option<Work>); 2] = [(Kind::LookUp, None), (Kind::Talk, None)];
    let mut last_pulse = Instant::now();
    loop {
        let at_work = places.iter().filter(|(_, work)| work.is_some()).count();
        if at_work == 0 {
            thread::sleep(LOOK.min(pace.pulse));
        }
        // They wait one after the other, so with two each waits half as long.
        let wait = LOOK.min(pace.pulse) / u32::try_from(at_work.max(1)).unwrap_or(1);
        for (kind, work) in &mut places {
            match work {
                Some(at_work) => {
                    if at_work.go_on(&folder, pace, wait)? {
                        *work = None;
                    }
                }
                None => *work = next(&folder, &desk, *kind)?,
            }
        }
        if last_pulse.elapsed() >= pace.pulse {
            let at_work: Vec<_> = places
                .iter()
                .filter_map(|(_, work)| Some(work.as_ref()?.key.as_str()))
                .collect();
            pulse(&folder, &at_work)?;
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
    /// `None` while the talk is off.
    talk: Option<TalkDesk>,
    pace: Pace,
}

struct TalkDesk {
    talk: Arc<dyn Talk>,
    currency: String,
    /// The most for all questions of a month.
    month: Amount,
    asking: Arc<TalkAsking>,
}

/// A sign of life says that all is well, so everything is looked at first, as
/// at the start: a file may have been lost, damaged or mended since.
fn pulse(folder: &Folder, at_work: &[&str]) -> Result<(), Trouble> {
    let lock = folder.lock()?;
    let record = folder.record()?;
    if look_through(folder, &lock, &record, at_work)?.has_stray {
        return Err(stray());
    }
    lock.write_alive()
}

/// Reads the settings, settles what the last run left, and says in the record
/// what is in force. With a fault in the settings it still does the rest, so
/// that no job says it is at work while no service runs. A fault in the
/// settings of the talk turns the talk off and stops nothing, and so do bounds
/// that do not hold.
fn start(
    folder: &Folder,
    home: &Path,
    talk: &dyn Talk,
) -> Result<(Settings, Option<TalkSettings>), Trouble> {
    let read = settings::read(&settings_path(home));
    for remark in &read.remarks {
        eprintln!("shirabe: {remark}");
    }
    let mut read_talk = settings::read_talk(&talk_settings_path(home));
    // Before the lock, since it may take seconds and a command would wait.
    if read.settings.is_ok()
        && read_talk.settings.is_ok()
        && let Err(why) = talk.check(folder.path(), home)
    {
        read_talk.settings = Err(vec![Fault::of_bounds(why)]);
    }
    let lock = folder.lock_to_begin()?;
    let mut record = lock.begin()?;
    let how = if read_talk.is_lost {
        "the talk is off"
    } else {
        "talk.toml"
    };
    for remark in &read_talk.remarks {
        eprintln!("shirabe: {how}: {remark}");
    }
    if let Err(faults) = &read_talk.settings
        && !read_talk.is_lost
    {
        eprintln!("shirabe: the talk is off: {}", settings::named(faults));
    }

    let Found { damaged, has_stray } = look_through(folder, &lock, &record, &[])?;
    if damaged > 0 {
        eprintln!("shirabe: files of jobs that cannot be read, left alone: {damaged}");
    }

    record.most = match &read.settings {
        Ok(settings) => Ok(settings.ceilings.clone()),
        Err(faults) => Err(faults.clone()),
    };
    record.talk = Some(match &read_talk.settings {
        Ok(settings) => Ok(settings.ceilings.clone()),
        Err(faults) => Err(faults.clone()),
    });
    lock.write_record(&record)?;
    let settings = read
        .settings
        .map_err(|faults| Trouble::Mend(settings::list(&faults)))?;
    if has_stray {
        return Err(stray());
    }
    lock.write_alive()?;
    Ok((settings, read_talk.settings.ok()))
}

struct Found {
    /// How many files of jobs cannot be read.
    damaged: usize,
    /// Whether a job waits that the record does not name as its newest. It would
    /// never begin. This program leaves none; an older copy put back may.
    has_stray: bool,
}

/// Settles every job but those at work.
fn look_through(
    folder: &Folder,
    lock: &Locked,
    record: &Record,
    at_work: &[&str],
) -> Result<Found, Trouble> {
    let mut found = Found {
        damaged: 0,
        has_stray: false,
    };
    for key in folder.keys()? {
        if at_work.contains(&key.as_str()) {
            continue;
        }
        match folder.job(&key) {
            Ok(Some(mut job)) => {
                if job.settle() {
                    lock.write_job(&key, &job)?;
                }
                found.has_stray |= !job.has_ended() && record.newest(job.kind) != Some(&key);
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

/// Begins the newest job of this kind if it waits.
fn next(folder: &Folder, desk: &Desk, kind: Kind) -> Result<Option<Work>, Trouble> {
    let Some(key) = folder.record()?.newest(kind).cloned() else {
        return Ok(None);
    };
    // One that cannot be read is left alone, here and below, and so is one of
    // the other kind, which has its own place.
    if !matches!(folder.job(&key), Ok(Some(job)) if job.kind == kind && !job.has_ended()) {
        return Ok(None);
    }
    let lock = folder.lock()?;
    if folder.record()?.newest(kind) != Some(&key) {
        return Ok(None);
    }
    let Ok(Some(mut job)) = folder.job(&key) else {
        return Ok(None);
    };
    if job.kind != kind {
        return Ok(None);
    }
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
    // It may have waited while the settings were changed.
    let task = match kind {
        Kind::LookUp if limits.currency != desk.currency => Err(OTHER_CURRENCY),
        Kind::LookUp => Ok(Task::LookUp(desk.look_up.clone(), desk.asking.clone())),
        Kind::Talk => match (&desk.talk, Question::parse(&request)) {
            (None, _) => Err("the talk is off"),
            (Some(talk), _) if limits.currency != talk.currency => Err(OTHER_CURRENCY),
            (Some(_), None) => Err("its question has another form"),
            (Some(talk), Some(question)) => {
                let task = Task::Talk(talk.talk.clone(), talk.asking.clone(), Box::new(question));
                Ok(task)
            }
        },
    };
    let task = match task {
        Ok(task) => task,
        Err(why) => {
            eprintln!("shirabe: a job is not begun: {why}");
            job.fail(Reason::Error);
            job.cost_final = true;
            lock.write_job(&key, &job)?;
            return Ok(None);
        }
    };
    let month = desk
        .talk
        .as_ref()
        .filter(|_| kind == Kind::Talk)
        .map(|talk| Month {
            name: month_now(),
            currency: talk.currency.clone(),
            most: talk.month,
        });
    if let Some(month) = &month {
        job.month = Some(month.name.clone());
        job.month_currency = Some(month.currency.clone());
    }
    job.state = State::Working;
    lock.write_job(&key, &job)?;
    drop(lock);
    let work = Work::begin(folder, desk.pace, key, limits, month, task, request)?;
    Ok(Some(work))
}

/// Its cost cannot be counted.
const OTHER_CURRENCY: &str = "its currency is not the one of the prices";

/// Who does a job, and what for.
enum Task {
    LookUp(Arc<dyn LookUp>, Arc<Asking>),
    Talk(Arc<dyn Talk>, Arc<TalkAsking>, Box<Question>),
}

/// The month that a talk question counts in, from its beginning to its end.
struct Month {
    /// Year and month in UTC, as in `2027-01`.
    name: String,
    currency: String,
    most: Amount,
}

impl Month {
    /// What all other questions of the month have cost or may still cost. It is
    /// added up from their files each time, so it is never at odds with them. A
    /// file that cannot be read does not count.
    fn used_by_others(&self, folder: &Folder, key: &str) -> Result<Amount, Trouble> {
        let mut used = Amount::ZERO;
        for other in folder.keys()?.iter().filter(|other| *other != key) {
            if let Ok(Some(job)) = folder.job(other)
                && job.kind == Kind::Talk
                && job.month.as_ref() == Some(&self.name)
                && job.month_currency.as_ref() == Some(&self.currency)
            {
                used = used.plus(job.cost).plus(job.reserved.unwrap_or_default());
            }
        }
        Ok(used)
    }
}

fn month_now() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut days = now.map_or(0, |now| now.as_secs()) / (24 * 60 * 60);
    let mut year = 1970;
    let is_leap = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    loop {
        let has = if is_leap(year) { 366 } else { 365 };
        if days < has {
            break;
        }
        days -= has;
        year += 1;
    }
    let february = if is_leap(year) { 29 } else { 28 };
    let mut month = 1;
    for has in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if days < has {
            break;
        }
        days -= has;
        month += 1;
    }
    format!("{year:04}-{month:02}")
}

/// A job at work.
struct Work {
    key: String,
    /// Of a talk question alone.
    month: Option<Month>,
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
        pace: Pace,
        key: String,
        limits: Limits,
        month: Option<Month>,
        task: Task,
        request: String,
    ) -> Result<Work, Trouble> {
        let began = Instant::now();
        let minutes = u32::try_from(limits.minutes).unwrap_or(u32::MAX);
        let time = pace.minute.saturating_mul(minutes);
        let ends = began + time;
        let percent = match &task {
            Task::LookUp(_, asking) => asking.wind_down_percent,
            Task::Talk(_, asking, _) => asking.wind_down_percent,
        };
        let winds_down = began + time / 100 * u32::try_from(percent).unwrap_or(100);
        let its_limits = limits.clone();
        let its_folder = folder.path().to_owned();
        let (purse, news) = Purse::new();
        let stop = Stop::default();
        let its_stop = stop.clone();
        let run = move |purse: &Purse| match task {
            Task::LookUp(look_up, asking) => {
                let order = Order {
                    request,
                    limits: its_limits,
                    winds_down,
                    ends,
                    asking,
                    folder: its_folder,
                };
                let page = look_up.look_up(&order, purse, &its_stop);
                page.map(lookup::Found::Page)
            }
            // The place for a process of its own.
            Task::Talk(talk, asking, question) => {
                let order = TalkOrder {
                    question: *question,
                    characters: its_limits.characters.unwrap_or(0),
                    winds_down,
                    ends,
                    asking,
                    folder: its_folder,
                };
                let reply = talk.answer(&order, purse, &its_stop);
                reply.map(lookup::Found::Reply)
            }
        };
        thread::Builder::new()
            .spawn(move || {
                let end = run(&purse);
                // The time limit goes by this moment, however long the service
                // then waits for the lock.
                purse.tell(News::End(end, Instant::now()));
            })
            .map_err(|error| Trouble::Failed(format!("no job can be started: {error}")))?;
        Ok(Work {
            key,
            month,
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
    /// look-up or the talk has ended.
    fn go_on(&mut self, folder: &Folder, pace: Pace, wait: Duration) -> Result<bool, Trouble> {
        let first = match self.news.recv_timeout(wait) {
            Ok(news) => Some(news),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Trouble::Failed("a job ended without a word".into()));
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

        // What is left of the month is asked only where something hangs on it.
        // This job's own part is added from here: its file may be a step behind.
        let month_used = match &self.month {
            Some(month) if reservation.is_some() || has_ended => {
                month.used_by_others(folder, &self.key)?.plus(self.cost)
            }
            _ => Amount::ZERO,
        };

        // Read again before each write: a `cancel` or `forget` may have come.
        let mut word = Word::Over;
        let is_over = match folder.job(&self.key) {
            Ok(Some(mut job)) => {
                let was = job.state;
                let until = end.as_ref().map_or(now, |(_, at)| *at);
                job.worked_seconds = until.duration_since(self.began).as_secs();
                self.judge(&mut job, end.map(|(result, _)| result), until, month_used);
                if job.state == State::Working
                    && let Some(asked) = &reservation
                {
                    word = self.reserve(asked, month_used);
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
            // Only now, when it is on disk. A job that is gone needs no word.
            let _ = asked.word.send(word);
        }

        if is_over && !has_ended {
            self.stop.raise();
            let stopped_at = *self.stopped_at.get_or_insert_with(Instant::now);
            if stopped_at.elapsed() >= pace.grace {
                return Err(Trouble::Failed("a job does not stop".into()));
            }
        }
        Ok(has_ended)
    }

    /// Reserves for a request what it may cost at most, if it can still be sent.
    fn reserve(&mut self, asked: &Reservation, month_used: Amount) -> Word {
        let month = self.month.as_ref();
        let short = Short {
            cost: self.cost.plus(asked.amount) > self.limits.cost,
            month: month.is_some_and(|month| month_used.plus(asked.amount) > month.most),
        };
        if Instant::now() >= asked.until {
            Word::Late
        } else if short.cost || short.month {
            Word::TooMuch(short)
        } else {
            self.reserved = Some(asked.amount);
            Word::Granted
        }
    }

    /// Ends the job if it is still at work and its limits or its end say so.
    /// `at` is when it returned, or now while it works. A job that was ended
    /// from outside gets no page and no reason any more.
    fn judge(
        &self,
        job: &mut Job,
        end: Option<Result<lookup::Found, Reason>>,
        at: Instant,
        month_used: Amount,
    ) {
        if job.state != State::Working {
            return;
        }
        // A talk question is only not sent above its limits: an answer that has
        // passed one is handed on and says so.
        if self.month.is_none() && self.cost > self.limits.cost {
            job.fail(Reason::Cost);
        } else if at >= self.ends {
            job.fail(Reason::Time);
        } else {
            match end {
                Some(Ok(lookup::Found::Page(page))) => {
                    job.state = State::Done;
                    job.page = Some(page);
                }
                Some(Ok(lookup::Found::Reply(mut reply))) => {
                    if self.cost >= self.limits.cost {
                        reply.met.insert(Met::Cost);
                    }
                    if self.month.as_ref().is_some_and(|it| month_used >= it.most) {
                        reply.met.insert(Met::Month);
                    }
                    job.state = State::Done;
                    job.reply = Some(reply);
                }
                Some(Err(reason)) => job.fail(reason),
                None => {}
            }
        }
    }
}

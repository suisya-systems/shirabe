//! What the service and a look-up need of each other.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::amount::Amount;
use crate::job::{Limits, Reason};
use crate::settings::Asking;
use crate::talk::Reply;

pub trait LookUp: Send + Sync + 'static {
    /// Looks into one request and returns the page, or why there is none. What
    /// it costs goes through `purse`. Once `stop` is raised the look-up returns
    /// as soon as it can.
    fn look_up(&self, order: &Order, purse: &Purse, stop: &Stop) -> Result<String, Reason>;

    /// What the person should know when the service starts.
    fn remark(&self, _folder: &Path) -> Option<String> {
        None
    }
}

/// One job, as its look-up gets it.
pub struct Order {
    pub(crate) request: String,
    pub(crate) limits: Limits,
    /// From here on nothing more is searched.
    pub(crate) winds_down: Instant,
    pub(crate) ends: Instant,
    pub(crate) asking: Arc<Asking>,
    /// The folder that holds the key.
    pub(crate) folder: PathBuf,
}

pub(crate) enum News {
    /// The whole cost so far.
    Cost(Amount),
    Reserve(Reservation),
    /// The request was not sent after all.
    GiveBack,
    /// What the request really cost.
    Settle(Amount),
    End(Result<Found, Reason>, Instant),
}

/// What a job brought.
pub(crate) enum Found {
    Page(String),
    Reply(Reply),
}

pub(crate) struct Reservation {
    pub amount: Amount,
    /// The request may not be sent from this moment on.
    pub until: Instant,
    pub word: Sender<Word>,
}

/// The service's answer to a reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Word {
    /// It is on disk: the request may be sent.
    Granted,
    Late,
    /// It does not fit in what is left.
    TooMuch(Short),
    /// The job has ended.
    Over,
}

/// Of what there is too little left: at least one of the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Short {
    /// The job's own cost.
    pub cost: bool,
    /// The month's amount for the talk.
    pub month: bool,
}

/// How a look-up tells the service what it costs.
pub struct Purse(Sender<News>);

impl Purse {
    pub(crate) fn new() -> (Purse, Receiver<News>) {
        let (tell, news) = mpsc::channel();
        (Purse(tell), news)
    }

    /// Without the service there is nobody to tell, and nothing goes on.
    pub(crate) fn tell(&self, news: News) {
        let _ = self.0.send(news);
    }

    /// For a look-up that makes no reservations.
    pub fn cost_so_far(&self, cost: Amount) {
        self.tell(News::Cost(cost));
    }

    /// Waits until the reservation is on disk, or is refused.
    pub(crate) fn reserve(&self, amount: Amount, until: Instant) -> Word {
        let (word, answer) = mpsc::channel();
        self.tell(News::Reserve(Reservation {
            amount,
            until,
            word,
        }));
        answer.recv().unwrap_or(Word::Over)
    }
}

/// A signal that is raised once and stays raised.
#[derive(Clone, Default)]
pub struct Stop(Arc<(Mutex<Signal>, Condvar)>);

#[derive(Default)]
struct Signal {
    raised: bool,
    hook: Option<Box<dyn FnOnce() + Send>>,
}

impl Stop {
    pub fn raise(&self) {
        let (signal, changed) = &*self.0;
        let hook = {
            let mut signal = signal.lock().unwrap_or_else(PoisonError::into_inner);
            signal.raised = true;
            signal.hook.take()
        };
        changed.notify_all();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Runs `hook` once the signal is raised; at once if it is already.
    pub(crate) fn on_raise(&self, hook: impl FnOnce() + Send + 'static) {
        {
            let mut signal = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
            if !signal.raised {
                signal.hook = Some(Box::new(hook));
                return;
            }
        }
        hook();
    }

    /// Waits until the signal is raised or the time is over, and says whether
    /// it is raised.
    pub fn wait(&self, time: Duration) -> bool {
        let (signal, changed) = &*self.0;
        let signal = signal.lock().unwrap_or_else(PoisonError::into_inner);
        let (signal, _) = changed
            .wait_timeout_while(signal, time, |signal| !signal.raised)
            .unwrap_or_else(PoisonError::into_inner);
        signal.raised
    }
}

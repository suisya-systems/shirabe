//! What the service needs of a look-up.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use crate::amount::Amount;
use crate::job::Reason;

pub trait LookUp: Send + Sync + 'static {
    /// Looks into one request and returns the page, or why there is none.
    /// `cost` takes what the job has cost so far, each time that is known anew.
    /// Once `stop` is raised the look-up returns as soon as it can.
    fn look_up(&self, request: &str, cost: &dyn Fn(Amount), stop: &Stop) -> Result<String, Reason>;
}

/// A signal that is raised once and stays raised.
#[derive(Clone, Default)]
pub struct Stop(Arc<(Mutex<bool>, Condvar)>);

impl Stop {
    pub fn raise(&self) {
        let (raised, changed) = &*self.0;
        *raised.lock().unwrap_or_else(PoisonError::into_inner) = true;
        changed.notify_all();
    }

    /// Waits until the signal is raised or the time is over, and says whether
    /// it is raised.
    pub fn wait(&self, time: Duration) -> bool {
        let (raised, changed) = &*self.0;
        let raised = raised.lock().unwrap_or_else(PoisonError::into_inner);
        let (raised, _) = changed
            .wait_timeout_while(raised, time, |raised| !*raised)
            .unwrap_or_else(PoisonError::into_inner);
        *raised
    }
}

/// The shipped program's look-up until there is a real one: every job fails.
pub struct NoLookUp;

impl LookUp for NoLookUp {
    fn look_up(&self, _: &str, _: &dyn Fn(Amount), _: &Stop) -> Result<String, Reason> {
        Err(Reason::Error)
    }
}

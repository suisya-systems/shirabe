//! One job, as its file holds it, and what a caller sees of it.

use serde::{Deserialize, Serialize};

use crate::amount::Amount;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Waiting,
    Working,
    Question,
    Done,
    Failed,
    Cancelled,
    Forgotten,
    /// Of a key that is not in the record. Never in a file.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Time,
    Cost,
    ProviderLimit,
    Interrupted,
    NoAnswer,
    Error,
}

/// The limits an `ask` gives a job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub minutes: u64,
    pub cost: Amount,
    pub currency: String,
    pub wait_hours: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub state: State,
    pub taken: bool,
    pub answered: Option<String>,
    pub worked_seconds: u64,
    /// Settled cost alone.
    pub cost: Amount,
    pub cost_final: bool,
    /// The most that the request under way may cost. In no answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reserved: Option<Amount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

impl Job {
    pub fn asked(limits: Limits, request: String) -> Job {
        Job {
            state: State::Waiting,
            taken: true,
            answered: None,
            worked_seconds: 0,
            cost: Amount::ZERO,
            cost_final: false,
            reserved: None,
            limits: Some(limits),
            request: Some(request),
            page: None,
            reason: None,
        }
    }

    /// A key closed before any job came with it.
    pub fn closed(state: State) -> Job {
        Job {
            state,
            taken: false,
            answered: None,
            worked_seconds: 0,
            cost: Amount::ZERO,
            cost_final: true,
            reserved: None,
            limits: None,
            request: None,
            page: None,
            reason: None,
        }
    }

    pub fn has_ended(&self) -> bool {
        match self.state {
            State::Waiting | State::Working | State::Question => false,
            State::Done | State::Failed | State::Cancelled | State::Forgotten | State::None => true,
        }
    }

    /// Whether the file holds what its state needs. One that does not counts as
    /// unreadable.
    pub fn is_whole(&self) -> bool {
        match self.state {
            State::Waiting | State::Working | State::Question => {
                self.taken && self.limits.is_some() && self.request.is_some()
            }
            State::Done => self.page.is_some(),
            State::Failed => self.reason.is_some(),
            State::Cancelled | State::Forgotten => true,
            State::None => false,
        }
    }

    pub fn is_same_ask(&self, limits: &Limits, request: &str) -> bool {
        self.limits.as_ref() == Some(limits) && self.request.as_deref() == Some(request)
    }

    pub fn fail(&mut self, reason: Reason) {
        self.state = State::Failed;
        self.reason = Some(reason);
    }

    pub fn cancel(&mut self) {
        if !self.has_ended() {
            self.end_from_outside(State::Cancelled);
        }
    }

    pub fn forget(&mut self) {
        if self.has_ended() {
            self.state = State::Forgotten;
        } else {
            self.end_from_outside(State::Forgotten);
        }
        self.limits = None;
        self.request = None;
        self.page = None;
        self.reason = None;
    }

    /// The numbers of a job at work are the last ones only once the service
    /// has stopped the work.
    fn end_from_outside(&mut self, state: State) {
        self.cost_final = self.state == State::Waiting;
        self.state = state;
    }

    /// For a job that no look-up is at work on. True when it changed. What a
    /// request that was cut off really cost nobody knows: its reservation counts.
    pub fn settle(&mut self) -> bool {
        if self.state == State::Working {
            self.fail(Reason::Interrupted);
        } else if !self.has_ended() || self.cost_final {
            return false;
        }
        if let Some(reserved) = self.reserved.take() {
            self.cost = self.cost.plus(reserved);
        }
        self.cost_final = true;
        true
    }
}

/// `job` in an answer.
#[derive(Serialize)]
pub struct View {
    state: State,
    taken: bool,
    answered: Option<String>,
    worked_seconds: u64,
    cost: Amount,
    cost_final: bool,
    runner_seen_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Reason>,
}

impl View {
    pub fn new(job: Option<Job>, runner_seen_at: Option<u64>) -> View {
        let job = job.unwrap_or(Job {
            cost_final: false,
            ..Job::closed(State::None)
        });
        View {
            state: job.state,
            taken: job.taken,
            answered: job.answered,
            worked_seconds: job.worked_seconds,
            cost: job.cost,
            cost_final: job.cost_final,
            runner_seen_at,
            page: job.page,
            reason: job.reason,
        }
    }
}

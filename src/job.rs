//! One job, as its file holds it, and what a caller sees of it.

use serde::{Deserialize, Serialize};

use crate::amount::Amount;
use crate::talk::Reply;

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
    /// The model asked for a tool that it was not offered.
    Tool,
    /// The month's amount for the talk.
    Month,
}

/// What a job is. Each kind has a place of its own, so one of each may be at
/// work. A look-up is not named in its file nor in an answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    LookUp,
    Talk,
}

impl Kind {
    fn is_look_up(&self) -> bool {
        *self == Kind::LookUp
    }
}

/// The limits an `ask` gives a job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub minutes: u64,
    pub cost: Amount,
    pub currency: String,
    /// Of a look-up alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_hours: Option<u64>,
    /// Of a talk question alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub characters: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    #[serde(default, skip_serializing_if = "Kind::is_look_up")]
    pub kind: Kind,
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
    /// The month that the cost of a talk question counts in, and its currency.
    /// They are there once it was begun, and they stay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub month: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub month_currency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// In place of a page, for a talk question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<Reply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

impl Job {
    pub fn asked(kind: Kind, limits: Limits, request: String) -> Job {
        Job {
            kind,
            state: State::Waiting,
            taken: true,
            answered: None,
            worked_seconds: 0,
            cost: Amount::ZERO,
            cost_final: false,
            reserved: None,
            month: None,
            month_currency: None,
            limits: Some(limits),
            request: Some(request),
            page: None,
            reply: None,
            reason: None,
        }
    }

    /// A key closed before any job came with it.
    pub fn closed(state: State) -> Job {
        Job {
            kind: Kind::LookUp,
            state,
            taken: false,
            answered: None,
            worked_seconds: 0,
            cost: Amount::ZERO,
            cost_final: true,
            reserved: None,
            month: None,
            month_currency: None,
            limits: None,
            request: None,
            page: None,
            reply: None,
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
                let has_limits = self.limits.as_ref().is_some_and(|limits| match self.kind {
                    Kind::LookUp => limits.wait_hours.is_some(),
                    Kind::Talk => limits.characters.is_some(),
                });
                self.taken && has_limits && self.request.is_some()
            }
            State::Done => match self.kind {
                Kind::LookUp => self.page.is_some(),
                Kind::Talk => self.reply.is_some(),
            },
            State::Failed => self.reason.is_some(),
            State::Cancelled | State::Forgotten => true,
            State::None => false,
        }
    }

    pub fn is_same_ask(&self, kind: Kind, limits: &Limits, request: &str) -> bool {
        self.kind == kind
            && self.limits.as_ref() == Some(limits)
            && self.request.as_deref() == Some(request)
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
        self.reply = None;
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
    #[serde(skip_serializing_if = "Kind::is_look_up")]
    kind: Kind,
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
    reply: Option<Reply>,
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
            kind: job.kind,
            state: job.state,
            taken: job.taken,
            answered: job.answered,
            worked_seconds: job.worked_seconds,
            cost: job.cost,
            cost_final: job.cost_final,
            runner_seen_at,
            page: job.page,
            reply: job.reply,
            reason: job.reason,
        }
    }
}

//! The way to the provider. This is the only code that uses the network.

use std::io::{self, Read};
use std::time::{Duration, Instant};

use ureq::http::HeaderValue;
use ureq::{Agent, SendBody};

use crate::key::Key;
use crate::lookup::Stop;

/// The one address that the real key goes to.
const PROVIDER: &str = "https://api.anthropic.com/v1/messages";
const VERSION: &str = "2026-10-21";
/// For finding the name and for connecting, neither of which can be interrupted.
const CONNECT: Duration = Duration::from_secs(10);

/// Where requests go.
pub trait Line: Send + Sync + 'static {
    /// For one job. A raised `stop` ends the request under way.
    fn open(&self, stop: &Stop) -> Box<dyn Connection>;
}

pub trait Connection {
    /// Sends one request, which ends at `ends` at the latest.
    fn send(&self, body: &str, key: &Key, ends: Instant) -> Sent;
}

pub enum Sent {
    /// Not a byte of its body left this machine. The headers may have, but they
    /// ask the model nothing, so nothing can be billed.
    Not,
    /// Its body left, or a part of it, and no answer began.
    Broken,
    Answered {
        status: u16,
        body: Box<dyn Read>,
    },
}

pub struct Http {
    address: String,
    is_provider: bool,
}

impl Http {
    pub(crate) fn provider() -> Http {
        Http {
            address: PROVIDER.into(),
            is_provider: true,
        }
    }

    /// For `shirabe-stand-in` alone: a listener of the tests on this machine.
    pub fn local(port: u16) -> Http {
        Http {
            address: format!("http://127.0.0.1:{port}/v1/messages"),
            is_provider: false,
        }
    }
}

impl Line for Http {
    fn open(&self, stop: &Stop) -> Box<dyn Connection> {
        let agent: Agent = Agent::config_builder()
            .https_only(self.is_provider)
            // By default it would take one from the environment.
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_resolve(Some(CONNECT))
            .timeout_connect(Some(CONNECT))
            .user_agent("shirabe")
            .build()
            .into();
        let to_stop = agent.clone();
        stop.on_raise(move || to_stop.shutdown());
        Box::new(Open {
            agent,
            address: self.address.clone(),
        })
    }
}

struct Open {
    agent: Agent,
    address: String,
}

impl Connection for Open {
    fn send(&self, body: &str, key: &Key, ends: Instant) -> Sent {
        let left = ends.saturating_duration_since(Instant::now());
        let Ok(mut key) = HeaderValue::from_str(key.text()) else {
            return Sent::Not;
        };
        if left.is_zero() {
            return Sent::Not;
        }
        key.set_sensitive(true);
        let mut told = Told {
            rest: body.as_bytes(),
            has_begun: false,
        };
        let answer = self
            .agent
            .post(&self.address)
            .header("content-type", "application/json")
            .header("content-length", body.len())
            .header("anthropic-version", VERSION)
            .header("x-api-key", key)
            .config()
            .timeout_global(Some(left))
            .build()
            .send(SendBody::from_reader(&mut told));
        match answer {
            Ok(answer) => Sent::Answered {
                status: answer.status().as_u16(),
                body: Box::new(answer.into_body().into_reader()),
            },
            // The error is not told: it could name what is in the request.
            Err(_) if told.has_begun => Sent::Broken,
            Err(_) => Sent::Not,
        }
    }
}

/// The body of a request. It is read only once there is a connection and the
/// headers have gone out over it.
struct Told<'a> {
    rest: &'a [u8],
    has_begun: bool,
}

impl Read for Told<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.has_begun = true;
        self.rest.read(buffer)
    }
}

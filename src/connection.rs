//! The way to the provider. This is the only code that uses the network.

use std::io::{self, Read};
use std::time::{Duration, Instant};

use ureq::config::Config;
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

fn config(is_provider: bool) -> Config {
    Agent::config_builder()
        .https_only(is_provider)
        // By default it would take one from the environment.
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_resolve(Some(CONNECT))
        .timeout_connect(Some(CONNECT))
        .user_agent("shirabe")
        .build()
}

impl Line for Http {
    fn open(&self, stop: &Stop) -> Box<dyn Connection> {
        let agent: Agent = config(self.is_provider).into();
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

/// Faults that no listener brings about reliably. They are put in the place of
/// the network, so nothing is sent here.
#[cfg(test)]
mod tests {
    use ureq::unversioned::resolver::DefaultResolver;
    use ureq::unversioned::transport::{
        Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
    };
    use ureq::{Error, Timeout};

    use super::*;

    const BODY: &str = "the body of the request";

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Fault {
        ConnectRefused,
        ConnectTimeout,
        Headers,
        Body,
        Answer,
    }

    #[derive(Debug)]
    struct Faulty(Fault);

    impl Connector for Faulty {
        type Out = Wire;

        fn connect(&self, _: &ConnectionDetails, _: Option<()>) -> Result<Option<Wire>, Error> {
            match self.0 {
                Fault::ConnectRefused => {
                    Err(io::Error::from(io::ErrorKind::ConnectionRefused).into())
                }
                Fault::ConnectTimeout => Err(Error::Timeout(Timeout::Connect)),
                fault => Ok(Some(Wire {
                    fault,
                    buffers: LazyBuffers::new(4096, 4096),
                })),
            }
        }
    }

    #[derive(Debug)]
    struct Wire {
        fault: Fault,
        buffers: LazyBuffers,
    }

    impl Transport for Wire {
        fn buffers(&mut self) -> &mut dyn Buffers {
            &mut self.buffers
        }

        fn transmit_output(&mut self, amount: usize, _: NextTimeout) -> Result<(), Error> {
            let sent = &self.buffers.output()[..amount];
            let is_body = sent.windows(BODY.len()).any(|part| part == BODY.as_bytes());
            let fails = match self.fault {
                Fault::Headers => !is_body,
                Fault::Body => is_body,
                _ => false,
            };
            if fails {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
            }
            Ok(())
        }

        fn await_input(&mut self, _: NextTimeout) -> Result<bool, Error> {
            Err(io::Error::from(io::ErrorKind::ConnectionReset).into())
        }

        fn is_open(&mut self) -> bool {
            true
        }
    }

    #[test]
    fn a_request_counts_as_sent_from_the_first_byte_of_its_body_on() {
        for (fault, is_sent) in [
            (Fault::ConnectRefused, false),
            (Fault::ConnectTimeout, false),
            (Fault::Headers, false),
            (Fault::Body, true),
            (Fault::Answer, true),
        ] {
            let open = Open {
                agent: Agent::with_parts(config(false), Faulty(fault), DefaultResolver::default()),
                address: "http://127.0.0.1:1/v1/messages".into(),
            };
            let key = Key::from_line(b"no-key").unwrap();
            let ends = Instant::now() + Duration::from_secs(60);
            match open.send(BODY, &key, ends) {
                Sent::Not => assert!(!is_sent, "{fault:?}"),
                Sent::Broken => assert!(is_sent, "{fault:?}"),
                Sent::Answered { .. } => panic!("{fault:?}: an answer from nowhere"),
            }
        }
    }
}

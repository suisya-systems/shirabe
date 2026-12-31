//! The HTTP client of the look-up. The test is the provider, on a port of
//! 127.0.0.1, so every case here needs one. No real key and no other address is
//! ever used.

mod common;

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use common::provider::{RATES, Used, WRONG_PAGE, answer, money, refusals, text};
use common::{Ask, Desk, Home, K1, K2, REQUEST, WATCHDOG, ask, programs};
use serde_json::Value;

const LITTLE: Used = Used(100, 20, 30, 40, 0);

struct Provider(TcpListener);

/// A request that has come, whose connection waits for the answer.
struct Request {
    line: String,
    /// Names in small letters.
    headers: Vec<(String, String)>,
    body: String,
    stream: TcpStream,
}

impl Provider {
    fn new() -> Provider {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        Provider(listener)
    }

    fn port(&self) -> u16 {
        self.0.local_addr().unwrap().port()
    }

    fn has_a_connection(&self) -> bool {
        match self.0.accept() {
            Ok(_) => true,
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(error) => panic!("{error}"),
        }
    }

    /// The next request, or a failure once the job has ended without one.
    #[track_caller]
    fn request(&self, home: &Home, desk: &Desk, key: &str) -> Request {
        let begin = Instant::now();
        loop {
            // Looked at first: what the job had sent by then is waiting here.
            let job = home.show(desk, key).job();
            match self.0.accept() {
                Ok((stream, _)) => return Request::read(stream),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => panic!("{error}"),
            }
            assert!(
                matches!(job["state"].as_str(), Some("waiting" | "working")),
                "the provider got no request: {job}"
            );
            assert!(begin.elapsed() < WATCHDOG, "no request comes");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Request {
    fn read(stream: TcpStream) -> Request {
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(WATCHDOG)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut next = || {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            line.trim_end().to_owned()
        };
        let line = next();
        let headers: Vec<(String, String)> = std::iter::from_fn(|| {
            let line = next();
            let (name, value) = line.split_once(':')?;
            Some((name.to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect();
        let length = headers.iter().find(|(name, _)| name == "content-length");
        let length = length.expect("no length").1.parse().unwrap();
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        Request {
            line,
            headers,
            body: String::from_utf8(body).unwrap(),
            stream,
        }
    }

    fn header(&self, name: &str) -> Vec<&str> {
        let of_name = self.headers.iter().filter(|(it, _)| it == name);
        of_name.map(|(_, value)| value.as_str()).collect()
    }

    #[track_caller]
    fn assert_is_the_question(&self) {
        assert_eq!(self.line, "POST /v1/messages HTTP/1.1");
        let body: Value = serde_json::from_str(&self.body).unwrap();
        assert_eq!(body["messages"][0]["content"][0]["text"], REQUEST);
    }

    fn answer(mut self, status: &str, more: &str, body: &str) {
        let length = body.len();
        let head = format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\n{more}\r\n");
        self.stream.write_all(head.as_bytes()).unwrap();
        self.stream.write_all(body.as_bytes()).unwrap();
    }

    fn answer_with_a_page(self) {
        let body = answer("end_turn", &[text("A tower.")], LITTLE);
        self.answer("200 OK", "content-type: text/event-stream\r\n", &body);
    }

    /// Waits for the other side to close, and says when it did.
    #[track_caller]
    fn wait_until_closed(&mut self) -> Instant {
        match self.stream.read(&mut [0]) {
            Ok(0) => {}
            Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
            other => panic!("it is not closed: {other:?}"),
        }
        Instant::now()
    }
}

/// A home whose look-up asks this provider.
fn home(provider: &Provider) -> Home {
    let home = Home::new(programs());
    home.steer("page", WRONG_PAGE);
    home.steer("port", &provider.port().to_string());
    home
}

#[track_caller]
fn assert_done(job: &Value) {
    assert_eq!(job["state"], "done", "{job}");
    assert!(job["page"].as_str().unwrap().starts_with("A tower."));
    assert_eq!(job["cost"], money(RATES.cost(LITTLE)));
}

/// What the job's file holds as reserved while its request is under way.
fn reserved(home: &Home) -> String {
    let reserved = home.job_on_disk(K1)["reserved"].clone();
    reserved.as_str().expect("nothing is reserved").to_owned()
}

#[test]
fn the_request_goes_out_as_the_provider_wants_it() {
    let provider = Provider::new();
    let home = home(&provider);
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let request = provider.request(&home, &desk, K1);
    request.assert_is_the_question();
    for (name, value) in [
        ("x-api-key", "stand-in-key"),
        ("anthropic-version", "2026-10-21"),
        ("content-type", "application/json"),
    ] {
        assert_eq!(request.header(name), [value], "{name}");
    }
    assert_eq!(request.header("host").len(), 1);
    let with_key = request
        .headers
        .iter()
        .filter(|(_, value)| value.contains("stand-in-key"));
    assert_eq!(with_key.count(), 1);
    assert!(!request.body.contains("stand-in-key"));
    request.answer_with_a_page();
    assert_done(&home.wait_for_end(&desk, K1));
    assert!(!service.log().contains("stand-in-key"));
}

#[test]
fn cancel_closes_the_connection() {
    let provider = Provider::new();
    let home = home(&provider);
    let _service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let mut request = provider.request(&home, &desk, K1);
    request.assert_is_the_question();
    let reserved = reserved(&home);
    assert_eq!(home.cancel(&desk, K1).job()["state"], "cancelled");
    // The answer is still held back.
    request.wait_until_closed();
    let job = home.wait_for_end(&desk, K1);
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["cost"], reserved);

    // Only that job's connections are closed for good.
    home.ask(&desk, ask(K2), REQUEST).job();
    let request = provider.request(&home, &desk, K2);
    request.answer_with_a_page();
    assert_done(&home.wait_for_end(&desk, K2));
}

#[test]
fn the_time_limit_closes_the_connection() {
    for is_locked in [false, true] {
        let provider = Provider::new();
        let home = home(&provider);
        home.steer("minute-ms", "1500");
        let _service = home.serve();
        let desk = home.desk();
        let short = Ask {
            minutes: "2",
            ..ask(K1)
        };
        home.ask(&desk, short, REQUEST).job();
        let mut request = provider.request(&home, &desk, K1);
        request.assert_is_the_question();
        let reserved = reserved(&home);
        // The service can do nothing then, and the request ends all the same.
        let lock = is_locked.then(|| home.hold_lock());
        request.wait_until_closed();
        drop(lock);
        let job = home.wait_for_end(&desk, K1);
        assert_eq!(job["state"], "failed");
        assert_eq!(job["reason"], "time", "{job}");
        assert_eq!(job["cost"], reserved);
    }
}

#[test]
fn a_redirect_is_not_followed() {
    let [provider, elsewhere] = [(); 2].map(|()| Provider::new());
    let home = home(&provider);
    let _service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let request = provider.request(&home, &desk, K1);
    request.assert_is_the_question();
    let port = elsewhere.port();
    let to = format!("location: http://127.0.0.1:{port}/v1/messages\r\n");
    request.answer("307 Temporary Redirect", &to, "");
    let job = home.wait_for_end(&desk, K1);
    assert_eq!(job["state"], "failed");
    assert_eq!(job["reason"], "error");
    assert!(!elsewhere.has_a_connection());
}

#[test]
fn a_proxy_in_the_environment_is_not_used() {
    let [provider, proxy] = [(); 2].map(|()| Provider::new());
    let home = home(&provider);
    let address = format!("http://127.0.0.1:{}", proxy.port());
    let names = ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"];
    let small = names.map(str::to_ascii_lowercase);
    let variables: Vec<(&str, &str)> = names
        .into_iter()
        .chain(small.iter().map(String::as_str))
        .map(|name| (name, address.as_str()))
        .collect();
    let _service = home.serve_with(&variables);
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let request = provider.request(&home, &desk, K1);
    request.assert_is_the_question();
    request.answer_with_a_page();
    assert_done(&home.wait_for_end(&desk, K1));
    assert!(!proxy.has_a_connection());
}

#[test]
fn errors_are_told_apart_over_http() {
    let mut cases: Vec<(u16, String, &str)> = refusals().into();
    cases.push((500, "{}".into(), "error"));
    for (status, body, reason) in cases {
        let provider = Provider::new();
        let home = home(&provider);
        let _service = home.serve();
        let desk = home.desk();
        home.ask(&desk, ask(K1), REQUEST).job();
        let request = provider.request(&home, &desk, K1);
        request.assert_is_the_question();
        let reserved = reserved(&home);
        let json = "content-type: application/json\r\n";
        request.answer(&format!("{status} Refused"), json, &body);
        let job = home.wait_for_end(&desk, K1);
        assert_eq!(job["state"], "failed");
        assert_eq!(job["reason"], reason, "{status}: {job}");
        let cost = if status == 500 { &reserved } else { "0.00" };
        assert_eq!(job["cost"], cost, "{status}");
    }
}

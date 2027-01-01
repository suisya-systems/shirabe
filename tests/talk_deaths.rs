//! What becomes of the talk when its process dies, beside `tests/talk_bounds.rs`:
//! at the start of the service the talk is off and the reason says how far the
//! process came, and at a question the question ends and is paid for.

mod common;

use std::fs;

use common::provider::{Used, answer, text};
use common::{Desk, Home, K1, K2, REQUEST, Service, ask, programs};
use serde_json::{Value, json};

const TALK: &str = "most_minutes = 3
most_cost = 0.50
most_characters = 8000
month_cost = 10.00
currency = \"USD\"
wind_down_percent = 75
model = \"claude-sonnet-5-6\"
prices.input = 2.0
prices.cache_write = 2.5
prices.cache_read = 0.1
prices.output = 10.0
prices.search = 10.0
searches = 2
answer_tokens = 100
tokens_per_character = 1.25
fixed_tokens = 50
search_tokens = 200
";

/// The talk's helper is this one of the stand-in.
fn serve(helper: &str) -> (Home, Desk, Service) {
    let home = Home::new(programs());
    fs::create_dir(home.path.join("stand-in/talk-replies")).unwrap();
    home.steer("pulse-ms", "100");
    home.steer("bounds", helper);
    fs::write(home.path.join(".config/shirabe/talk.toml"), TALK).unwrap();
    let service = home.serve();
    let desk = home.desk();
    (home, desk, service)
}

/// The talk is off, look-ups go on, and the log says the same.
#[track_caller]
fn why_off(helper: &str) -> String {
    let (home, desk, service) = serve(helper);
    let who = home.run(&["who", "--kind", "talk"]).json();
    let why = who["talk"]["off"][0]["why"].as_str();
    let why = why.unwrap_or_else(|| panic!("{who}")).to_string();
    let log = service.log();
    assert!(log.contains(&why), "{log}");
    home.steer("page", "A page.");
    home.ask(&desk, ask(K1), REQUEST).job();
    assert_eq!(home.wait_for_end(&desk, K1)["page"], "A page.");
    why
}

/// An act at which the process dies was not refused, whatever ended it.
#[test]
fn no_talk_where_the_process_dies() {
    let why = why_off("dies-at-start");
    let wanted = "the talk's process did not start: signal: ";
    assert!(why.starts_with(wanted), "{why}");

    let why = why_off("dies-trying");
    let wanted = "the talk's process ended while it tried the forbidden acts: signal: ";
    assert!(why.starts_with(wanted), "{why}");
}

/// Inside the bounds of macOS. Those of Linux it would have set later.
#[test]
fn a_panic_says_its_first_line_and_ends_the_process_in_order() {
    let why = why_off("panics-trying");
    let wanted = "the talk's process ended while it tried the forbidden acts: exit status: 101: ";
    assert!(why.starts_with(wanted), "{why}");
    assert!(why.contains("panicked at src/bin/"), "{why}");
    assert!(!why.contains('\n'), "{why}");
}

#[test]
fn a_question_whose_process_dies_ends_and_is_paid_for() {
    let (home, desk, service) = serve("dies-after");
    let used = Used(100, 20, 30, 40, 0);
    let body = answer("end_turn", &[text("Yes.")], used);
    home.steer("talk-replies/1", &format!("200\n{body}"));
    let mut args = vec!["ask", "--kind", "talk", "--desk", &desk.name];
    args.extend(["--folder", &desk.folder, "--key", K2]);
    let limits = "--minutes 3 --cost 0.50 --currency USD --characters 8000";
    args.extend(limits.split(' '));
    let question = json!({"question": "What is a lighthouse?"}).to_string();
    home.begin(&args).finish(question.as_bytes()).job();

    let job: Value = home.wait_for_end(&desk, K2);
    let log = service.log();
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["reason"], "error", "{job}");
    let reserved = home.path.join("stand-in/talk-requests/1.reserved");
    let reserved = fs::read_to_string(reserved).unwrap();
    assert_eq!(job["cost"], reserved.trim(), "{log}");
    assert_ne!(job["cost"], "0.00", "{log}");
    assert!(log.contains("the talk ends: its process is gone"), "{log}");
    assert!(log.contains("no whole answer"), "{log}");
}

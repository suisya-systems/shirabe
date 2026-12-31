//! Rare cases of the talk, beside `tests/talk_kind.rs`: names of errors that
//! could carry a text into the log, and settings that are far too long.

mod common;

use std::fs;

use common::provider::{Used, answer, error, text};
use common::{Desk, Home, K1, K2, Out, REQUEST, Service, ask, programs};
use serde_json::json;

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

fn serve(talk: &str) -> (Home, Desk, Service) {
    let home = Home::new(programs());
    fs::create_dir(home.path.join("stand-in/talk-replies")).unwrap();
    home.steer("pulse-ms", "100");
    fs::write(home.path.join(".config/shirabe/talk.toml"), talk).unwrap();
    let service = home.serve();
    let desk = home.desk();
    (home, desk, service)
}

fn ask_talk(home: &Home, desk: &Desk, key: &str) -> Out {
    let limits = "--minutes 3 --cost 0.50 --currency USD --characters 8000";
    let mut args = vec!["ask", "--kind", "talk", "--desk", &desk.name];
    args.extend(["--folder", &desk.folder, "--key", key]);
    args.extend(limits.split(' '));
    let question = json!({"question": "What is a lighthouse?"}).to_string();
    home.begin(&args).finish(question.as_bytes())
}

#[test]
fn an_unknown_name_of_an_error_is_not_in_the_log() {
    let (home, desk, service) = serve(TALK);
    // Refused at once, and broken off within the answer.
    let refused = |name: &str| format!("400\n{}", error(name, "a message", None));
    let broken = |name: &str| format!("200\nevent: error\ndata: {}\n\n", error(name, "a", None));
    let mut number = 0;
    for name in ["marked_text", "overloaded_error"] {
        for reply in [refused(name), broken(name)] {
            number += 1;
            home.steer(&format!("talk-replies/{number}"), &reply);
            let key = format!("{number:032x}");
            ask_talk(&home, &desk, &key).job();
            let job = home.wait_for_end(&desk, &key);
            assert_eq!(job["reason"], "error", "{job}");
        }
    }
    let log = service.log();
    assert!(!log.contains("marked_text"), "{log}");
    assert_eq!(log.matches("overloaded_error").count(), 2, "{log}");
    // A request without a whole answer has its line too.
    assert_eq!(log.matches("talk request: estimate ").count(), 4, "{log}");
}

#[test]
fn settings_that_are_far_too_long_turn_the_talk_off() {
    // Good settings, so that only the length can be against them.
    let long = format!("{TALK}# {}\n", "x".repeat(2 << 20));
    let (home, desk, service) = serve(&long);
    let who = home.run(&["who", "--kind", "talk"]).json();
    assert_eq!(who["talk"]["off"][0]["kind"], "unreadable", "{who}");
    assert!(service.log().contains("the talk is off"));
    ask_talk(&home, &desk, K2).assert_refused("off");
    home.steer("page", "A page.");
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for_state(&desk, K1, "done");

    // The same without the long comment is on.
    let (home, desk, _service) = serve(TALK);
    let reply = answer("end_turn", &[text("Yes.")], Used(100, 20, 30, 40, 0));
    home.steer("talk-replies/1", &format!("200\n{reply}"));
    ask_talk(&home, &desk, K1).job();
    home.wait_for_state(&desk, K1, "done");
}

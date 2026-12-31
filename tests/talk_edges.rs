//! Rare cases of the talk, beside `tests/talk_kind.rs`: names of errors that
//! could carry a text into the log, settings that are far too long, a great many
//! sources, and addresses with a malformed host.

mod common;

use std::fs;

use common::provider::{Used, answer, cited, error, found, results, search, text};
use common::{Desk, Home, K1, K2, Out, REQUEST, Service, ask, programs};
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

/// Answers one question with these blocks and returns the parts of the reply.
fn parts_of(blocks: &[Value]) -> Value {
    let (home, desk, _service) = serve(TALK);
    let reply = answer("end_turn", blocks, Used(100, 20, 30, 40, 0));
    home.steer("talk-replies/1", &format!("200\n{reply}"));
    ask_talk(&home, &desk, K1).job();
    let job = home.wait_for_end(&desk, K1);
    assert_eq!(job["state"], "done", "{}", job["reason"]);
    job["reply"]["parts"].clone()
}

/// Compared each with each they would keep the service busy for minutes, and a
/// look-up beside it would be lost with it.
#[test]
fn a_great_many_sources_are_told_apart_in_time() {
    let many = 100_000;
    let address = |number: usize| format!("https://example.com/{number:06}");
    let mut citations: Vec<Value> = (0..many).map(|it| found(&address(it), "A page")).collect();
    citations.push(found(&address(0), "A page"));
    let parts = parts_of(&[cited("A tower.", &citations)]);
    let sources = parts[0]["sources"].as_array().unwrap();
    assert_eq!(sources.len(), many);
    for at in [0, 1, many - 1] {
        assert_eq!(sources[at]["web"]["address"], address(at));
    }
}

/// The same for the turn that a write-up is made from.
#[test]
fn a_great_many_results_are_matched_with_their_calls_in_time() {
    let (home, desk, _service) = serve(TALK);
    let mut blocks = vec![search("s1"), results("s1")];
    blocks.extend((0..100_000).map(|it| results(&format!("unmatched-{it:06}"))));
    // Small figures, so that only the number of results is large.
    let used = Used(100, 20, 30, 40, 1);
    let reply = answer("end_turn", &blocks, used);
    home.steer("talk-replies/1", &format!("200\n{reply}"));
    ask_talk(&home, &desk, K1).job();
    let job = home.wait_for_end(&desk, K1);
    // The size counts each result, so no write-up fits any more.
    assert_eq!(job["reason"], "cost", "{job}");
}

/// What is cut takes no time and leaves no trace.
#[test]
fn what_stands_after_the_most_characters_is_left_out() {
    let source = |number: u32| found(&format!("https://example.com/{number}"), "A page");
    let whole = "a".repeat(7999);
    let parts = parts_of(&[
        cited(&whole, &[source(1)]),
        cited("bc", &[source(2)]),
        cited("d", &[source(3)]),
    ]);
    let parts = parts.as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["text"], whole);
    assert_eq!(parts[1]["text"], "b");
    assert_eq!(
        parts[1]["sources"][0]["web"]["address"],
        "https://example.com/2"
    );
}

#[test]
fn an_address_with_a_malformed_host_is_no_source() {
    let good = [
        "https://example.com",
        "https://example.com:8080/a",
        "https://[2001:db8::1]:443/a",
        "https://192.0.2.1/a?b:c",
        "https://灯台.example/a",
        "https://example.com./a",
        "https://example.com:/a",
    ];
    let bad = [
        "https://example.com:bad/",
        "https://example.com:99999/",
        "https://[broken/",
        "https://[broken]/",
        "https://[2001:db8::1]x/",
        "https://exam|ple.com/",
        "https://.../",
        "https://./",
        "https://example..com/",
        "https://.example.com/",
    ];
    let block = |address: &&str| cited("A tower.", &[found(address, "A page")]);
    let parts = parts_of(&good.iter().map(block).collect::<Vec<_>>());
    let parts = parts.as_array().unwrap();
    assert_eq!(parts.len(), good.len());
    for (part, address) in parts.iter().zip(good) {
        assert_eq!(part["sources"][0]["web"]["address"], address);
    }
    let parts = parts_of(&bad.iter().map(block).collect::<Vec<_>>());
    let text = "A tower.".repeat(bad.len());
    assert_eq!(parts, json!([{"kind": "explained", "text": text}]));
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

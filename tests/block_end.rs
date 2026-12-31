//! A block of an answer ends once: what comes for it after its end makes the
//! answer one that cannot be read. The provider is made of files.

mod common;

use std::time::{Duration, Instant};

use common::provider::{Used, answer, results, search, settings, text};
use common::{Home, K1, REQUEST, ask, programs};
use serde_json::{Value, json};

const LITTLE: Used = Used(100, 20, 30, 40, 0);

/// So large that reading it again at every end takes far longer than `SOON`.
const LARGE: usize = 4 << 20;
const MANY: usize = 20_000;
const SOON: Duration = Duration::from_secs(10);

fn event(data: Value) -> String {
    format!(
        "event: {}\ndata: {data}\n\n",
        data["type"].as_str().unwrap()
    )
}

fn end_of_first() -> String {
    event(json!({"type": "content_block_stop", "index": 0}))
}

fn delta_of_first(delta: Value) -> String {
    event(json!({"type": "content_block_delta", "index": 0, "delta": delta}))
}

fn large_search() -> Value {
    let mut call = search("s1");
    call["input"] = json!({"query": "a".repeat(LARGE)});
    call
}

/// A whole answer with these events right after the end of its first block.
fn with_after_first_end(blocks: &[Value], more: &str) -> String {
    let whole = answer("end_turn", blocks, LITTLE);
    let end = end_of_first();
    assert!(whole.contains(&end));
    whole.replacen(&end, &(end.clone() + more), 1)
}

/// The job of a look-up that got this answer, its log, and how long it took.
fn look_up(reply: &str) -> (Value, String, Duration) {
    let home = Home::new(programs()).with_provider();
    home.set(&settings(&[]));
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for_request(&desk, K1, 1);
    let begin = Instant::now();
    home.answer_request(1, reply);
    let job = home.wait_for_end(&desk, K1);
    let took = begin.elapsed();
    (job, service.log(), took)
}

#[track_caller]
fn assert_unreadable(reply: &str) {
    let (job, log, took) = look_up(reply);
    assert_eq!(job["state"], "failed", "{}", job["state"]);
    assert_eq!(job["reason"], "error");
    assert!(log.contains("a broken answer: its answer cannot be read"));
    assert!(took < SOON, "it took {took:?}");
}

#[test]
fn a_call_that_ends_many_times_is_refused_soon() {
    let blocks = [large_search(), results("s1"), text("A tower.")];
    assert_unreadable(&with_after_first_end(&blocks, &end_of_first().repeat(MANY)));
}

#[test]
fn a_delta_of_a_call_after_its_end_is_refused() {
    let delta = delta_of_first(json!({"type": "input_json_delta", "partial_json": ""}));
    let blocks = [large_search(), results("s1"), text("A tower.")];
    let more = (delta + &end_of_first()).repeat(MANY);
    assert_unreadable(&with_after_first_end(&blocks, &more));
    let delta = delta_of_first(json!({"type": "input_json_delta", "partial_json": " "}));
    assert_unreadable(&with_after_first_end(&blocks, &delta));
}

#[test]
fn a_text_that_has_ended_takes_nothing_more() {
    let blocks = [text("A tower.")];
    assert_unreadable(&with_after_first_end(&blocks, &end_of_first()));
    let delta = delta_of_first(json!({"type": "text_delta", "text": " More."}));
    assert_unreadable(&with_after_first_end(&blocks, &delta));
}

#[test]
fn a_stream_in_the_documented_form_is_read_as_before() {
    let blocks = [large_search(), results("s1"), text("A tower.")];
    let more = event(json!({"type": "ping"})) + &event(json!({"type": "new_event", "index": 0}));
    let (job, _, _) = look_up(&with_after_first_end(&blocks, &more));
    assert_eq!(job["state"], "done", "{}", job["reason"]);
    assert!(job["page"].as_str().unwrap().starts_with("A tower."));
}

//! Rare turns of the look-up: tool calls that stay open over several answers, a
//! key file that is too long, and a provider that cannot be reached.

mod common;

use common::provider::{
    RATES, Used, WRONG_PAGE, answer, answer_cut_in_a_call, money, results, search, text, thinking,
    write_private,
};
use common::{Ask, Desk, Home, K1, REQUEST, ask, programs};
use serde_json::{Value, json};

const LITTLE: Used = Used(100, 20, 30, 40, 0);

/// Gives these answers, then checks the write-up that follows: between the
/// question and what is said last it holds these messages of the model.
#[track_caller]
fn assert_written_up(answers: &[String], wanted: &[Vec<Value>]) {
    let home = Home::new(programs()).with_provider();
    let _service = home.serve();
    let desk: Desk = home.desk();
    let cost = "5.00";
    home.ask(&desk, Ask { cost, ..ask(K1) }, REQUEST).job();
    for (at, answer) in answers.iter().enumerate() {
        home.wait_for_request(&desk, K1, at + 1);
        home.answer_request(at + 1, answer);
    }
    let last = answers.len() + 1;
    let write_up = home.wait_for_request(&desk, K1, last);
    assert_eq!(write_up["tool_choice"], json!({"type": "none"}));
    let messages = write_up["messages"].as_array().unwrap();
    let of_model: Vec<Value> = wanted
        .iter()
        .map(|blocks| json!({"role": "assistant", "content": blocks}))
        .collect();
    assert_eq!(messages[1..messages.len() - 1], of_model[..]);
    assert_eq!(messages[messages.len() - 1]["role"], "user");

    home.answer_request(last, &answer("end_turn", &[text("A tower.")], LITTLE));
    let job = home.wait_for_end(&desk, K1);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["cost"], money(last as u128 * RATES.cost(LITTLE)));
}

#[test]
fn a_call_left_open_by_an_earlier_answer_is_left_out() {
    let paused = [text("I look."), search("s1")];
    // Its result never came.
    assert_written_up(
        &[
            answer("pause_turn", &paused, LITTLE),
            answer("max_tokens", &[thinking("Hm.")], LITTLE),
        ],
        &[vec![text("I look.")]],
    );
    // Nothing of the first answer stays.
    assert_written_up(
        &[
            answer("pause_turn", &[thinking("Hm."), search("s1")], LITTLE),
            answer("max_tokens", &[thinking("Hm.")], LITTLE),
        ],
        &[],
    );
    // Its result came with the next answer: both stay where they were.
    assert_written_up(
        &[
            answer("pause_turn", &paused, LITTLE),
            answer("max_tokens", &[results("s1"), search("s2")], LITTLE),
        ],
        &[paused.to_vec(), vec![results("s1")]],
    );
}

#[test]
fn a_result_without_its_call_is_left_out_with_the_thinking_after_it() {
    let blocks = [text("I look."), results("cut"), thinking("Hm.")];
    assert_written_up(
        &[answer_cut_in_a_call(&blocks, LITTLE)],
        &[vec![text("I look.")]],
    );
    let blocks = [
        text("I look."),
        results("nobody"),
        thinking("Hm."),
        text("On."),
        search("s1"),
    ];
    assert_written_up(
        &[answer("max_tokens", &blocks, LITTLE)],
        &[vec![text("I look."), text("On.")]],
    );
}

/// No job is given, so that even a wrong program would send nothing.
#[test]
fn a_key_file_that_is_too_long_is_not_cut_to_a_key() {
    let home = Home::new(programs());
    home.serve().kill();
    let made_up = "x".repeat(4096);
    for content in [format!("{made_up}\nmore"), format!("{made_up}x")] {
        write_private(&home.folder().join("key"), &content);
        let log = home.serve_shipped().log();
        assert!(log.contains("no request is sent"), "{log}");
        assert!(!log.contains("xxxx"));
    }
}

/// This one connects to a port of 127.0.0.1 where nobody listens.
#[test]
fn a_provider_that_cannot_be_reached_costs_nothing() {
    let home = Home::new(programs());
    home.steer("page", WRONG_PAGE);
    home.steer("port", "1");
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let job = home.wait_for_end(&desk, K1);
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["reason"], "error");
    assert_eq!(job["cost"], "0.00");
    assert!(service.log().contains("cannot be reached"));
}

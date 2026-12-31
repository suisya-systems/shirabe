//! Rare turns of the look-up: tool calls that stay open over several answers, a
//! text that is kept until the search winds down, a service that fails during a
//! request, a key file that is too long, and a provider that cannot be reached.

mod common;

use std::fs;
use std::thread;
use std::time::Duration;

use common::provider::{
    EARLY, RATES, Used, WRONG_PAGE, answer, answer_cut_in_a_call, answer_with, cited, fetch,
    fetched, money, read, refused, results, search, settings, text, thinking, write_private,
};
use common::{Ask, Desk, Home, K1, REQUEST, ask, programs, replace};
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

#[test]
fn a_call_left_open_is_left_out_before_the_search_goes_on_too() {
    let home = Home::new(programs()).with_provider();
    let _service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let answers = [
        answer("pause_turn", &[text("I look."), search("s1")], LITTLE),
        answer("end_turn", &[search("s2"), refused("s2")], LITTLE),
    ];
    for (at, answer) in answers.iter().enumerate() {
        home.wait_for_request(&desk, K1, at + 1);
        home.answer_request(at + 1, answer);
    }
    let on = home.wait_for_request(&desk, K1, 3);
    assert!(on.get("tool_choice").is_none());
    let messages = on["messages"].as_array().unwrap();
    assert_eq!(messages[1]["content"], json!([text("I look.")]));
    let second = json!([search("s2"), refused("s2")]);
    assert_eq!(messages[2]["content"], second);
    assert_eq!(messages[3]["role"], "user");
    assert_eq!(messages.len(), 4);
}

/// The provider counts the documents that it is sent.
#[test]
fn a_page_that_was_left_out_is_not_counted_among_the_sources() {
    let home = Home::new(programs()).with_provider();
    let _service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for_request(&desk, K1, 1);
    let there = "https://example.com/there";
    let blocks = [
        fetched("nobody", "https://example.com/gone", "1"),
        fetch("f1", there),
        fetched("f1", there, "2"),
    ];
    home.answer_request(1, &answer("max_tokens", &blocks, LITTLE));
    home.wait_for_request(&desk, K1, 2);
    let blocks = [cited("A tower.", &[read(0, "A page")])];
    home.answer_request(2, &answer("end_turn", &blocks, LITTLE));
    let job = home.wait_for_end(&desk, K1);
    let page = job["page"].as_str().unwrap();
    assert!(page.ends_with(&format!("[1] A page {there}")), "{page}");
}

#[test]
fn a_kept_text_is_the_page_once_the_search_winds_down() {
    // By cost, and by time.
    for used in [Used(10_000, 0, 0, 10_000, 0), LITTLE] {
        let is_slow = used.0 == LITTLE.0;
        let home = Home::new(programs()).with_provider();
        home.steer("minute-ms", "5000");
        let percent = if is_slow { "25" } else { "4" };
        home.set(&settings(&[("wind_down_percent", percent)]));
        let _service = home.serve();
        let desk = home.desk();
        let ask = Ask {
            minutes: if is_slow { "4" } else { "60" },
            cost: "5.00",
            ..ask(K1)
        };
        home.ask(&desk, ask, REQUEST).job();
        home.wait_for_request(&desk, K1, 1);
        let blocks = [search("s1"), refused("s1"), text("A tower, so far.")];
        home.answer_request(1, &answer("end_turn", &blocks, LITTLE));
        home.wait_for_request(&desk, K1, 2);
        if is_slow {
            // The search winds down 5 s after the job has begun.
            thread::sleep(Duration::from_millis(5100));
        }
        home.answer_request(2, &answer("end_turn", &[thinking("Hm.")], used));
        let job = home.wait_for_end(&desk, K1);
        let page = job["page"].as_str().unwrap_or_default();
        assert!(page.starts_with("A tower, so far."), "{job}");
        assert!(page.contains(EARLY));
        assert_eq!(job["cost"], money(RATES.cost(LITTLE) + RATES.cost(used)));
        assert_eq!(home.requests(), 2);
    }
}

/// Far below the percentage, another search does not fit any more, and a
/// write-up does.
#[test]
fn the_search_winds_down_when_another_one_does_not_fit() {
    let used = Used(2000, 0, 0, 2000, 0);
    // The last two are a millionth less than another search would need.
    for (has_kept, cost) in [
        (true, "0.16"),
        (false, "0.16"),
        (true, "0.206105"),
        (false, "0.204799"),
    ] {
        let home = Home::new(programs()).with_provider();
        let _service = home.serve();
        let desk = home.desk();
        home.ask(&desk, Ask { cost, ..ask(K1) }, REQUEST).job();
        let mut number = 1;
        if has_kept {
            home.wait_for_request(&desk, K1, number);
            let blocks = [search("s1"), refused("s1"), text("A tower, so far.")];
            home.answer_request(number, &answer("end_turn", &blocks, LITTLE));
            number += 1;
        }
        home.wait_for_request(&desk, K1, number);
        home.answer_request(number, &answer("end_turn", &[thinking("Hm.")], used));
        if !has_kept {
            number += 1;
            let write_up = home.wait_for_request(&desk, K1, number);
            assert_eq!(write_up["tool_choice"], json!({"type": "none"}));
            let blocks = [text("A tower, so far.")];
            home.answer_request(number, &answer("end_turn", &blocks, LITTLE));
        }
        let job = home.wait_for_end(&desk, K1);
        let page = job["page"].as_str().unwrap_or_default();
        assert!(page.starts_with("A tower, so far."), "{job}");
        assert!(page.contains(EARLY), "{job}");
        assert_eq!(job["cost"], money(RATES.cost(LITTLE) + RATES.cost(used)));
        assert_eq!(home.requests(), 2);
    }
}

/// An answer cut at `max_tokens` without text has ended its turn too, so the
/// message that asks for another search counts after it as after `end_turn`.
#[test]
fn another_search_is_counted_alike_after_both_ends_of_an_answer() {
    let used = Used(2000, 0, 0, 2000, 0);
    // What another search needs, without and with the kept text's answer.
    let without = 204_800;
    let with = without + RATES.cost(LITTLE);
    for stop_reason in ["end_turn", "max_tokens"] {
        for (has_kept, needed) in [(false, without), (true, with)] {
            for goes_on in [false, true] {
                let case = format!("{stop_reason}, kept {has_kept}, goes on {goes_on}");
                let cost = money(if goes_on { needed } else { needed - 1 });
                let home = Home::new(programs()).with_provider();
                let _service = home.serve();
                let desk = home.desk();
                let asked = Ask {
                    cost: &cost,
                    ..ask(K1)
                };
                home.ask(&desk, asked, REQUEST).job();
                let mut number = 1;
                let mut spent = RATES.cost(used);
                if has_kept {
                    home.wait_for_request(&desk, K1, number);
                    let blocks = [search("s1"), refused("s1"), text("A tower, so far.")];
                    home.answer_request(number, &answer("end_turn", &blocks, LITTLE));
                    number += 1;
                    spent += RATES.cost(LITTLE);
                }
                home.wait_for_request(&desk, K1, number);
                home.answer_request(number, &answer(stop_reason, &[thinking("Hm.")], used));
                // A kept text is the page without another request.
                if goes_on || !has_kept {
                    number += 1;
                    let write_up = home.wait_for_request(&desk, K1, number);
                    assert_eq!(write_up["tool_choice"], json!({"type": "none"}), "{case}");
                    let blocks = [text("A tower, written up.")];
                    home.answer_request(number, &answer("end_turn", &blocks, LITTLE));
                    spent += RATES.cost(LITTLE);
                }
                let job = home.wait_for_end(&desk, K1);
                let page = job["page"].as_str().unwrap_or_default();
                let wanted = if has_kept && !goes_on {
                    "A tower, so far."
                } else {
                    "A tower, written up."
                };
                assert!(page.starts_with(wanted), "{case}: {job}");
                assert_eq!(page.contains(EARLY), !goes_on, "{case}: {job}");
                assert_eq!(job["cost"], money(spent), "{case}");
                assert_eq!(home.requests(), number, "{case}");
            }
        }
    }
}

#[test]
fn a_write_up_that_waited_past_the_winding_down_gives_way_to_a_kept_text() {
    let home = Home::new(programs()).with_provider();
    home.steer("minute-ms", "5000");
    home.set(&settings(&[("wind_down_percent", "25")]));
    let _service = home.serve();
    let desk = home.desk();
    let minutes = "4";
    home.ask(&desk, Ask { minutes, ..ask(K1) }, REQUEST).job();
    home.wait_for_request(&desk, K1, 1);
    let blocks = [search("s1"), refused("s1"), text("A tower, so far.")];
    home.answer_request(1, &answer("end_turn", &blocks, LITTLE));
    home.wait_for_request(&desk, K1, 2);
    let lock = home.hold_lock();
    // There is time enough when the write-up asks for its reservation.
    home.answer_request(2, &answer("end_turn", &[thinking("Hm.")], LITTLE));
    // The search winds down 5 s after the job has begun.
    thread::sleep(Duration::from_millis(5100));
    drop(lock);
    let job = home.wait_for(&desk, K1, |job| {
        job["cost_final"] == true || home.requests() > 2
    });
    assert_eq!(home.requests(), 2);
    let page = job["page"].as_str().unwrap_or_default();
    assert!(page.starts_with("A tower, so far."), "{job}");
    assert!(page.contains(EARLY));
    assert_eq!(job["cost"], money(2 * RATES.cost(LITTLE)));
}

#[test]
fn a_paused_answer_with_a_cut_call_is_not_sent_back() {
    let home = Home::new(programs()).with_provider();
    let _service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for_request(&desk, K1, 1);
    let cut = answer_cut_in_a_call(&[text("I look.")], LITTLE);
    home.answer_request(1, &cut.replace("max_tokens", "pause_turn"));
    let job = home.wait_for_end(&desk, K1);
    assert_eq!(job["reason"], "error", "{job}");
    assert_eq!(job["cost"], money(RATES.cost(LITTLE)));
    assert_eq!(home.requests(), 1);
}

/// Where no other search fits, it need not be sent back.
#[test]
fn a_paused_answer_with_a_cut_call_does_not_keep_the_search_from_winding_down() {
    let used = Used(2000, 0, 0, 2000, 0);
    for has_kept in [true, false] {
        let home = Home::new(programs()).with_provider();
        let _service = home.serve();
        let desk = home.desk();
        let cost = "0.16";
        home.ask(&desk, Ask { cost, ..ask(K1) }, REQUEST).job();
        let mut number = 1;
        if has_kept {
            home.wait_for_request(&desk, K1, number);
            let blocks = [search("s1"), refused("s1"), text("A tower, so far.")];
            home.answer_request(number, &answer("end_turn", &blocks, LITTLE));
            number += 1;
        }
        home.wait_for_request(&desk, K1, number);
        let cut = answer_cut_in_a_call(&[text("I look.")], used);
        home.answer_request(number, &cut.replace("max_tokens", "pause_turn"));
        if !has_kept {
            number += 1;
            let write_up = home.wait_for_request(&desk, K1, number);
            assert_eq!(write_up["tool_choice"], json!({"type": "none"}));
            assert_eq!(write_up["messages"][1]["content"], json!([text("I look.")]));
            let blocks = [text("A tower, so far.")];
            home.answer_request(number, &answer("end_turn", &blocks, LITTLE));
        }
        let job = home.wait_for_end(&desk, K1);
        let page = job["page"].as_str().unwrap_or_default();
        assert!(page.starts_with("A tower, so far."), "{job}");
        assert!(page.contains(EARLY), "{job}");
        assert_eq!(home.requests(), 2);
    }
}

#[test]
fn a_service_that_fails_during_a_request_leaves_its_reservation() {
    let home = Home::new(programs()).with_provider();
    home.steer("pulse-ms", "100");
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for_request(&desk, K1, 1);
    let record = home.folder().join("record.json");
    let whole = fs::read(&record).unwrap();
    replace(&record, b"{");
    let ended = service.wait();
    assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    let on_disk = home.job_on_disk(K1);
    assert_eq!(on_disk["cost_final"], false);
    assert_eq!(on_disk["reserved"], home.reserved(1));

    replace(&record, &whole);
    let _service = home.serve();
    let job = home.show(&desk, K1).job();
    assert_eq!(job["reason"], "interrupted");
    assert_eq!(job["cost"], home.reserved(1));
    assert_eq!(job["cost_final"], true);
}

/// At the start of the answer nothing has been searched yet.
#[test]
fn a_number_of_searches_from_before_the_search_does_not_count() {
    for stop_reason in ["end_turn", "pause_turn"] {
        let home = Home::new(programs()).with_provider();
        let _service = home.serve();
        let desk = home.desk();
        home.ask(&desk, ask(K1), REQUEST).job();
        home.wait_for_request(&desk, K1, 1);
        let blocks = [search("s1"), results("s1"), text("A tower.")];
        let mut last = LITTLE.json();
        last.as_object_mut().unwrap().remove("server_tool_use");
        let reply = answer_with(stop_reason, &blocks, &LITTLE.json(), &last);
        home.answer_request(1, &reply);
        let job = home.wait_for_end(&desk, K1);
        assert_eq!(job["cost"], home.reserved(1), "{job}");
        let is_whole = stop_reason == "end_turn";
        assert_eq!(job["state"], if is_whole { "done" } else { "failed" });
        assert_eq!(home.requests(), 1);
    }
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

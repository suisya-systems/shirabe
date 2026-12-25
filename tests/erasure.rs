//! After `forget` no text of a job is in any file of the folder.

mod common;

use std::fs;
use std::path::PathBuf;

use common::{Desk, Home, K1, K2, ask, files_with, programs};
use serde_json::Value;

const ASKED: &str = "the-text-of-the-request";
const FOUND: &str = "the-text-of-the-page";

fn job_file() -> PathBuf {
    PathBuf::from(format!("jobs/{K1}.json"))
}

#[track_caller]
fn assert_no_text(home: &Home) {
    for text in [ASKED, FOUND] {
        assert_eq!(files_with(&home.folder(), text), Vec::<PathBuf>::new());
    }
}

#[track_caller]
fn assert_forgotten(home: &Home, desk: &Desk, cost: &str) -> Value {
    let job = home.show(desk, K1).job();
    assert_eq!(job["state"], "forgotten");
    assert_eq!(job["taken"], true);
    assert_eq!(job["answered"], Value::Null);
    assert_eq!(job["cost"], cost);
    assert_eq!(job["cost_final"], true);
    assert!(job.get("page").is_none() && job.get("reason").is_none());
    home.ask(desk, ask(K1), ASKED).assert_refused("key");
    job
}

#[test]
fn of_a_job_that_waits() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.ask(&desk, ask(K1), ASKED).job();
    // The search finds what is there.
    assert_eq!(files_with(&home.folder(), ASKED), [job_file()]);
    home.forget(&desk, K1).job();
    assert_no_text(&home);
    assert_forgotten(&home, &desk, "0.00");
    let _service = home.serve();
    assert_no_text(&home);
    assert_forgotten(&home, &desk, "0.00");
    assert_eq!(home.calls(), 0);
}

#[test]
fn of_a_job_at_work() {
    let home = Home::new(programs());
    home.steer("cost", "0.25");
    home.steer("hold", "");
    home.steer("pulse-ms", "100");
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), ASKED).job();
    home.wait_for(&desk, K1, |job| {
        job["cost"] == "0.25" && job["worked_seconds"].as_u64() > Some(0)
    });
    let job = home.forget(&desk, K1).job();
    assert_eq!(job["state"], "forgotten");
    assert_eq!(job["cost_final"], false);
    assert_no_text(&home);

    // The look-up ends later, with a page that nobody wants any more.
    home.steer("cost", "0.75");
    home.wait_for(&desk, K1, |job| job["cost"] == "0.75");
    assert_no_text(&home);
    home.steer("late-page", FOUND);
    home.unsteer("hold");
    home.wait_for(&desk, K1, |job| job["cost_final"] == true);
    assert_no_text(&home);
    let job = assert_forgotten(&home, &desk, "0.75");
    assert!(job["worked_seconds"].as_u64() > Some(0));

    service.kill();
    let _service = home.serve();
    assert_no_text(&home);
    let after = assert_forgotten(&home, &desk, "0.75");
    assert_eq!(after["worked_seconds"], job["worked_seconds"]);
}

#[test]
fn of_a_job_at_work_when_the_service_was_killed() {
    let home = Home::new(programs());
    home.steer("cost", "0.25");
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), ASKED).job();
    home.wait_for(&desk, K1, |job| job["cost"] == "0.25");
    service.kill();
    assert_eq!(home.forget(&desk, K1).job()["cost_final"], false);
    assert_no_text(&home);
    let _service = home.serve();
    assert_no_text(&home);
    assert_forgotten(&home, &desk, "0.25");
}

#[test]
fn of_a_job_that_is_done() {
    let home = Home::new(programs());
    home.steer("cost", "0.25");
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), ASKED).job();
    home.wait_for(&desk, K1, |job| job["cost"] == "0.25");
    home.steer("page", FOUND);
    home.wait_for_state(&desk, K1, "done");
    for text in [ASKED, FOUND] {
        assert_eq!(files_with(&home.folder(), text), [job_file()]);
    }
    home.forget(&desk, K1).job();
    assert_no_text(&home);
    let job = assert_forgotten(&home, &desk, "0.25");
    assert_eq!(home.forget(&desk, K1).job(), job);
    service.kill();
    let _service = home.serve();
    assert_no_text(&home);
    assert_forgotten(&home, &desk, "0.25");
}

/// What a killed command leaves is gone with the next change of any key.
#[test]
fn of_a_job_whose_ask_was_killed_while_it_wrote() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    for (left, key) in [("new", K1), ("jobs/new", K2)] {
        fs::write(home.folder().join(left), ASKED).unwrap();
        assert_eq!(files_with(&home.folder(), ASKED), [PathBuf::from(left)]);
        home.forget(&desk, key).job();
        assert_no_text(&home);
    }
}

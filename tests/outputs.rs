//! What each command really prints in each state, kept as files so that the
//! caller's own tests can go by them.
//!
//! To make the files again, name an empty folder in `SHIRABE_OUTPUTS`, run this
//! test, and put what it wrote there in place of `tests/fixtures/outputs/`.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::{env, fs};

use common::{Ask, Call, Desk, Home, K1, K2, OTHER_DESK, Out, Programs, ask, programs};
use serde_json::Value;

const KEPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/outputs");
const REQUEST: &str = "What is a lighthouse?";
const PAGE: &str = "A tower with a light.\n\nSources:\n- https://example.com/lighthouse";

/// What differs on each run is replaced by something fixed of the same type.
const DESK: &str = "0123456789abcdef0123456789abcdef";
const FOLDER: &str = "/home/example/.local/share/shirabe";
const SEEN_AT: &str = "1800000000";
const WORKED: &str = "7";

#[derive(Default)]
struct Outputs(BTreeMap<String, String>);

impl Outputs {
    #[track_caller]
    fn keep(&mut self, name: &str, desk: &Desk, out: &Out) {
        out.json();
        let quoted = |text: &str| Value::from(text).to_string();
        let mut line = out
            .stdout
            .replace(&quoted(&desk.name), &quoted(DESK))
            .replace(&quoted(&desk.folder), &quoted(FOLDER));
        line = with_number(&line, "runner_seen_at", SEEN_AT);
        // A job that no look-up was at work on keeps its real 0.
        if !name.ends_with("-none") && !name.ends_with("-waiting") {
            line = with_number(&line, "worked_seconds", WORKED);
        }
        let before = self.0.insert(format!("{name}.json"), line);
        assert!(before.is_none(), "{name} twice");
    }
}

fn with_number(line: &str, field: &str, number: &str) -> String {
    let field = format!("\"{field}\":");
    match line.split_once(&field) {
        Some((before, after)) => {
            let rest = after.trim_start_matches(|it: char| it.is_ascii_digit());
            assert_ne!(rest, after, "{field} holds no number");
            format!("{before}{field}{number}{rest}")
        }
        None => line.into(),
    }
}

/// A home in which K1 is in this state, with its service as long as it runs.
fn reach(programs: Programs, state: &str) -> (Home, Desk, Option<common::Service>) {
    let home = Home::new(programs);
    home.steer("cost", "0.25");
    if state == "failed-time" {
        home.steer("minute-ms", "100");
    }
    let service = home.serve();
    let desk = home.desk();
    if state == "none" {
        return (home, desk, Some(service));
    }
    if state == "waiting" {
        service.kill();
        home.ask(&desk, ask(K1), REQUEST).job();
        return (home, desk, None);
    }
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for(&desk, K1, |job| job["cost"] == "0.25");
    let is_final = |job: &Value| job["cost_final"] == true;
    match state {
        "working" => {}
        "done" => {
            home.steer("page", PAGE);
            home.wait_for(&desk, K1, is_final);
        }
        "failed-time" => {
            home.wait_for(&desk, K1, is_final);
        }
        "failed-cost" => {
            home.steer("cost", "1.01");
            home.wait_for(&desk, K1, is_final);
        }
        "failed-error" => {
            home.steer("error", "");
            home.wait_for(&desk, K1, is_final);
        }
        "failed-interrupted" => {
            service.kill();
            let service = home.serve();
            return (home, desk, Some(service));
        }
        "cancelled" => {
            home.cancel(&desk, K1).job();
            home.wait_for(&desk, K1, is_final);
        }
        "forgotten" => {
            home.forget(&desk, K1).job();
            home.wait_for(&desk, K1, is_final);
        }
        _ => unreachable!("{state}"),
    }
    (home, desk, Some(service))
}

/// The commands that name a job, with K1 in this state before each.
fn of_state(programs: Programs, state: &str, outputs: &mut Outputs) {
    let (home, desk, service) = reach(programs, state);
    let name = |command: &str| format!("{command}-{state}");
    if state != "none" {
        let asked = home.ask(&desk, ask(K1), REQUEST);
        outputs.keep(&name("ask"), &desk, &asked);
    }
    outputs.keep(&name("show"), &desk, &home.show(&desk, K1));
    outputs.keep(&name("cancel"), &desk, &home.cancel(&desk, K1));
    if matches!(state, "none" | "waiting" | "working") {
        // The `cancel` above changed it: begin again in another home.
        drop((home, service));
        let (home, desk, _service) = reach(programs, state);
        outputs.keep(&name("forget"), &desk, &home.forget(&desk, K1));
    } else {
        outputs.keep(&name("forget"), &desk, &home.forget(&desk, K1));
    }
}

fn of_no_job(programs: Programs, outputs: &mut Outputs) {
    let (home, desk, _) = reach(programs, "waiting");
    outputs.keep("who", &desk, &home.run(&["who"]));

    let above = Ask {
        minutes: "61",
        ..ask(K2)
    };
    let other_bytes = home.ask(&desk, ask(K1), "Another question");
    outputs.keep("ask-refused-key", &desk, &other_bytes);
    let limit = home.begin_ask(&desk, above).out_with_stdin_open();
    outputs.keep("ask-refused-limit", &desk, &limit);
    let busy = home.ask(&desk, ask(K2), REQUEST);
    outputs.keep("ask-refused-busy", &desk, &busy);
    let question = home.answer(&desk, K1, "Yes");
    outputs.keep("answer-refused-question", &desk, &question);

    let other = Desk {
        name: OTHER_DESK.into(),
        ..desk.clone()
    };
    let asked = home.begin_ask(&other, ask(K1));
    let answered = home.begin(&common::answer_args(&other, K1));
    let [asked, answered] = [asked, answered].map(Call::out_with_stdin_open);
    outputs.keep("ask-refused-desk", &desk, &asked);
    outputs.keep("answer-refused-desk", &desk, &answered);
    outputs.keep("show-refused-desk", &desk, &home.show(&other, K1));
    outputs.keep("cancel-refused-desk", &desk, &home.cancel(&other, K1));
    outputs.keep("forget-refused-desk", &desk, &home.forget(&other, K1));
}

#[test]
fn each_output_is_as_it_is_kept() {
    let programs = programs();
    let mut outputs = Outputs::default();
    of_no_job(programs, &mut outputs);
    for state in [
        "none",
        "waiting",
        "working",
        "done",
        "failed-time",
        "failed-cost",
        "failed-error",
        "failed-interrupted",
        "cancelled",
        "forgotten",
    ] {
        of_state(programs, state, &mut outputs);
    }
    let Outputs(outputs) = outputs;
    if let Some(folder) = env::var_os("SHIRABE_OUTPUTS") {
        for (name, line) in &outputs {
            fs::write(Path::new(&folder).join(name), line).unwrap();
        }
    }

    let kept: BTreeMap<String, String> = fs::read_dir(KEPT)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read_to_string(entry.path()).unwrap())
        })
        .collect();
    let names = |all: &BTreeMap<String, String>| all.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(&outputs), names(&kept));
    for (name, line) in &outputs {
        assert_eq!(line, &kept[name], "{name}");
    }
}

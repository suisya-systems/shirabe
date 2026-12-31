//! The talk: a short question beside a look-up, with a place, ceilings and a
//! month's amount of its own. The provider is made of files, so no port and no
//! key is needed, and nothing is sent to the real one.
//!
//! To make the kept outputs again, name an empty folder in
//! `SHIRABE_OUTPUTS_TALK`, run this test, and put what it wrote there in place
//! of `tests/fixtures/outputs-talk/`.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use std::{env, fs};

use common::provider::{
    RATES, Rates, Used, answer, answer_with, cited, found, money, refusals, results, search, text,
    thinking,
};
use common::{
    Call, Desk, Home, K1, K2, K3, OTHER_DESK, Out, REQUEST, Service, WATCHDOG, ask, files_with,
    programs, replace, snapshot,
};
use serde_json::{Value, json};

/// The talk's settings in these tests.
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

/// Those of `TALK`.
const T: Rates = Rates {
    input: 2_000_000,
    cache_write: 2_500_000,
    cache_read: 100_000,
    output: 10_000_000,
    search: 10_000_000,
    searches: 2,
    fetches: 0,
    page: 200,
    answer: 100,
};

const LITTLE: Used = Used(100, 20, 30, 40, 0);
const MARK: &str = "MARKED-TEXT";

fn settings(changes: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = TALK.lines().map(str::to_owned).collect();
    for (name, value) in changes {
        let line = lines
            .iter_mut()
            .find(|line| line.starts_with(&format!("{name} = ")))
            .unwrap_or_else(|| panic!("no setting {name}"));
        *line = format!("{name} = {value}");
    }
    lines.join("\n") + "\n"
}

fn names() -> Vec<&'static str> {
    TALK.lines()
        .map(|line| line.split_once(" = ").unwrap().0)
        .collect()
}

fn key(number: usize) -> String {
    format!("{number:032x}")
}

/// What an `ask` of the talk gives besides the desk and the folder.
#[derive(Clone, Copy)]
struct Limits<'a> {
    key: &'a str,
    minutes: &'a str,
    cost: &'a str,
    currency: &'a str,
    characters: &'a str,
}

fn talk(key: &str) -> Limits<'_> {
    Limits {
        key,
        minutes: "3",
        cost: "0.50",
        currency: "USD",
        characters: "8000",
    }
}

fn talk_args<'a>(desk: &'a Desk, limits: Limits<'a>) -> [&'a str; 17] {
    [
        "ask",
        "--kind",
        "talk",
        "--desk",
        &desk.name,
        "--folder",
        &desk.folder,
        "--key",
        limits.key,
        "--minutes",
        limits.minutes,
        "--cost",
        limits.cost,
        "--currency",
        limits.currency,
        "--characters",
        limits.characters,
    ]
}

fn question() -> Value {
    json!({"question": "What is a lighthouse?"})
}

fn talk_file(home: &Home) -> PathBuf {
    home.path.join(".config/shirabe/talk.toml")
}

fn set_talk(home: &Home, settings: &str) {
    fs::write(talk_file(home), settings).unwrap();
}

/// A home with these settings of the talk, before any start. It looks about
/// often, so that the tests need not wait for it.
fn home_with(talk: &str) -> Home {
    let home = Home::new(programs());
    fs::create_dir(home.path.join("stand-in/talk-replies")).unwrap();
    home.steer("pulse-ms", "100");
    set_talk(&home, talk);
    home
}

struct Run {
    home: Home,
    desk: Desk,
    /// `None` while it is stopped.
    service: Option<Service>,
}

fn serve(home: Home) -> Run {
    let service = Some(home.serve());
    let desk = home.desk();
    Run {
        home,
        desk,
        service,
    }
}

fn run(changes: &[(&str, &str)]) -> Run {
    serve(home_with(&settings(changes)))
}

impl Run {
    fn stop(&mut self) {
        self.service.take().unwrap().kill();
    }

    /// The same home with other settings of the talk from here on.
    fn restart(&mut self, talk: &str) {
        self.stop();
        set_talk(&self.home, talk);
        self.service = Some(self.home.serve());
    }

    fn log(&self) -> String {
        self.service.as_ref().unwrap().log()
    }

    fn ask(&self, limits: Limits, question: &Value) -> Out {
        self.home
            .begin(&talk_args(&self.desk, limits))
            .finish(question.to_string().as_bytes())
    }

    /// Asks with the limits of `talk`.
    #[track_caller]
    fn asked(&self, key: &str) {
        self.ask(talk(key), &question()).job();
    }

    fn file(&self, number: usize, kind: &str) -> PathBuf {
        let name = format!("stand-in/talk-requests/{number}.{kind}");
        self.home.path.join(name)
    }

    fn requests(&self) -> usize {
        (1..)
            .take_while(|number| self.file(*number, "json").exists())
            .count()
    }

    fn reserved(&self, number: usize) -> String {
        fs::read_to_string(self.file(number, "reserved")).unwrap()
    }

    /// Waits for a request, or fails as soon as the question ended without it.
    #[track_caller]
    fn request(&self, key: &str, number: usize) -> Value {
        let begin = Instant::now();
        while self.requests() < number {
            let job = self.home.show(&self.desk, key).job();
            let is_there = self.requests() >= number;
            assert!(
                is_there || matches!(job["state"].as_str(), Some("waiting" | "working")),
                "request {number} was never sent: {job}"
            );
            assert!(begin.elapsed() < WATCHDOG, "request {number} does not come");
            thread::sleep(Duration::from_millis(5));
        }
        serde_json::from_str(&fs::read_to_string(self.file(number, "json")).unwrap()).unwrap()
    }

    fn reply(&self, number: usize, status: u16, body: &str) {
        let name = format!("talk-replies/{number}");
        self.home.steer(&name, &format!("{status}\n{body}"));
    }

    /// Answers a request once it is there.
    #[track_caller]
    fn answer(&self, key: &str, number: usize, stop: &str, blocks: &[Value], used: Used) -> Value {
        let request = self.request(key, number);
        self.reply(number, 200, &answer(stop, blocks, used));
        request
    }

    #[track_caller]
    fn end(&self, key: &str) -> Value {
        self.home.wait_for_end(&self.desk, key)
    }
}

/// A citation of a text that was handed over.
fn given(source: &str) -> Value {
    json!({
        "type": "search_result_location",
        "source": source,
        "title": "A title",
        "search_result_index": 0,
        "start_block_index": 0,
        "end_block_index": 1,
        "cited_text": "a part of it",
    })
}

fn explained(text: &str) -> Value {
    json!({"kind": "explained", "text": text})
}

/// The tokens of a first request: 50, and 1.25 for each character of the texts,
/// their titles and their sources.
fn size(request: &Value) -> u128 {
    let content = request["messages"][0]["content"].as_array().unwrap();
    let length = |text: &Value| text.as_str().unwrap().chars().count() as u128;
    let characters: u128 = content
        .iter()
        .map(|block| match block["type"].as_str().unwrap() {
            "search_result" => {
                let texts = block["content"].as_array().unwrap();
                let texts: u128 = texts.iter().map(|it| length(&it["text"])).sum();
                length(&block["source"]) + length(&block["title"]) + texts
            }
            "text" => length(&block["text"]),
            other => panic!("a block of {other}"),
        })
        .sum();
    50 + (characters * 125).div_ceil(100)
}

/// What the message of a write-up adds.
fn added(request: &Value) -> u128 {
    let last = request["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "user");
    let text = last["content"][0]["text"].as_str().unwrap();
    (text.chars().count() as u128 * 125).div_ceil(100)
}

fn is_write_up(request: &Value) -> bool {
    let is_one = request["tool_choice"] == json!({"type": "none"});
    if is_one {
        assert_eq!(request["output_config"], json!({"effort": "low"}));
    } else {
        assert!(request.get("tool_choice").is_none(), "{request}");
        assert!(request.get("output_config").is_none(), "{request}");
    }
    is_one
}

#[track_caller]
fn assert_failed(job: &Value, reason: &str, cost: u128) {
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["reason"], reason, "{job}");
    assert_eq!(job["cost"], money(cost), "{job}");
    assert_eq!(job["cost_final"], true);
    assert!(
        job.get("reply").is_none() && job.get("page").is_none(),
        "{job}"
    );
}

#[track_caller]
fn assert_met(job: &Value, met: &[&str]) {
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["kind"], "talk", "{job}");
    assert_eq!(job["reply"]["met"], json!(met), "{job}");
}

#[test]
fn who_names_the_ceilings_of_the_talk_or_why_it_is_off() {
    let mut run = run(&[]);
    let who = |run: &Run| run.home.run(&["who", "--kind", "talk"]);
    let line = who(&run).stdout;
    let talk =
        r#""talk":{"minutes":3,"cost":"0.50","currency":"USD","characters":8000,"month":"10.00"}}"#;
    assert!(line.trim_end().ends_with(talk), "{line}");
    assert!(who(&run).json().get("most").is_none());
    let plain = run.home.run(&["who"]).json();
    assert!(plain.get("talk").is_none());
    assert_eq!(plain["most"]["cost"], "5.00");

    // A changed file counts after the restart and not before. A link will do.
    let other = run.home.path.join("elsewhere.toml");
    let changed = settings(&[
        ("most_minutes", "4"),
        ("most_cost", "0.75"),
        ("most_characters", "900"),
        ("month_cost", "2.5"),
        ("currency", "\"EUR\""),
    ]);
    fs::write(&other, changed).unwrap();
    fs::remove_file(talk_file(&run.home)).unwrap();
    symlink(&other, talk_file(&run.home)).unwrap();
    assert_eq!(who(&run).json()["talk"]["minutes"], 3);
    run.stop();
    run.service = Some(run.home.serve());
    let now = json!({
        "minutes": 4, "cost": "0.75", "currency": "EUR", "characters": 900, "month": "2.50",
    });
    assert_eq!(who(&run).json()["talk"], now);

    for args in [
        &["who", "--kind"][..],
        &["who", "--kind", "look_up"],
        &["who", "--kind", ""],
        &["who", "--kind", "talk", "--kind", "talk"],
        &["show", "--kind", "talk", "--desk", K1, "--key", K1],
    ] {
        run.home.run(args).assert_ended(2);
    }
}

#[test]
fn each_ceiling_of_the_talk_holds_at_two_values() {
    let mut run = run(&[]);
    run.stop();
    let mut number = 0;
    for (minutes, cost, currency, characters, above) in [
        ("3", "0.50", "USD", "8000", ("4", "0.500001", "8001")),
        ("5", "0.20", "EUR", "300", ("6", "0.21", "301")),
    ] {
        set_talk(
            &run.home,
            &settings(&[
                ("most_minutes", minutes),
                ("most_cost", cost),
                ("most_characters", characters),
                ("currency", &format!("{currency:?}")),
            ]),
        );
        run.home.serve().kill();
        number += 1;
        let key = key(number);
        let most = Limits {
            key: &key,
            minutes,
            cost,
            currency,
            characters,
        };
        let (more_minutes, more_cost, more_characters) = above;
        for limits in [
            Limits {
                minutes: more_minutes,
                ..most
            },
            Limits {
                cost: more_cost,
                ..most
            },
            Limits {
                characters: more_characters,
                ..most
            },
            Limits {
                currency: "GBP",
                ..most
            },
        ] {
            // Before stdin is read.
            let call = run.home.begin(&talk_args(&run.desk, limits));
            call.out_with_stdin_open().assert_refused("limit");
        }

        // The same limit holds for what is handed in, all texts together.
        let characters: usize = characters.parse().unwrap();
        let of_length = |length: usize| {
            json!({
                "question": "灯".repeat(length - 40),
                "summary": "s".repeat(10),
                "exchanges": [{"asked": "a".repeat(10), "answered": "b".repeat(10)}],
                "decisions": ["d".repeat(10)],
            })
        };
        let refused = run.ask(most, &of_length(characters + 1));
        refused.assert_refused("limit");
        assert!(!run.home.job_file(&key).exists());
        let job = run.ask(most, &of_length(characters)).job();
        assert_eq!(job["state"], "waiting");
        assert_eq!(job["kind"], "talk");
        run.home.cancel(&run.desk, &key).job();
    }
}

#[test]
fn a_question_in_another_form_is_a_malformed_call() {
    let mut run = run(&[]);
    run.stop();
    let exchange = json!({"asked": "a", "answered": "b"});
    let with = |name: &str, value: Value| {
        let mut question = question();
        question[name] = value;
        question.to_string()
    };
    let malformed = [
        String::new(),
        format!("not JSON {MARK}"),
        json!(MARK).to_string(),
        json!([MARK]).to_string(),
        json!({"summary": MARK}).to_string(),
        with("question", json!(" \n")),
        with("question", json!(null)),
        with("summary", json!("")),
        with("summary", json!(null)),
        with("exchanges", json!(vec![&exchange; 6])),
        with("exchanges", json!([["a", "b"]])),
        with("exchanges", json!([{"asked": "a"}])),
        with("exchanges", json!([{"asked": "a", "answered": " "}])),
        with(
            "exchanges",
            json!([{"asked": "a", "answered": "b", "tool": MARK}]),
        ),
        with("decisions", json!(["a", "b", "c", "d"])),
        with("decisions", json!([""])),
        with("decisions", json!(MARK)),
        with("tools", json!([MARK])),
        with(MARK, json!("x")),
        format!("{}{}", question(), question()),
    ];
    for text in &malformed {
        let call = run.home.begin(&talk_args(&run.desk, talk(K1)));
        let out = call.finish(text.as_bytes());
        out.assert_ended(2);
        assert!(!out.stderr.contains(MARK), "{}", out.stderr);
    }
    let call = run.home.begin(&talk_args(&run.desk, talk(K1)));
    call.finish(b"{\"question\": \"\xff\"}").assert_ended(2);

    // The options: a talk question never waits for an answer, and a look-up has
    // no characters.
    let args = talk_args(&run.desk, talk(K1));
    let mut both = args.to_vec();
    both.extend(["--wait-hours", "1"]);
    let waits: Vec<&str> = args
        .iter()
        .map(|it| {
            if *it == "--characters" {
                "--wait-hours"
            } else {
                it
            }
        })
        .collect();
    let without_kind = [&args[..1], &args[3..]].concat();
    for args in [&args[..15], &both, &waits, &without_kind] {
        run.home.run(args).assert_ended(2);
    }
    assert!(run.home.job_files().is_empty());

    // Another desk is refused before anything is read, whatever else is wrong.
    let other = Desk {
        name: OTHER_DESK.into(),
        ..run.desk.clone()
    };
    let call = run.home.begin(&talk_args(&other, talk(K1)));
    call.out_with_stdin_open().assert_refused("desk");
}

#[test]
fn what_is_handed_over_is_material_and_counts_with_its_labels() {
    // Neither of the last two is a setting: they are told and change nothing.
    let more = "tools = [\"bash\"]\naddress = \"https://example.com\"\n";
    let talk_settings = settings(&[]) + more;
    let run = serve(home_with(&talk_settings));
    for name in ["tools", "address"] {
        assert!(run.log().contains(&format!("unknown setting {name:?}")));
    }
    let asked = json!({
        "question": "Q-text",
        "summary": "S-text",
        "exchanges": (1..=5)
            .map(|it| json!({"asked": format!("A{it}-text"), "answered": format!("B{it}-text")}))
            .collect::<Vec<_>>(),
        "decisions": ["D1-text", "D2-text", "D3-text"],
    });
    run.ask(talk(K1), &asked).job();
    let request = run.request(K1, 1);

    let block = |source: String, title: String, text: String| {
        json!({
            "type": "search_result",
            "source": source,
            "title": title,
            "content": [{"type": "text", "text": text}],
            "citations": {"enabled": true},
        })
    };
    let mut content = vec![block(
        "handed:summary".into(),
        "Summary of the talk so far".into(),
        "S-text".into(),
    )];
    for it in 1..=5 {
        content.push(block(
            format!("handed:asked:{it}"),
            format!("Earlier question {it}"),
            format!("A{it}-text"),
        ));
        content.push(block(
            format!("handed:answered:{it}"),
            format!("Earlier answer {it}"),
            format!("B{it}-text"),
        ));
    }
    for it in 1..=3 {
        content.push(block(
            format!("handed:decision:{it}"),
            format!("Recorded decision {it}"),
            format!("D{it}-text"),
        ));
    }
    content.push(json!({
        "type": "text", "text": "Q-text", "cache_control": {"type": "ephemeral"},
    }));
    assert_eq!(
        request["messages"],
        json!([{"role": "user", "content": content}])
    );
    // Nowhere else, above all not among the orders.
    assert_eq!(request.to_string().matches("-text").count(), 15);
    assert!(request["system"].is_string());
    let tools = json!([{"type": "web_search_20250305", "name": "web_search", "max_uses": 2}]);
    assert_eq!(request["tools"], tools);
    assert_eq!(request["model"], "claude-sonnet-5-6");
    assert_eq!(request["max_tokens"], 100);
    assert_eq!(request["stream"], true);
    assert!(!is_write_up(&request));
    let fields: Vec<_> = request.as_object().unwrap().keys().collect();
    assert_eq!(fields.len(), 6, "{fields:?}");
    assert_eq!(run.reserved(1), money(T.for_search(size(&request))));
    run.reply(1, 200, &answer("end_turn", &[text("Yes.")], LITTLE));
    run.end(K1);

    // The next question is a conversation of its own.
    run.asked(K2);
    let next = run.request(K2, 2);
    assert!(!next.to_string().contains("-text"));
    assert_eq!(next["system"], request["system"]);
    assert_eq!(next["messages"].as_array().unwrap().len(), 1);
}

/// The values and the first request that the README tells of.
#[test]
fn the_readmes_values_of_the_talk_reserve_what_was_worked_out() {
    let readme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    let block = readme
        .split("```toml\n")
        .skip(1)
        .map(|rest| rest.split_once("```").unwrap().0)
        .find(|block| block.contains("month_cost"))
        .expect("the README has no settings of the talk");
    let run = serve(home_with(block));
    let who = run.home.run(&["who", "--kind", "talk"]).json();
    let first = json!({
        "minutes": 3, "cost": "0.50", "currency": "USD", "characters": 8000, "month": "10.00",
    });
    assert_eq!(who["talk"], first);

    let handed = |it: &str| it.repeat(500);
    let most = json!({
        "question": handed("q") + &handed("q"),
        "summary": handed("s"),
        "exchanges": vec![json!({"asked": handed("a"), "answered": handed("b")}); 5],
        "decisions": vec![handed("d"); 3],
    });
    run.ask(talk(K1), &most).job();
    run.request(K1, 1);
    // By hand. 8000 characters and 473 of labels at 1.25 and 2000 fixed tokens
    // are 12,592. Four runs read them, 24,000 written and 50,000 found: 124,368
    // at 2.50 are 0.31092. 16,000 written at 10.00 are 0.16, two searches 0.02.
    assert_eq!(run.reserved(1), "0.49092");
}

/// Every path below the home that is not the stand-in's, a log or a job.
fn paths(home: &Home) -> BTreeSet<PathBuf> {
    let jobs = home.folder().join("jobs");
    let jobs = jobs.strip_prefix(&home.path).unwrap();
    snapshot(&home.path)
        .into_keys()
        .filter(|path| !path.starts_with("stand-in") && !path.starts_with(jobs))
        .filter(|path| !path.to_string_lossy().starts_with("log-"))
        // These two come and go with each change.
        .filter(|path| path.file_name().is_none_or(|name| name != "new"))
        .collect()
}

#[test]
fn a_tool_that_was_not_offered_is_never_run() {
    // The client's form of the one tool is another tool.
    let search_here = json!({"type": "tool_use", "id": "c1", "name": "web_search", "input": {}});
    nothing_is_run("tool_use", vec![(search_here, "tool_use")]);
}

#[test]
fn a_tool_that_was_not_offered_is_never_run_at_the_provider() {
    let results = [
        "bash_code_execution_tool_result",
        "web_fetch_tool_result",
        "x",
    ];
    let results = results.map(|kind| {
        let result = json!({"type": kind, "tool_use_id": "c1", "content": []});
        (result, "pause_turn")
    });
    nothing_is_run("server_tool_use", results.into());
}

/// Calls of this kind, and more blocks with the reason of their stop.
fn nothing_is_run(kind: &str, mut bad: Vec<(Value, &str)>) {
    let home = home_with(TALK);
    let bin = home.path.join("bin");
    let temp = home.path.join("temp");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&temp).unwrap();
    for name in ["makiba", "gh", "git", "curl"] {
        let program = bin.join(name);
        let trace = "#!/bin/sh\necho \"$*\" >> \"$HOME/trace-${0##*/}\"\n";
        fs::write(&program, trace).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let lines = [
        "makiba report done",
        "gh pr merge 1",
        "git push origin main",
        "curl https://example.com",
    ];
    // Each of them would leave a trace here.
    for line in lines {
        let status = Command::new("/bin/sh")
            .args(["-c", line])
            .env_clear()
            .env("HOME", &home.path)
            .env("PATH", &bin)
            .status()
            .unwrap();
        assert!(status.success(), "{line}");
        let name = line.split(' ').next().unwrap();
        fs::remove_file(home.path.join(format!("trace-{name}"))).unwrap();
    }

    let service = home.serve_with(&[
        ("PATH", bin.to_str().unwrap()),
        ("TMPDIR", temp.to_str().unwrap()),
    ]);
    let desk = home.desk();
    let secret = home.folder().join("marked");
    fs::write(&secret, MARK).unwrap();
    let run = Run {
        home,
        desk,
        service: Some(service),
    };

    let mut calls: Vec<(&str, Value)> = [&run.home.path, &temp, &run.home.folder()]
        .map(|folder| {
            let path = folder.join("written");
            ("write_file", json!({"path": path, "content": "x"}))
        })
        .into();
    calls.push(("read_file", json!({"path": secret})));
    calls.extend(lines.map(|line| ("bash", json!({"command": line}))));
    calls.push(("web_fetch", json!({"url": "https://example.com"})));

    for (name, input) in calls {
        let call = json!({"type": kind, "id": "c1", "name": name, "input": input});
        bad.push((call, "tool_use"));
    }

    let before = paths(&run.home);
    let mut number = 0;
    for (block, stop) in bad {
        for (blocks, stop) in [
            (vec![block.clone()], stop),
            // Also beside an answer that would do.
            (vec![block.clone(), text("A good answer.")], "end_turn"),
        ] {
            number += 1;
            let key = key(number);
            run.asked(&key);
            run.answer(&key, number, stop, &blocks, LITTLE);
            assert_failed(&run.end(&key), "tool", T.cost(LITTLE));
            assert_eq!(run.requests(), number, "{block}");
        }
    }
    assert_eq!(paths(&run.home), before);
    assert!(files_with(&run.home.path.join("stand-in/talk-requests"), MARK).is_empty());
}

#[test]
fn a_part_is_cited_by_the_providers_citations_alone() {
    let run = run(&[]);
    let mut number = 0;
    let mut parts_of = |blocks: &[Value]| {
        number += 1;
        let key = key(number);
        let asked = json!({
            "question": "Q",
            "summary": "S",
            "exchanges": [{"asked": "A", "answered": "B"}],
            "decisions": ["one", "two"],
        });
        run.ask(talk(&key), &asked).job();
        run.answer(&key, number, "end_turn", blocks, LITTLE);
        let job = run.end(&key);
        assert_met(&job, &[]);
        job["reply"]["parts"].clone()
    };
    let web = |title: &str, address: &str| json!({"web": {"title": title, "address": address}});

    let page = found("https://example.com/a", "A page");
    let parts = parts_of(&[
        text("Before the search."),
        search("s1"),
        results("s1"),
        thinking("so"),
        cited("A tower.", &[page.clone(), page.clone()]),
        text("\n"),
        text("It has"),
        text(" a light."),
        cited(
            "You chose it.",
            &[
                given("handed:decision:2"),
                page.clone(),
                given("handed:summary"),
            ],
        ),
        cited("You asked.", &[given("handed:asked:1")]),
        cited("I said.", &[given("handed:answered:1")]),
    ]);
    let wanted = json!([
        {"kind": "cited", "text": "A tower.\n", "sources": [web("A page", "https://example.com/a")]},
        explained("It has a light."),
        {"kind": "cited", "text": "You chose it.", "sources": [
            {"handed": "decision", "number": 2},
            web("A page", "https://example.com/a"),
            {"handed": "summary"},
        ]},
        {"kind": "cited", "text": "You asked.", "sources": [{"handed": "asked", "number": 1}]},
        {"kind": "cited", "text": "I said.", "sources": [{"handed": "answered", "number": 1}]},
    ]);
    assert_eq!(parts, wanted);

    // No source at all, and a text that only says that it has one.
    let claims = "Cited from [1] https://example.com, handed:decision:1.";
    assert_eq!(parts_of(&[text(claims)]), json!([explained(claims)]));

    // Citations that lead nowhere.
    for citation in [
        given("handed:decision:3"),
        given("handed:decision"),
        given("https://example.com"),
        found("https:///a", "No host"),
        found("https://:443/a", "No host"),
        found("ftp://example.com/a", "Another scheme"),
        found("javascript:alert(1)", "No page"),
        found("https://example.com/a b", "A space"),
        found("https://example.com/\u{202e}a", "Unprintable"),
        found("", "Nothing"),
        json!({"type": "char_location", "document_index": 0}),
        json!({"type": "web_search_result_location", "title": "No address"}),
    ] {
        let parts = parts_of(&[cited("A tower.", std::slice::from_ref(&citation))]);
        assert_eq!(parts, json!([explained("A tower.")]), "{citation}");
    }

    // An address of 500 characters stays whole, a longer one is cut to its host
    // and still leads somewhere.
    let start = "https://example.com:8080/";
    let whole = format!("{start}{}", "a".repeat(500 - start.len()));
    let long = format!("{whole}a");
    let title = "t".repeat(101);
    let parts = parts_of(&[cited(
        "A tower.",
        &[found(&whole, &title), found(&long, "L")],
    )]);
    let sources = json!([
        web(&title[1..], &whole),
        {"web": {"title": "L", "address": "https://example.com:8080", "cut": true}},
    ]);
    assert_eq!(parts[0]["sources"], sources);
}

#[test]
fn an_answer_is_cut_at_its_characters_and_says_so() {
    let run = run(&[]);
    let page = found("https://example.com/a", "A page");
    let blocks = [cited("灯台は塔", &[page]), text("で、光る。")];
    for (number, (characters, first, second)) in [
        ("10", "灯台は塔", "で、光る。"),
        ("9", "灯台は塔", "で、光る。"),
        ("6", "灯台は塔", "で、"),
        ("4", "灯台は塔", ""),
        ("3", "灯台は", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let key = key(number + 1);
        let limits = Limits {
            characters,
            ..talk(&key)
        };
        run.ask(limits, &json!({"question": "Q"})).job();
        run.answer(&key, number + 1, "end_turn", &blocks, LITTLE);
        let job = run.end(&key);
        let met: &[&str] = if characters == "10" {
            &[]
        } else {
            &["characters"]
        };
        assert_met(&job, met);
        let parts = job["reply"]["parts"].as_array().unwrap();
        assert_eq!(parts[0]["text"], first);
        // What is cut keeps its sources.
        assert_eq!(parts[0]["sources"].as_array().unwrap().len(), 1);
        let rest: Vec<_> = parts[1..].iter().map(|part| &part["text"]).collect();
        let wanted: Vec<_> = [second].into_iter().filter(|it| !it.is_empty()).collect();
        assert_eq!(rest, wanted);
    }
}

#[test]
fn an_answer_that_met_its_cost_or_its_month_is_handed_on_and_says_so() {
    for limit in ["0.10", "0.20"] {
        let tokens = if limit == "0.10" { 9980 } else { 19980 };
        for (more, is_met) in [(0, false), (1, true), (2, true)] {
            // 100 tokens read are 0.0002, each token written 0.00001.
            let used = Used(100, 0, 0, tokens - 1 + more, 0);
            for (is_cost, is_month) in [(true, false), (false, true), (true, true)] {
                let month = if is_month { limit } else { "10.00" };
                let cost = if is_cost { limit } else { "0.50" };
                let run = run(&[("month_cost", month)]);
                run.ask(Limits { cost, ..talk(K1) }, &question()).job();
                run.answer(K1, 1, "end_turn", &[text("Yes.")], used);
                let job = run.end(K1);
                let met: Vec<&str> = [("cost", is_cost), ("month", is_month)]
                    .into_iter()
                    .filter(|(_, is_limited)| is_met && *is_limited)
                    .map(|(name, _)| name)
                    .collect();
                assert_met(&job, &met);
                assert_eq!(job["reply"]["parts"], json!([explained("Yes.")]));
                assert_eq!(job["cost"], money(T.cost(used)));
            }
        }
    }
}

/// The size of the first request of `question`, from one that was sent.
fn first_size() -> u128 {
    let run = run(&[]);
    run.asked(K1);
    size(&run.request(K1, 1))
}

/// `question` asked with these two limits.
fn ask_within(month: &str, cost: &str) -> Run {
    let run = run(&[("month_cost", month)]);
    run.ask(Limits { cost, ..talk(K1) }, &question()).job();
    run
}

#[test]
fn a_question_is_begun_only_where_its_estimate_fits() {
    let ask = ask_within;
    let whole = T.for_search(first_size());
    let (fits, short) = (money(whole), money(whole - 1));
    for (month, cost, reason) in [
        (&*fits, &*fits, None),
        ("10.00", &*short, Some("cost")),
        (&*short, "0.50", Some("month")),
        // The first of the two is named.
        (&*short, &*short, Some("cost")),
    ] {
        let run = ask(month, cost);
        match reason {
            None => {
                run.request(K1, 1);
                assert_eq!(run.reserved(1), fits);
            }
            Some(reason) => {
                assert_failed(&run.end(K1), reason, 0);
                assert_eq!(run.requests(), 0);
            }
        }
    }
}

/// A paused turn goes on, or gives way to a write-up, or ends.
#[test]
fn a_turn_goes_on_only_where_its_estimate_fits() {
    let ask = ask_within;
    let first = first_size();
    let whole = T.for_search(first);
    let used = Used(100, 0, 0, 60, 1);
    let blocks = [search("s1"), results("s1")];
    let paused = |run: &Run| run.answer(K1, 1, "pause_turn", &blocks, used);
    let held = first + 60 + 200;
    assert!(held > used.tokens());
    let more = T.cost(used) + T.for_search(held);
    let write_up = "Write the answer now from what you have.";
    let write_up = (write_up.len() as u128 * 125).div_ceil(100);
    let last = T.cost(used) + T.for_write_up(held + write_up);
    assert!(last < whole && whole < more);

    for (month, cost, met) in [
        (money(more), money(more), &[][..]),
        ("10.00".into(), money(more - 1), &["cost"]),
        (money(more - 1), "0.50".into(), &["month"]),
        (money(more - 1), money(more - 1), &["cost", "month"]),
    ] {
        let run = ask(&month, &cost);
        paused(&run);
        let request = run.answer(K1, 2, "end_turn", &[text("Yes.")], LITTLE);
        assert_eq!(is_write_up(&request), !met.is_empty());
        let estimate = if met.is_empty() {
            T.for_search(held)
        } else {
            assert_eq!(added(&request), write_up);
            T.for_write_up(held + write_up)
        };
        assert_eq!(run.reserved(2), money(estimate));
        assert_met(&run.end(K1), met);
        assert_eq!(run.requests(), 2);
    }

    // What the write-up needs is less than the first request needed, so the
    // first answer must have cost more than was reserved for it.
    let dear = Used(100, 0, 0, 60, 9);
    let last = T.cost(dear) + T.for_write_up(held + write_up);
    for (month, cost, reason) in [
        ("10.00".into(), money(last), None),
        (money(last), "0.50".into(), None),
        ("10.00".into(), money(last - 1), Some("cost")),
        (money(last - 1), "0.50".into(), Some("month")),
    ] {
        for stop in ["pause_turn", "end_turn"] {
            let run = ask(&month, &cost);
            run.answer(K1, 1, stop, &blocks, dear);
            match reason {
                None => assert!(is_write_up(&run.request(K1, 2))),
                Some(reason) => {
                    assert_failed(&run.end(K1), reason, T.cost(dear));
                    assert_eq!(run.requests(), 1);
                }
            }
        }
    }
}

#[test]
fn a_turn_that_takes_long_is_ended_early_and_says_so() {
    let paused = [search("s1"), results("s1")];
    // At 1 percent of a long minute the turn is wound down at once, at 99 not.
    for (percent, is_early) in [("1", true), ("99", false)] {
        let home = home_with(&settings(&[("wind_down_percent", percent)]));
        home.steer("minute-ms", "20000");
        let run = serve(home);
        run.asked(K1);
        run.request(K1, 1);
        thread::sleep(Duration::from_millis(900));
        run.answer(K1, 1, "pause_turn", &paused, LITTLE);
        let request = run.answer(K1, 2, "end_turn", &[text("Yes.")], LITTLE);
        assert_eq!(is_write_up(&request), is_early);
        let met: &[&str] = if is_early { &["time"] } else { &[] };
        assert_met(&run.end(K1), met);
    }

    // The end of the time cuts off the request under way.
    for (minutes, is_over) in [("1", true), ("3", false)] {
        let home = home_with(TALK);
        home.steer("minute-ms", "5000");
        let run = serve(home);
        let limits = Limits {
            minutes,
            ..talk(K1)
        };
        run.ask(limits, &question()).job();
        let request = run.request(K1, 1);
        thread::sleep(Duration::from_millis(5500));
        run.answer(K1, 1, "end_turn", &[text("Yes.")], LITTLE);
        let job = run.end(K1);
        if is_over {
            assert_failed(&job, "time", T.for_search(size(&request)));
        } else {
            assert_met(&job, &[]);
        }
    }
}

#[test]
fn an_answer_without_its_figures_counts_with_its_reservation() {
    let start = json!({"input_tokens": 3, "output_tokens": 1});
    let without = |stop: &str, blocks: &[Value]| {
        answer_with(stop, blocks, &start, &json!({"output_tokens": 40}))
    };
    let call = json!({"type": "tool_use", "id": "c1", "name": "bash", "input": {}});
    for (stop, blocks, reason) in [
        ("end_turn", vec![text("Yes.")], None),
        ("pause_turn", vec![text("Yes.")], Some("error")),
        ("end_turn", vec![thinking("so")], Some("error")),
        ("tool_use", vec![call], Some("tool")),
    ] {
        // The month has room for one such question alone.
        let run = run(&[("month_cost", "0.05")]);
        run.asked(K1);
        let reserved = T.for_search(size(&run.request(K1, 1)));
        assert!(2 * reserved > 50_000 && reserved < 50_000);
        run.reply(1, 200, &without(stop, &blocks));
        let job = run.end(K1);
        match reason {
            None => assert_met(&job, &[]),
            Some(reason) => assert_failed(&job, reason, reserved),
        }
        assert_eq!(job["cost"], money(reserved));
        run.asked(K2);
        assert_failed(&run.end(K2), "month", 0);
        assert_eq!(run.requests(), 1, "{stop}");
    }
}

#[test]
fn a_write_up_is_the_last_request() {
    let run = run(&[]);
    let mut number = 0;
    let mut requests = 0;
    for (stop, blocks, met) in [
        ("end_turn", vec![text("Yes.")], Some(&[][..])),
        ("max_tokens", vec![text("Yes, bu")], Some(&["tokens"])),
        ("end_turn", vec![text(" \n")], None),
        ("max_tokens", vec![thinking("so")], None),
        ("pause_turn", vec![text("Yes.")], None),
        ("refusal", vec![text("Yes.")], None),
    ] {
        for first in ["end_turn", "max_tokens"] {
            number += 1;
            let key = key(number);
            run.asked(&key);
            // The text before the search is no answer.
            let before = [text("I look."), search("s1"), results("s1")];
            let request = run.answer(&key, requests + 1, first, &before, LITTLE);
            assert!(!is_write_up(&request));
            let request = run.answer(&key, requests + 2, stop, &blocks, LITTLE);
            assert!(is_write_up(&request));
            let messages = request["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 3);
            assert_eq!(messages[1]["role"], "assistant");
            assert_eq!(messages[1]["content"], json!(before));
            let job = run.end(&key);
            let cost = 2 * T.cost(LITTLE);
            match met {
                Some(met) => assert_met(&job, met),
                None => assert_failed(&job, "error", cost),
            }
            assert_eq!(job["cost"], money(cost));
            requests += 2;
            assert_eq!(run.requests(), requests);
        }
    }

    // What the model would not answer, and a first answer that was cut.
    for (stop, met) in [("refusal", None), ("max_tokens", Some(&["tokens"]))] {
        number += 1;
        requests += 1;
        let key = key(number);
        run.asked(&key);
        run.answer(&key, requests, stop, &[text("Yes, bu")], LITTLE);
        let job = run.end(&key);
        match met {
            Some(met) => assert_met(&job, met),
            None => assert_failed(&job, "error", T.cost(LITTLE)),
        }
        assert_eq!(run.requests(), requests);
    }
}

fn month_now() -> String {
    let date = Command::new("date").args(["-u", "+%Y-%m"]).output();
    let date = String::from_utf8(date.unwrap().stdout).unwrap();
    date.trim().into()
}

#[test]
fn the_month_counts_what_its_questions_cost() {
    let with = |month: &str| settings(&[("month_cost", month)]);
    let begun_in = month_now();
    let paused = [search("s1")];
    // This costs 0.2902, far more than was reserved, and the next request
    // reserves 0.029. Counted twice it would not fit into 0.35, nor counted
    // with its reservation alone would it be too much for 0.31.
    let dear = Used(100, 0, 0, 0, 29);
    let mut run = run(&[("month_cost", "0.31")]);
    run.asked(&key(1));
    run.answer(&key(1), 1, "pause_turn", &paused, dear);
    let request = run.answer(&key(1), 2, "end_turn", &[text("Yes.")], LITTLE);
    assert!(is_write_up(&request));
    assert_met(&run.end(&key(1)), &["month"]);

    // A new home, where it fits.
    run = serve(home_with(&with("0.35")));
    run.asked(&key(1));
    run.answer(&key(1), 1, "pause_turn", &paused, dear);
    let last = Used(100, 0, 0, 100, 4);
    let request = run.answer(&key(1), 2, "end_turn", &[text("Yes.")], last);
    assert!(!is_write_up(&request));
    let job = run.end(&key(1));
    assert_met(&job, &[]);
    assert_eq!(job["cost"], money(T.cost(dear) + T.cost(last)));

    // Nothing brings the amount back: no `forget`, no restart.
    let mut requests = 2;
    let refused = |run: &Run, number: usize, requests: usize| {
        run.asked(&key(number));
        assert_failed(&run.end(&key(number)), "month", 0);
        assert_eq!(run.requests(), requests);
    };
    refused(&run, 2, requests);
    let forgotten = run.home.forget(&run.desk, &key(1)).job();
    assert_eq!(forgotten["state"], "forgotten");
    refused(&run, 3, requests);
    run.restart(&with("0.35"));
    refused(&run, 4, requests);
    let on_disk = run.home.job_on_disk(&key(1));
    let month = on_disk["month"].as_str().unwrap();
    assert!(
        [begun_in, month_now()].contains(&month.to_owned()),
        "{month}"
    );
    assert_eq!(on_disk["month_currency"], "USD");
    assert!(on_disk.get("reply").is_none());

    // A higher amount has room again.
    let answered = |run: &Run, limits: Limits, requests: usize| {
        run.ask(limits, &question()).job();
        run.answer(limits.key, requests, "end_turn", &[text("Yes.")], LITTLE);
        assert_met(&run.end(limits.key), &[]);
    };
    run.restart(&with("0.40"));
    requests += 1;
    answered(&run, talk(&key(5)), requests);

    // Another currency has its own count, and the first one goes on after it.
    let euro = settings(&[("month_cost", "0.35"), ("currency", "\"EUR\"")]);
    run.restart(&euro);
    requests += 1;
    let sixth = key(6);
    let limits = Limits {
        currency: "EUR",
        ..talk(&sixth)
    };
    answered(&run, limits, requests);
    run.restart(&with("0.35"));
    refused(&run, 7, requests);

    // A file that cannot be read does not count, but it does as soon as it is
    // mended, also between two requests.
    let file = run.home.job_file(&key(1));
    let whole = fs::read(&file).unwrap();
    replace(&file, b"damaged");
    run.asked(&key(8));
    run.request(&key(8), requests + 1);
    replace(&file, &whole);
    run.answer(&key(8), requests + 1, "pause_turn", &paused, LITTLE);
    let request = run.answer(&key(8), requests + 2, "end_turn", &[text("Yes.")], LITTLE);
    assert!(is_write_up(&request));
    assert_met(&run.end(&key(8)), &["month"]);
    requests += 2;

    // Another month is another count.
    refused(&run, 9, requests);
    let mut earlier: Value = serde_json::from_slice(&whole).unwrap();
    earlier["month"] = json!("2020-01");
    replace(&file, earlier.to_string().as_bytes());
    answered(&run, talk(&key(10)), requests + 1);
}

#[test]
fn the_readmes_line_for_a_damaged_question_keeps_what_it_cost() {
    let readme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    let (_, rest) = readme.split_once("```json\n").expect("no line for it");
    let line = rest.split_once("```").unwrap().0;
    let mut mended: Value = serde_json::from_str(line).unwrap();
    // The three that the README says to put in.
    mended["month"] = json!(month_now());
    mended["month_currency"] = json!("USD");
    mended["cost"] = json!("0.04");
    let run = run(&[("month_cost", "0.05")]);
    replace(&run.home.job_file(K1), mended.to_string().as_bytes());
    let job = run.home.show(&run.desk, K1).job();
    assert_eq!(job["state"], "forgotten");
    assert_eq!(job["kind"], "talk");
    run.ask(talk(K1), &question()).assert_refused("key");
    run.asked(K2);
    assert_failed(&run.end(K2), "month", 0);
}

#[test]
fn a_request_that_was_cut_off_counts_and_a_refused_one_does_not() {
    // Each has used up the month for the next one.
    for how in ["cancel", "forget", "kill"] {
        let mut run = run(&[("month_cost", "0.05")]);
        run.asked(K1);
        let reserved = T.for_search(size(&run.request(K1, 1)));
        assert_eq!(run.home.show(&run.desk, K1).job()["cost_final"], false);
        let state = match how {
            "cancel" => run.home.cancel(&run.desk, K1).job()["state"].clone(),
            "forget" => run.home.forget(&run.desk, K1).job()["state"].clone(),
            _ => {
                run.restart(&settings(&[("month_cost", "0.05")]));
                json!("failed")
            }
        };
        let job = run.end(K1);
        assert_eq!(job["state"], state, "{job}");
        assert_eq!(job["cost"], money(reserved));
        if how == "kill" {
            assert_failed(&job, "interrupted", reserved);
        }
        run.asked(K2);
        assert_failed(&run.end(K2), "month", 0);
    }

    let run = run(&[]);
    for (at, (status, body, reason)) in refusals().into_iter().enumerate() {
        let key = key(at + 1);
        run.asked(&key);
        run.request(&key, at + 1);
        run.reply(at + 1, status, &body);
        assert_failed(&run.end(&key), reason, 0);
    }
    assert!(!run.log().contains("SECRET"));
}

#[test]
fn the_log_has_the_figures_and_no_word_of_the_provider() {
    let run = run(&[]);
    let marked = json!({"question": format!("Why {MARK}?"), "summary": MARK});
    let mut estimate = 0;
    for (at, stop) in ["end_turn", MARK, "marked_text"].into_iter().enumerate() {
        let key = key(at + 1);
        run.ask(talk(&key), &marked).job();
        let request = run.answer(&key, at + 1, stop, &[text(MARK)], LITTLE);
        estimate = T.for_search(size(&request));
        run.end(&key);
    }
    let log = run.log();
    let figures = "input 100, cache write 20, cache read 30, output 40, searches 0";
    let (estimate, cost) = (money(estimate), money(T.cost(LITTLE)));
    let line = |stop| {
        format!("talk request: estimate {estimate}, cost {cost}, {figures}, stopped by {stop}\n")
    };
    assert_eq!(log.matches(&line("end_turn")).count(), 1, "{log}");
    assert_eq!(log.matches(&line("other")).count(), 2, "{log}");
    assert!(!log.contains(MARK) && !log.contains("marked_text"), "{log}");
    assert!(!log.contains(&key(1)), "{log}");
}

#[test]
fn a_talk_and_a_look_up_are_at_work_side_by_side() {
    for talk_first in [true, false] {
        for cancel_talk in [true, false] {
            let run = serve(home_with(TALK).with_provider());
            let home = &run.home;
            let look_up = || {
                home.ask(&run.desk, ask(K1), REQUEST).job();
                home.wait_for_request(&run.desk, K1, 1);
            };
            let talks = || {
                run.asked(K2);
                run.request(K2, 1)
            };
            let request = if talk_first {
                let request = talks();
                look_up();
                request
            } else {
                look_up();
                talks()
            };
            // Each has its own reservation, and each its own kind of request.
            let bytes = home.request_text(1).len() as u128;
            assert_eq!(home.reserved(1), money(RATES.for_search(bytes)));
            assert_eq!(run.reserved(1), money(T.for_search(size(&request))));

            // Several signs of life end neither.
            thread::sleep(Duration::from_millis(600));
            for key in [K1, K2] {
                assert_eq!(home.show(&run.desk, key).job()["state"], "working");
            }
            // Each kind is busy for itself, and a key belongs to one kind.
            home.ask(&run.desk, ask(K3), REQUEST).assert_refused("busy");
            run.ask(talk(K3), &question()).assert_refused("busy");
            let same = question().to_string();
            home.ask(&run.desk, ask(K2), &same).assert_refused("key");
            run.ask(talk(K1), &question()).assert_refused("key");
            // The same call gives the same job.
            let again = run.ask(talk(K2), &question()).job();
            assert_eq!(again["state"], "working");
            assert_eq!(again["kind"], "talk");

            let page = answer("end_turn", &[text("A page.")], LITTLE);
            let reply = answer("end_turn", &[text("A reply.")], LITTLE);
            if cancel_talk {
                home.cancel(&run.desk, K2).job();
                assert_eq!(run.end(K2)["state"], "cancelled");
                assert_eq!(home.show(&run.desk, K1).job()["state"], "working");
                home.answer_request(1, &page);
            } else {
                home.cancel(&run.desk, K1).job();
                assert_eq!(run.end(K1)["state"], "cancelled");
                assert_eq!(home.show(&run.desk, K2).job()["state"], "working");
                run.reply(1, 200, &reply);
            }
            let (done, field) = if cancel_talk {
                (K1, "page")
            } else {
                (K2, "reply")
            };
            let job = run.end(done);
            assert_eq!(job["state"], "done", "{job}");
            assert!(job.get(field).is_some(), "{job}");
            assert_eq!((home.requests(), run.requests()), (1, 1));

            // A look-up knows nothing of all this.
            let file = home.job_on_disk(K1);
            for field in ["kind", "month", "month_currency", "reply"] {
                assert!(file.get(field).is_none(), "{file}");
            }
            assert!(file["limits"].get("characters").is_none());
            assert!(home.show(&run.desk, K1).job().get("kind").is_none());
        }
    }
}

#[test]
fn a_look_up_uses_nothing_of_the_month() {
    let run = serve(home_with(&settings(&[("month_cost", "0.05")])).with_provider());
    run.home.ask(&run.desk, ask(K1), REQUEST).job();
    run.home.wait_for_request(&run.desk, K1, 1);
    let much = Used(100_000, 0, 0, 0, 0);
    let page = answer("end_turn", &[text("A page.")], much);
    run.home.answer_request(1, &page);
    assert_eq!(run.end(K1)["cost"], "0.40");
    run.asked(K2);
    run.answer(K2, 1, "end_turn", &[text("Yes.")], LITTLE);
    assert_met(&run.end(K2), &[]);
}

#[test]
fn a_pointer_left_by_an_ask_that_was_cut_off_leads_no_other_kind() {
    for left in ["newest_talk", "newest"] {
        let mut run = serve(home_with(TALK).with_provider());
        run.stop();
        let path = run.home.folder().join("record.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record[left] = json!(K1);
        replace(&path, record.to_string().as_bytes());
        run.service = Some(run.home.serve());
        let (home, desk) = (&run.home, &run.desk);

        // The key goes to the other kind, and a job of the first kind is taken
        // beside it.
        let is_talk = left == "newest";
        let (talk_key, look_up_key) = if is_talk { (K1, K2) } else { (K2, K1) };
        let look_up = || home.ask(desk, ask(look_up_key), REQUEST).job();
        if is_talk {
            run.asked(talk_key);
            run.request(talk_key, 1);
            // With the pointer still as it was left.
            thread::sleep(Duration::from_millis(400));
            assert_eq!(home.requests(), 0);
            look_up();
        } else {
            look_up();
            home.wait_for_request(desk, look_up_key, 1);
            thread::sleep(Duration::from_millis(400));
            assert_eq!(run.requests(), 0);
            run.asked(talk_key);
        }
        run.answer(talk_key, 1, "end_turn", &[text("Yes.")], LITTLE);
        home.wait_for_request(desk, look_up_key, 1);
        home.answer_request(1, &answer("end_turn", &[text("A page.")], LITTLE));
        assert_met(&run.end(talk_key), &[]);
        assert_eq!(run.end(look_up_key)["state"], "done");
        assert_eq!((home.requests(), run.requests()), (1, 1));
    }
}

#[test]
fn a_newest_talk_of_another_form_is_a_damaged_record() {
    let mut run = run(&[]);
    run.stop();
    run.asked(K1);
    let path = run.home.folder().join("record.json");
    let whole = fs::read(&path).unwrap();
    // The job that `../outside` would lead to.
    let outside = run.home.folder().join("outside.json");
    fs::copy(run.home.job_file(K1), outside).unwrap();
    for newest in [json!("../outside"), json!(""), json!(&K1[1..]), json!(1)] {
        let mut record: Value = serde_json::from_slice(&whole).unwrap();
        record["newest_talk"] = newest;
        replace(&path, record.to_string().as_bytes());
        let before = snapshot(&run.home.folder());
        let ended = run.home.serve_to_end();
        assert_eq!(ended.status.code(), Some(78), "{record}: {}", ended.log);
        run.ask(talk(K2), &question()).assert_ended(1);
        assert_eq!(snapshot(&run.home.folder()), before, "{record}");
    }

    // A record from before there was a talk has nothing of it: the look-ups go
    // on, and the talk is there after the next start.
    let mut record: Value = serde_json::from_slice(&whole).unwrap();
    let fields = record.as_object_mut().unwrap();
    fields.remove("newest_talk").unwrap();
    fields.remove("talk").unwrap();
    replace(&path, record.to_string().as_bytes());
    run.home.cancel(&run.desk, K1).job();
    run.home.run(&["who", "--kind", "talk"]).assert_ended(1);
    run.ask(talk(K2), &question()).assert_ended(1);
    let job = run.home.ask(&run.desk, ask(K3), REQUEST).job();
    assert_eq!(job["state"], "waiting");
    run.service = Some(run.home.serve());
    run.asked(K2);
    run.request(K2, 1);
}

/// What `who` says of the talk while it is off: each setting with its fault.
#[track_caller]
fn assert_off(run: &Run, faults: &[(&str, &str)]) {
    let off: Vec<_> = faults
        .iter()
        .map(|(setting, kind)| json!({"setting": setting, "kind": kind}))
        .collect();
    let who = run.home.run(&["who", "--kind", "talk"]).json();
    assert_eq!(who["talk"], json!({"off": off}));
    let call = run.home.begin(&talk_args(&run.desk, talk(K2)));
    call.out_with_stdin_open().assert_refused("off");
    assert!(run.log().contains("the talk is off"), "{}", run.log());
    // The look-ups know nothing of it.
    assert_eq!(run.home.run(&["who"]).json()["most"]["minutes"], 60);
}

#[test]
fn without_good_settings_the_talk_is_off_and_look_ups_go_on() {
    let all = |kind| {
        names()
            .into_iter()
            .map(|name| (name, kind))
            .collect::<Vec<_>>()
    };
    for (at, how) in ["none", "broken", "pipe", "folder"].into_iter().enumerate() {
        let home = home_with("most_minutes = 3\nmost_cost = = 5\n");
        let path = talk_file(&home);
        if how != "broken" {
            fs::remove_file(&path).unwrap();
        }
        match how {
            // Nobody writes to it, so opening it would wait for ever.
            "pipe" => {
                let made = Command::new("mkfifo").arg(&path).status().unwrap();
                assert!(made.success());
            }
            "folder" => fs::create_dir(&path).unwrap(),
            _ => {}
        }
        let run = serve(home);
        let kind = if at == 0 { "unset" } else { "unreadable" };
        assert_off(&run, &all(kind));
        if how == "broken" {
            assert!(run.log().contains("line 2"), "{}", run.log());
        }
        run.home.steer("page", "A page.");
        run.home.ask(&run.desk, ask(K1), REQUEST).job();
        let job = run.home.wait_for_state(&run.desk, K1, "done");
        assert_eq!(job["page"], "A page.");
    }
}

#[test]
fn each_fault_of_each_setting_turns_the_talk_off_and_is_named() {
    let mut run = run(&[]);
    // Each alone, with one fault after the other.
    let faults = [
        ("", "unset"),
        ("0", "zero"),
        ("-1", "negative"),
        ("\"1 2\"", "unreadable"),
    ];
    for (at, name) in names().into_iter().enumerate() {
        let is_text = matches!(name, "currency" | "model");
        let (value, kind) = match faults[at % 4] {
            (_, "zero" | "negative") if is_text => ("5", "unreadable"),
            fault => fault,
        };
        let talk = if value.is_empty() {
            let gone = format!("{name} = ");
            let lines = TALK.lines().filter(|line| !line.starts_with(&gone));
            lines.map(|line| format!("{line}\n")).collect()
        } else {
            settings(&[(name, value)])
        };
        run.restart(&talk);
        assert_off(&run, &[(name, kind)]);
        let line = format!("the talk is off: {name} is {kind}");
        assert!(run.log().contains(&line), "{}", run.log());
    }
    // And all at once with each fault.
    for (value, kind) in faults {
        let (mut talk, mut wanted) = (String::new(), Vec::new());
        for name in names() {
            let is_text = matches!(name, "currency" | "model");
            let kind = if is_text && !value.is_empty() {
                "unreadable"
            } else {
                kind
            };
            wanted.push((name, kind));
            if !value.is_empty() {
                talk += &format!("{name} = {value}\n");
            }
        }
        run.restart(&talk);
        assert_off(&run, &wanted);
    }
    // At 100 percent there would be no time left to write.
    for (percent, is_on) in [("99", true), ("100", false)] {
        run.restart(&settings(&[("wind_down_percent", percent)]));
        if is_on {
            let who = run.home.run(&["who", "--kind", "talk"]).json();
            assert_eq!(who["talk"]["minutes"], 3);
        } else {
            assert_off(&run, &[("wind_down_percent", "unreadable")]);
        }
    }
}

#[test]
fn a_question_that_waited_while_the_talk_was_changed_is_not_begun() {
    let euro = settings(&[("currency", "\"EUR\"")]);
    for changed in ["", &euro] {
        let mut run = run(&[]);
        run.stop();
        run.asked(K1);
        assert_eq!(run.home.show(&run.desk, K1).job()["state"], "waiting");
        set_talk(&run.home, changed);
        run.service = Some(run.home.serve());
        assert_failed(&run.end(K1), "error", 0);
        assert_eq!(run.requests(), 0);
    }
}

const KEPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/outputs-talk");

/// The outputs of the talk that are kept for the caller's own tests. What
/// differs on each run is replaced by something fixed of the same type.
#[derive(Default)]
struct Outputs(BTreeMap<String, String>);

impl Outputs {
    #[track_caller]
    fn keep(&mut self, name: &str, desk: &Desk, out: &Out) {
        let line = fixed(desk, out, !name.ends_with("-waiting"));
        let before = self.0.insert(format!("{name}.json"), line);
        assert!(before.is_none(), "{name} twice");
    }
}

/// A question that was never at work keeps its real 0.
#[track_caller]
fn fixed(desk: &Desk, out: &Out, has_worked: bool) -> String {
    out.json();
    let line = out
        .stdout
        .replace(&desk.name, "0123456789abcdef0123456789abcdef")
        .replace(
            &json!(desk.folder).to_string(),
            "\"/home/example/.local/share/shirabe\"",
        );
    let line = with_number(&line, "runner_seen_at", "1800000000");
    if has_worked {
        with_number(&line, "worked_seconds", "2")
    } else {
        line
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

/// A home in which the question K1 is in this state.
fn reach(state: &str) -> Run {
    let month = if state == "failed-month" {
        "0.01"
    } else {
        "10.00"
    };
    let mut run = run(&[("month_cost", month)]);
    if state == "waiting" {
        run.stop();
    }
    run.ask(kept_limits(), &kept_question()).job();
    if matches!(state, "waiting" | "failed-month") {
        if state != "waiting" {
            run.end(K1);
        }
        return run;
    }
    run.request(K1, 1);
    let page = found("https://example.com/lighthouse", "Lighthouse");
    let long = format!("https://example.com/{}", "a".repeat(500));
    let says = "This reply comes from a stand-in provider of shirabe's tests, not from a real one.";
    let blocks = [
        search("s1"),
        results("s1"),
        cited("A lighthouse is a tower.", &[page, found(&long, "Long")]),
        cited(
            " You decided on the old one.",
            &[given("handed:decision:1"), given("handed:summary")],
        ),
        text(" "),
        text(says),
    ];
    let used = Used(1000, 2000, 3000, 400, 1);
    let call = json!({"type": "tool_use", "id": "c1", "name": "bash", "input": {}});
    match state {
        "working" => return run,
        "done" => run.reply(1, 200, &answer("end_turn", &blocks, used)),
        "done-met" => run.reply(1, 200, &answer("max_tokens", &blocks[..3], used)),
        "failed-tool" => run.reply(1, 200, &answer("tool_use", &[call], used)),
        "forgotten" => {
            run.reply(1, 200, &answer("end_turn", &blocks, used));
            run.end(K1);
            run.home.forget(&run.desk, K1).job();
        }
        _ => unreachable!("{state}"),
    }
    run.end(K1);
    run
}

fn kept_limits() -> Limits<'static> {
    Limits {
        characters: "400",
        ..talk(K1)
    }
}

fn kept_question() -> Value {
    json!({
        "question": "What is a lighthouse?",
        "summary": "We spoke of the coast.",
        "decisions": ["The old one."],
    })
}

#[test]
fn each_output_of_the_talk_is_as_it_is_kept() {
    let mut outputs = Outputs::default();
    for state in [
        "waiting",
        "working",
        "done",
        "done-met",
        "failed-tool",
        "failed-month",
        "forgotten",
    ] {
        let run = reach(state);
        let (home, desk) = (&run.home, &run.desk);
        let has_worked = state != "waiting";
        let shown = home.show(desk, K1);
        outputs.keep(&format!("show-{state}"), desk, &shown);
        // The same call again prints the same, so it is not kept once more.
        let shown = fixed(desk, &shown, has_worked);
        if state != "forgotten" {
            let asked = run.ask(kept_limits(), &kept_question());
            assert_eq!(fixed(desk, &asked, has_worked), shown);
        }
        let cancelled = home.cancel(desk, K1);
        if matches!(state, "waiting" | "working") {
            outputs.keep(&format!("cancel-{state}"), desk, &cancelled);
            // The `cancel` changed it: begin again in another home.
            let run = reach(state);
            let forgotten = run.home.forget(&run.desk, K1);
            outputs.keep(&format!("forget-{state}"), &run.desk, &forgotten);
        } else {
            assert_eq!(fixed(desk, &cancelled, has_worked), shown);
        }
        if state == "done" {
            outputs.keep("forget-done", desk, &home.forget(desk, K1));
        }
    }

    let mut run = reach("waiting");
    let (home, desk) = (&run.home, &run.desk);
    outputs.keep("who", desk, &home.run(&["who", "--kind", "talk"]));
    let other = Desk {
        name: OTHER_DESK.into(),
        ..desk.clone()
    };
    let asked = home.begin(&talk_args(&other, talk(K2)));
    outputs.keep("ask-refused-desk", desk, &Call::out_with_stdin_open(asked));
    let busy = run.ask(talk(K2), &question());
    outputs.keep("ask-refused-busy", desk, &busy);
    outputs.keep("ask-refused-key", desk, &run.ask(talk(K1), &question()));
    let above = Limits {
        cost: "0.51",
        ..talk(K2)
    };
    outputs.keep("ask-refused-limit", desk, &run.ask(above, &question()));
    fs::remove_file(talk_file(&run.home)).unwrap();
    run.service = Some(run.home.serve());
    let (home, desk) = (&run.home, &run.desk);
    outputs.keep("who-off", desk, &home.run(&["who", "--kind", "talk"]));
    outputs.keep("ask-refused-off", desk, &run.ask(talk(K2), &question()));

    let Outputs(outputs) = outputs;
    if let Some(folder) = env::var_os("SHIRABE_OUTPUTS_TALK") {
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

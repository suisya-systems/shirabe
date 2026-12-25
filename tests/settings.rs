//! The ceilings come from the settings file, and from nowhere else.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{Ask, Desk, Home, K1, K2, REQUEST, SETTINGS, ask, programs, snapshot};
use serde_json::json;

fn settings(minutes: &str, cost: &str, wait_hours: &str, currency: &str) -> String {
    format!(
        "most_minutes = {minutes}\nmost_cost = {cost}\nmost_wait_hours = {wait_hours}\ncurrency = \"{currency}\"\n"
    )
}

/// One `ask` is taken, and the other is refused as `limit`.
fn assert_ceiling(home: &Home, desk: &Desk, within: Ask, above: Ask) {
    home.ask(desk, above, REQUEST).assert_refused("limit");
    assert_eq!(home.ask(desk, within, REQUEST).job()["taken"], true);
    home.forget(desk, within.key).job();
}

#[test]
fn each_ceiling_holds_at_two_values() {
    let home = Home::new(programs());
    let key = |number: u32| format!("{number:032x}");

    for (at, (most, above)) in [("2", "3"), ("7", "8")].into_iter().enumerate() {
        home.set(&settings(most, "5.00", "72", "USD"));
        let _service = home.serve_shipped();
        let key = key(at as u32);
        let minutes = |minutes| Ask {
            minutes,
            ..ask(&key)
        };
        assert_ceiling(&home, &home.desk(), minutes(most), minutes(above));
    }
    for (at, (most, above)) in [("0.5", "0.500001"), ("3.000001", "3.000002")]
        .into_iter()
        .enumerate()
    {
        home.set(&settings("60", most, "72", "USD"));
        let _service = home.serve_shipped();
        let key = key(10 + at as u32);
        let cost = |cost| Ask { cost, ..ask(&key) };
        assert_ceiling(&home, &home.desk(), cost(most), cost(above));
    }
    for (at, (most, above)) in [("1", "2"), ("48", "49")].into_iter().enumerate() {
        home.set(&settings("60", "5.00", most, "USD"));
        let _service = home.serve_shipped();
        let key = key(20 + at as u32);
        let wait_hours = |wait_hours| Ask {
            wait_hours,
            ..ask(&key)
        };
        assert_ceiling(&home, &home.desk(), wait_hours(most), wait_hours(above));
    }
    for (at, (right, wrong)) in [("JPY", "USD"), ("USD", "JPY")].into_iter().enumerate() {
        home.set(&settings("60", "5.00", "72", right));
        let _service = home.serve_shipped();
        let key = key(30 + at as u32);
        let currency = |currency| Ask {
            currency,
            ..ask(&key)
        };
        assert_ceiling(&home, &home.desk(), currency(right), currency(wrong));
    }
}

#[test]
fn a_changed_file_counts_after_the_restart_and_not_before() {
    let home = Home::new(programs());
    let service = home.serve();
    let desk = home.desk();
    let first = json!({"minutes": 60, "cost": "5.00", "currency": "USD", "wait_hours": 72});
    assert_eq!(home.run(&["who"]).json()["most"], first);

    home.set(&settings("5", "0.25", "3", "EUR"));
    let within_new = Ask {
        minutes: "5",
        cost: "0.25",
        currency: "EUR",
        wait_hours: "3",
        ..ask(K2)
    };
    assert_eq!(home.run(&["who"]).json()["most"], first);
    home.ask(&desk, within_new, REQUEST).assert_refused("limit");
    home.ask(&desk, ask(K1), REQUEST).job();
    home.forget(&desk, K1).job();

    service.kill();
    let _service = home.serve();
    assert_eq!(
        home.run(&["who"]).json()["most"],
        json!({"minutes": 5, "cost": "0.25", "currency": "EUR", "wait_hours": 3})
    );
    assert_eq!(home.desk().name, desk.name);
    home.ask(&desk, ask(K1), REQUEST).assert_refused("limit");
    home.ask(&desk, within_new, REQUEST).job();
}

/// The service stops, and it, `who` and `ask` name these faults and no other.
#[track_caller]
fn assert_faults(home: &Home, desk: &Desk, faults: &[&str]) {
    let ended = home.serve_to_end();
    assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    let who = home.run(&["who"]);
    let asked = home.ask(desk, ask(K2), REQUEST);
    who.assert_ended(1);
    asked.assert_ended(1);
    for told in [&ended.log, &who.stderr, &asked.stderr] {
        let mut named: Vec<_> = told
            .lines()
            .filter_map(|line| line.split_once("the settings stop the service: "))
            .flat_map(|(_, list)| list.split(", "))
            .collect();
        named.sort_unstable();
        let mut wanted = faults.to_vec();
        wanted.sort_unstable();
        assert_eq!(named, wanted, "{told}");
    }
}

#[test]
fn each_fault_of_each_setting_stops_the_service_and_is_named() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();

    for (name, good) in [
        ("most_minutes", "60"),
        ("most_cost", "5.00"),
        ("most_wait_hours", "72"),
    ] {
        let line = format!("{name} = {good}\n");
        let is_amount = name == "most_cost";
        let mut cases = vec![
            ("0", "zero"),
            ("-1", "negative"),
            ("\"60\"", "unreadable"),
            ("true", "unreadable"),
            ("0x10", "unreadable"),
            ("1e1", "unreadable"),
            ("inf", "unreadable"),
            ("9999999999999999999999999", "unreadable"),
        ];
        if is_amount {
            cases.extend([
                ("0.000", "zero"),
                ("-0.01", "negative"),
                ("1.0000001", "unreadable"),
            ]);
        } else {
            cases.push(("1.5", "unreadable"));
        }
        home.set(&SETTINGS.replace(&line, ""));
        assert_faults(&home, &desk, &[&format!("{name} is unset")]);
        for (value, kind) in cases {
            home.set(&SETTINGS.replace(&line, &format!("{name} = {value}\n")));
            assert_faults(&home, &desk, &[&format!("{name} is {kind}")]);
        }
    }
    let line = "currency = \"USD\"\n";
    home.set(&SETTINGS.replace(line, ""));
    assert_faults(&home, &desk, &["currency is unset"]);
    for value in ["\"usd\"", "\"\"", "\"USDX\"", "5"] {
        home.set(&SETTINGS.replace(line, &format!("currency = {value}\n")));
        assert_faults(&home, &desk, &["currency is unreadable"]);
    }
}

#[test]
fn all_faults_are_named_at_once() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.set("most_minutes = 0\nmost_cost = -5\ncurrency = \"dollars\"\n");
    assert_faults(
        &home,
        &desk,
        &[
            "most_minutes is zero",
            "most_cost is negative",
            "most_wait_hours is unset",
            "currency is unreadable",
        ],
    );
    let all = |kind| {
        ["most_minutes", "most_cost", "most_wait_hours", "currency"]
            .map(|name| format!("{name} is {kind}"))
    };

    fs::remove_file(home.settings()).unwrap();
    let unset = all("unset");
    assert_faults(&home, &desk, &unset.each_ref().map(String::as_str));

    let unreadable = all("unreadable");
    let unreadable = unreadable.each_ref().map(String::as_str);
    home.set("most_minutes = 60\nmost_cost = = 5\n");
    assert_faults(&home, &desk, &unreadable);
    assert!(home.serve_to_end().log.contains("line 2"));

    home.set(SETTINGS);
    fs::set_permissions(home.settings(), fs::Permissions::from_mode(0o000)).unwrap();
    assert_faults(&home, &desk, &unreadable);
}

#[test]
fn a_fault_leaves_what_became_of_a_job_in_reach() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.set("");
    assert_eq!(home.serve_to_end().status.code(), Some(78));

    let before = snapshot(&home.folder());
    let other = Desk {
        name: common::OTHER_DESK.into(),
        ..desk.clone()
    };
    home.ask(&other, ask(K2), REQUEST).assert_refused("desk");
    home.answer(&desk, K1, "yes").assert_refused("question");
    assert_eq!(home.show(&desk, K1).job()["state"], "waiting");
    assert_eq!(snapshot(&home.folder()), before);
    assert_eq!(home.cancel(&desk, K1).job()["state"], "cancelled");
    assert_eq!(home.forget(&desk, K1).job()["state"], "forgotten");
}

#[test]
fn an_unknown_setting_is_told_and_does_no_harm() {
    let home = Home::new(programs());
    home.set(&format!("{SETTINGS}most_minuts = 5\n"));
    let service = home.serve();
    assert!(service.log().contains("most_minuts"));
    assert_eq!(home.run(&["who"]).json()["most"]["minutes"], 60);
}

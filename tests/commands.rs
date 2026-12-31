//! What the commands answer, refuse and leave alone.

mod common;

use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::thread;
use std::time::Duration;

use common::{
    Ask, Call, Desk, Home, K1, K2, K3, MORE_THAN_A_PIPE, OTHER_DESK, REQUEST, SETTINGS,
    answer_args, ask, programs, replace, snapshot,
};
use serde_json::{Value, json};

/// A desk whose service ran and is gone, so that a job stays `waiting`.
fn desk_at_rest(home: &Home) -> Desk {
    home.serve().kill();
    home.desk()
}

#[test]
fn two_calls_with_one_key_behind_a_held_lock_are_one_job() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let lock = File::open(home.folder().join("lock")).unwrap();
    lock.lock().unwrap();

    let mut calls = [(); 2].map(|()| home.begin_ask(&desk, ask(K1)));
    for call in &mut calls {
        call.send(REQUEST.as_bytes());
        call.close();
    }
    thread::sleep(Duration::from_millis(700));
    assert!(calls.iter_mut().all(|call| !call.has_ended()));
    assert!(home.job_files().is_empty());
    drop(lock);

    let [one, two] = calls.map(|call| call.finish(b"").job());
    assert_eq!(one, two);
    assert_eq!(one["state"], "waiting");
    assert_eq!(one["taken"], true);
    assert_eq!(home.job_files(), [format!("{K1}.json")]);
    let file: Value = serde_json::from_slice(&fs::read(home.job_file(K1)).unwrap()).unwrap();
    assert_eq!(file["request"], REQUEST);
}

#[test]
fn two_calls_with_one_key_and_other_bytes_are_one_job_and_one_refusal() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let lock = File::open(home.folder().join("lock")).unwrap();
    lock.lock().unwrap();
    let mut calls = ["one", "two"].map(|request| {
        let mut call = home.begin_ask(&desk, ask(K1));
        call.send(request.as_bytes());
        call.close();
        call
    });
    thread::sleep(Duration::from_millis(700));
    assert!(calls.iter_mut().all(|call| !call.has_ended()));
    drop(lock);

    let answers = calls.map(|call| call.finish(b"").json());
    assert_one_job_one_refusal(&answers);
    assert_eq!(home.job_files().len(), 1);
}

fn assert_one_job_one_refusal(answers: &[Value; 2]) {
    let refused = answers.iter().filter(|it| it["refused"] == "key").count();
    let waiting = answers
        .iter()
        .filter(|it| it["job"]["state"] == "waiting")
        .count();
    assert_eq!((refused, waiting), (1, 1), "{answers:?}");
}

#[test]
fn two_calls_at_once_are_one_job_in_many_rounds() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    for round in 0..30 {
        let key = format!("{round:032x}");
        let same = round % 2 == 0;
        let requests = if same { ["one", "one"] } else { ["one", "two"] };
        let mut calls = [(); 2].map(|()| home.begin_ask(&desk, ask(&key)));
        for (call, request) in calls.iter_mut().zip(requests) {
            call.send(request.as_bytes());
        }
        for call in &mut calls {
            call.close();
        }
        let answers = calls.map(|call| call.finish(b"").json());
        if same {
            assert_eq!(answers[0], answers[1]);
            assert_eq!(answers[0]["job"]["state"], "waiting");
        } else {
            assert_one_job_one_refusal(&answers);
        }
        assert_eq!(home.job_files().len(), round + 1);
        home.forget(&desk, &key).job();
    }
}

/// An `ask` that has passed its first checks and reads its request.
fn ask_under_way(home: &Home, desk: &Desk, request: &str) -> Call {
    let mut call = home.begin_ask(desk, ask(K1));
    call.send(request.as_bytes());
    call
}

#[test]
fn ceilings_lowered_while_a_request_is_sent_hold() {
    let home = Home::new(programs());
    let service = home.serve();
    let desk = home.desk();
    let request = "x".repeat(MORE_THAN_A_PIPE);
    let lowered = SETTINGS.replace("60", "9");

    let call = ask_under_way(&home, &desk, &request);
    service.kill();
    home.set(&lowered);
    let service = home.serve();
    call.finish(b"end").assert_refused("limit");
    assert_eq!(home.show(&desk, K1).job()["state"], "none");
    assert!(home.job_files().is_empty());

    // A job that is known already comes back, since nothing new is written.
    service.kill();
    home.set(SETTINGS);
    let service = home.serve();
    let request = request + "end";
    home.ask(&desk, ask(K1), &request).job();
    let call = ask_under_way(&home, &desk, &request);
    service.kill();
    home.set(&lowered);
    let _service = home.serve();
    assert_eq!(call.finish(b"").job()["taken"], true);
    // Called only now it is above the ceiling.
    home.ask(&desk, ask(K1), &request).assert_refused("limit");
}

#[test]
fn a_faulty_setting_while_a_request_is_sent_holds() {
    let home = Home::new(programs());
    let service = home.serve();
    let desk = home.desk();
    let request = "x".repeat(MORE_THAN_A_PIPE);
    let faulty = SETTINGS.replace("60", "0");

    let call = ask_under_way(&home, &desk, &request);
    service.kill();
    home.set(&faulty);
    assert_eq!(home.serve_to_end().status.code(), Some(78));
    let out = call.finish(b"end");
    out.assert_ended(1);
    assert!(out.stderr.contains("most_minutes is zero"));
    assert!(home.job_files().is_empty());

    home.set(SETTINGS);
    let service = home.serve();
    let request = request + "end";
    home.ask(&desk, ask(K1), &request).job();
    let call = ask_under_way(&home, &desk, &request);
    service.kill();
    home.set(&faulty);
    assert_eq!(home.serve_to_end().status.code(), Some(78));
    assert_eq!(call.finish(b"").job()["taken"], true);
}

#[test]
fn one_key_goes_with_one_request_and_its_limits() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let first = home.ask(&desk, ask(K1), REQUEST).json();
    assert_eq!(home.ask(&desk, ask(K1), REQUEST).json(), first);
    // The same amount in another form is the same limit.
    let same = Ask {
        cost: "1",
        ..ask(K1)
    };
    assert_eq!(home.ask(&desk, same, REQUEST).json(), first);

    let before = snapshot(&home.folder());
    home.ask(&desk, ask(K1), "another").assert_refused("key");
    home.ask(&desk, ask(K1), &REQUEST[1..])
        .assert_refused("key");
    for other in [
        Ask {
            minutes: "11",
            ..ask(K1)
        },
        Ask {
            cost: "1.000001",
            ..ask(K1)
        },
        Ask {
            wait_hours: "23",
            ..ask(K1)
        },
    ] {
        home.ask(&desk, other, REQUEST).assert_refused("key");
    }
    assert_eq!(snapshot(&home.folder()), before);

    // Cancelled it is still that job; forgotten the key is closed.
    assert_eq!(home.cancel(&desk, K1).job()["state"], "cancelled");
    let again = home.ask(&desk, ask(K1), REQUEST).job();
    assert_eq!(again["state"], "cancelled");
    assert_eq!(again["taken"], true);
    home.forget(&desk, K1).job();
    home.ask(&desk, ask(K1), REQUEST).assert_refused("key");
}

#[test]
fn another_desk_changes_nothing() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    home.ask(&desk, ask(K1), REQUEST).job();
    let other = Desk {
        name: OTHER_DESK.into(),
        ..desk.clone()
    };
    let before = snapshot(&home.folder());

    let with_text = [
        home.begin_ask(&other, ask(K1)),
        home.begin_ask(&other, ask(K2)),
        home.begin(&answer_args(&other, K1)),
    ]
    .map(Call::out_with_stdin_open);
    let without = [K1, K2].map(|key| {
        [
            home.show(&other, key),
            home.cancel(&other, key),
            home.forget(&other, key),
        ]
    });
    for out in with_text.iter().chain(without.iter().flatten()) {
        out.assert_refused("desk");
        // It says who it is, not who it was taken for.
        assert_eq!(out.json()["desk"], desk.name.as_str());
        assert_eq!(out.json()["folder"], desk.folder.as_str());
    }
    assert_eq!(snapshot(&home.folder()), before);
}

#[test]
fn a_moved_folder_takes_no_text_under_its_old_name() {
    let programs = programs();
    let old = Home::new(programs);
    let desk = desk_at_rest(&old);
    old.ask(&desk, ask(K1), REQUEST).job();
    let new = Home::new(programs);
    fs::create_dir_all(new.folder().parent().unwrap()).unwrap();
    fs::rename(old.folder(), new.folder()).unwrap();
    let before = snapshot(&new.folder());

    for call in [
        new.begin_ask(&desk, ask(K1)),
        new.begin_ask(&desk, ask(K2)),
        new.begin(&answer_args(&desk, K1)),
    ] {
        let out = call.out_with_stdin_open();
        out.assert_refused("desk");
        assert_eq!(out.json()["desk"], desk.name.as_str());
        assert_eq!(out.json()["folder"], new.folder().to_str().unwrap());
    }
    assert_eq!(snapshot(&new.folder()), before);

    let moved = new.desk();
    assert_eq!(moved.name, desk.name);
    assert_ne!(moved.folder, desk.folder);
    assert_eq!(new.show(&desk, K1).job()["state"], "waiting");
    assert_eq!(new.cancel(&desk, K1).job()["state"], "cancelled");
    assert_eq!(new.forget(&desk, K1).job()["state"], "forgotten");
    new.ask(&moved, ask(K2), REQUEST).job();
}

#[test]
fn a_folder_replaced_while_a_request_is_sent_says_whose_it_is_now() {
    let programs = programs();
    let home = Home::new(programs);
    let desk = desk_at_rest(&home);
    let other = Home::new(programs);
    let other_desk = desk_at_rest(&other);
    assert_ne!(other_desk.name, desk.name);

    let call = ask_under_way(&home, &desk, &"x".repeat(MORE_THAN_A_PIPE));
    fs::rename(home.folder(), home.path.join("away")).unwrap();
    fs::rename(other.folder(), home.folder()).unwrap();
    let before = snapshot(&home.folder());
    let out = call.finish(b"end");
    out.assert_refused("desk");
    assert_eq!(out.json()["desk"], other_desk.name.as_str());
    assert_eq!(out.json()["folder"], desk.folder.as_str());
    assert_eq!(snapshot(&home.folder()), before);
}

#[test]
fn a_limit_is_refused_before_the_request_is_read() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let before = snapshot(&home.folder());
    let too_large = "9".repeat(60);
    for above in [
        Ask {
            minutes: "61",
            ..ask(K1)
        },
        Ask {
            minutes: &too_large,
            ..ask(K1)
        },
        Ask {
            cost: "5.000001",
            ..ask(K1)
        },
        Ask {
            cost: &too_large,
            ..ask(K1)
        },
        Ask {
            wait_hours: "73",
            ..ask(K1)
        },
        Ask {
            currency: "EUR",
            ..ask(K1)
        },
    ] {
        home.begin_ask(&desk, above)
            .out_with_stdin_open()
            .assert_refused("limit");
    }
    assert_eq!(snapshot(&home.folder()), before);
}

#[test]
fn one_job_at_a_time_is_taken() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    home.ask(&desk, ask(K1), REQUEST).job();
    home.ask(&desk, ask(K2), REQUEST).assert_refused("busy");
    assert_eq!(home.show(&desk, K2).job()["state"], "none");
    home.cancel(&desk, K1).job();
    assert_eq!(home.ask(&desk, ask(K2), REQUEST).job()["state"], "waiting");
    // A closed key in between does not hide the job that waits.
    home.cancel(&desk, K3).job();
    let fourth = "4".repeat(32);
    home.ask(&desk, ask(&fourth), REQUEST)
        .assert_refused("busy");
}

#[test]
fn an_ask_killed_before_its_job_was_written_leaves_no_job() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let path = home.folder().join("record.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["newest"] = K1.into();
    replace(&path, record.to_string().as_bytes());

    assert_eq!(home.show(&desk, K1).job()["state"], "none");
    assert_eq!(home.ask(&desk, ask(K2), REQUEST).job()["state"], "waiting");
}

#[test]
fn a_damaged_newest_job_is_never_taken_for_no_job() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    home.ask(&desk, ask(K1), REQUEST).job();
    let damaged = br#"{"state":"a secret"#;
    replace(&home.job_file(K1), damaged);

    let outs = [
        home.ask(&desk, ask(K1), REQUEST),
        home.ask(&desk, ask(K2), REQUEST),
        home.show(&desk, K1),
        home.cancel(&desk, K1),
        home.forget(&desk, K1),
    ];
    for out in outs {
        out.assert_ended(1);
        assert!(!out.stderr.contains(K1) && !out.stderr.contains("secret"));
    }
    assert_eq!(home.show(&desk, K2).job()["state"], "none");
    assert_eq!(fs::read(home.job_file(K1)).unwrap(), damaged);

    // A link is not the file of a job, wherever it leads.
    let elsewhere = home.path.join("elsewhere.json");
    fs::rename(home.job_file(K1), &elsewhere).unwrap();
    symlink(&elsewhere, home.job_file(K1)).unwrap();
    home.forget(&desk, K1).assert_ended(1);
}

/// The README tells the person how to mend a damaged file, and what it means
/// for the key.
#[test]
fn a_damaged_job_is_mended_as_the_readme_says() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let readme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    let mended = readme
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(r#"{"state":"forgotten""#))
        .expect("the README gives no line to mend a file with");
    let (_, search) = readme.split_once("   desk=$(").unwrap();
    let (search, _) = search.split_once("```").unwrap();
    let search = format!("desk=$({search}");
    let damaged_files = || {
        let bin = Path::new(programs().shirabe).parent().unwrap();
        let mut shell = home.command("/bin/sh", &["-c", &search]);
        shell.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        let out = shell.current_dir(home.folder()).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };

    home.cancel(&desk, K3).job();
    home.ask(&desk, ask(K1), REQUEST).job();
    assert_eq!(damaged_files(), "");
    replace(&home.job_file(K1), b"");
    home.ask(&desk, ask(K2), REQUEST).assert_ended(1);
    assert_eq!(damaged_files(), format!("jobs/{K1}.json\n"));

    // With that line the key stays closed and the desk takes jobs again.
    replace(&home.job_file(K1), mended.as_bytes());
    assert_eq!(damaged_files(), "");
    let job = home.show(&desk, K1).job();
    assert_eq!(job["state"], "forgotten");
    assert_eq!(job["taken"], true);
    assert_eq!(job["cost_final"], true);
    home.ask(&desk, ask(K1), REQUEST).assert_refused("key");
    home.ask(&desk, ask(K2), REQUEST).job();

    // With the file deleted the key is free again.
    home.cancel(&desk, K2).job();
    fs::remove_file(home.job_file(K1)).unwrap();
    assert_eq!(home.show(&desk, K1).job()["state"], "none");
    assert_eq!(home.ask(&desk, ask(K1), REQUEST).job()["state"], "waiting");
}

#[test]
fn a_key_closed_before_any_job_refuses_a_later_ask() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    for (key, state) in [(K1, "cancelled"), (K2, "forgotten")] {
        let out = if state == "cancelled" {
            home.cancel(&desk, key)
        } else {
            home.forget(&desk, key)
        };
        let job = out.job();
        assert_eq!(job["state"], state);
        assert_eq!(job["taken"], false);
        assert_eq!(job["answered"], Value::Null);
        assert_eq!(job["worked_seconds"], 0);
        assert_eq!(job["cost"], "0.00");
        assert_eq!(job["cost_final"], true);
        home.ask(&desk, ask(key), REQUEST).assert_refused("key");
        assert_eq!(home.show(&desk, key).job(), job);
    }
    // Neither keeps another job out.
    home.ask(&desk, ask(K3), REQUEST).job();
}

#[test]
fn an_unknown_key_and_an_answer_nobody_waits_for() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let before = snapshot(&home.folder());
    let mut job = home.show(&desk, K1).job();
    let seen_at = job["runner_seen_at"].take();
    assert!(seen_at.as_u64().unwrap() > 1_700_000_000);
    assert_eq!(
        job,
        json!({
            "state": "none",
            "taken": false,
            "answered": null,
            "worked_seconds": 0,
            "cost": "0.00",
            "cost_final": false,
            "runner_seen_at": null,
        })
    );
    home.answer(&desk, K1, "yes").assert_refused("question");
    assert_eq!(snapshot(&home.folder()), before);
}

#[test]
fn a_malformed_call_takes_nothing_and_repeats_nothing() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    let before = snapshot(&home.folder());
    let full = common::ask_args(&desk, ask(K1));
    let with = |at: usize, value: &'static str| {
        let mut args = full.to_vec();
        args[at] = value;
        args
    };
    let mut calls: Vec<Vec<&str>> = vec![
        vec![],
        vec!["SECRET"],
        vec!["who", "SECRET"],
        vec!["serve", "SECRET"],
        vec!["show", "--desk", &desk.name],
        vec!["show", "--desk", &desk.name, "--key"],
        vec!["show", "--desk", &desk.name, "--key", "SECRET"],
        vec!["show", "--desk", "SECRET", "--key", K1],
        vec!["cancel", "--key", K1, "--desk", &desk.name, "--key", K1],
        vec!["answer", "--desk", &desk.name, "--key", K1],
    ];
    // These three keep the desk alone.
    for command in ["show", "cancel", "forget"] {
        calls.push(vec![
            command,
            "--desk",
            &desk.name,
            "--folder",
            &desk.folder,
            "--key",
            K1,
        ]);
    }
    // Each option left out, and values of `ask` in a wrong form.
    for whole in [&full[..], &answer_args(&desk, K1)] {
        for option in (1..whole.len()).step_by(2) {
            let mut args = whole.to_vec();
            args.drain(option..option + 2);
            calls.push(args);
        }
    }
    let not_amounts = ["-1", "1.", ".5", "1.0000001", "1,5", "+1", "1e1", ""];
    for (at, values) in [
        (6, &["ABCDEF00000000000000000000000000", "1", ""][..]),
        (8, &["0", "-1", "1.5", "+1", "1e1", "SECRET", ""]),
        (10, &not_amounts),
        (12, &["usd", "US", "USDD", "SECRET"]),
        (14, &["0", "-1", "SECRET"]),
    ] {
        calls.extend(values.iter().map(|value| with(at, value)));
    }
    for args in calls {
        let out = home.run(&args);
        out.assert_ended(2);
        assert!(out.stderr.contains("usage:"), "{args:?}: {}", out.stderr);
        for value in ["SECRET", K1, &desk.name] {
            assert!(!out.stderr.contains(value), "{args:?}: {}", out.stderr);
        }
    }

    let not_utf8 = b"SECRET \xff\xfe";
    for out in [
        home.begin_ask(&desk, ask(K1)).finish(not_utf8),
        home.begin(&answer_args(&desk, K1)).finish(not_utf8),
    ] {
        out.assert_ended(2);
        assert!(out.stderr.contains("usage:") && !out.stderr.contains("SECRET"));
    }
    assert_eq!(snapshot(&home.folder()), before);
}

#[test]
fn before_the_first_start_every_command_fails_and_makes_nothing() {
    let home = Home::new(programs());
    let nobody = Desk {
        name: OTHER_DESK.into(),
        folder: home.folder().to_str().unwrap().into(),
    };
    for out in every_command(&home, &nobody) {
        out.assert_ended(1);
    }
    assert!(!home.folder().exists());
}

fn every_command(home: &Home, desk: &Desk) -> [common::Out; 6] {
    [
        home.run(&["who"]),
        home.ask(desk, ask(K1), REQUEST),
        home.show(desk, K1),
        home.answer(desk, K1, "yes"),
        home.cancel(desk, K1),
        home.forget(desk, K1),
    ]
}

#[test]
fn the_folder_is_its_owners_alone_or_everything_stops() {
    let home = Home::new(programs());
    let desk = desk_at_rest(&home);
    home.ask(&desk, ask(K2), REQUEST).job();
    for (path, (mode, _)) in snapshot(&home.folder()) {
        let is_folder = home.folder().join(&path).is_dir();
        let wanted = if is_folder { 0o700 } else { 0o600 };
        assert_eq!(mode & 0o777, wanted, "{}", path.display());
    }

    let everything_stops = || {
        for out in every_command(&home, &desk) {
            out.assert_ended(1);
        }
        let ended = home.serve_to_end();
        assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    };
    let away = home.path.join("away");
    for part in [home.folder(), home.folder().join("jobs")] {
        for mode in [0o750, 0o701, 0o777] {
            fs::set_permissions(&part, fs::Permissions::from_mode(mode)).unwrap();
            everything_stops();
            let now = part.metadata().unwrap().permissions().mode();
            assert_eq!(now & 0o777, mode, "it was put right silently");
        }
        fs::set_permissions(&part, fs::Permissions::from_mode(0o700)).unwrap();

        fs::rename(&part, &away).unwrap();
        symlink(&away, &part).unwrap();
        let before = snapshot(&away);
        everything_stops();
        assert_eq!(snapshot(&away), before);
        fs::remove_file(&part).unwrap();
        fs::rename(&away, &part).unwrap();
    }
    assert_eq!(home.show(&desk, K2).job()["state"], "waiting");
}

/// macOS lets no such name into its file system.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_that_cannot_be_printed_exactly_stops_everything() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let programs = programs();
    let mut home = Home::new(programs);
    let desk = desk_at_rest(&home);
    let odd = home.path.with_file_name(OsStr::from_bytes(b"h\xffme"));
    fs::rename(&home.path, &odd).unwrap();
    home.path = odd;
    for out in every_command(&home, &desk) {
        out.assert_ended(1);
    }
    assert_eq!(home.serve_to_end().status.code(), Some(78));
}

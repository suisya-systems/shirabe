//! The service: restarts, one job at a time, and an end to every job.

mod common;

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::thread;
use std::time::Duration;

use common::{Ask, Home, K1, K2, REQUEST, SETTINGS, ask, programs, replace, snapshot};

const SIGABRT: i32 = 6;

#[test]
fn a_job_at_work_when_the_service_is_killed_is_interrupted() {
    let home = Home::new(programs());
    home.steer("cost", "0.25");
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for(&desk, K1, |job| job["cost"] == "0.25");
    service.kill();
    assert_eq!(home.show(&desk, K1).job()["state"], "working");

    let _service = home.serve();
    let job = home.show(&desk, K1).job();
    assert_eq!(job["state"], "failed");
    assert_eq!(job["reason"], "interrupted");
    assert_eq!(job["cost"], "0.25");
    assert_eq!(job["cost_final"], true);
    // It is not begun again, and the next job is.
    home.steer("page", "a page");
    home.ask(&desk, ask(K2), REQUEST).job();
    home.wait_for_state(&desk, K2, "done");
    assert_eq!(home.show(&desk, K1).job()["reason"], "interrupted");
    assert_eq!(home.calls(), 2);
}

#[test]
fn a_start_that_a_faulty_setting_stops_settles_jobs_too() {
    let home = Home::new(programs());
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for_state(&desk, K1, "working");
    home.wait_for_calls(1);
    service.kill();
    home.set("");
    assert_eq!(home.serve_to_end().status.code(), Some(78));
    let job = home.show(&desk, K1).job();
    assert_eq!(job["reason"], "interrupted");
    assert_eq!(job["cost_final"], true);
    assert_eq!(home.calls(), 1);
}

#[test]
fn a_waiting_job_begins_after_a_restart() {
    let home = Home::new(programs());
    home.steer("page", "a page\nof two lines");
    home.serve().kill();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    // A start that stops leaves it waiting.
    home.set("");
    assert_eq!(home.serve_to_end().status.code(), Some(78));
    assert_eq!(home.show(&desk, K1).job()["state"], "waiting");

    home.set(SETTINGS);
    let _service = home.serve();
    let job = home.wait_for_state(&desk, K1, "done");
    assert_eq!(job["page"], "a page\nof two lines");
    assert_eq!(job["cost_final"], true);
    assert_eq!(home.calls(), 1);
}

#[test]
fn a_second_service_stops_and_changes_nothing() {
    let home = Home::new(programs());
    let _service = home.serve();
    home.set(&SETTINGS.replace("60", "5"));
    let before = snapshot(&home.folder());
    let ended = home.serve_to_end();
    assert_eq!(ended.status.code(), Some(1), "{}", ended.log);
    assert_eq!(snapshot(&home.folder()), before);
    assert_eq!(home.run(&["who"]).json()["most"]["minutes"], 60);
}

#[test]
fn the_service_gives_signs_of_life_and_counts_the_work() {
    let home = Home::new(programs());
    home.steer("pulse-ms", "100");
    let service = home.serve();
    let desk = home.desk();
    let seen_at = |job: &serde_json::Value| job["runner_seen_at"].as_u64().unwrap();
    // While it has nothing to do, and while it works.
    let first = seen_at(&home.show(&desk, K1).job());
    home.wait_for(&desk, K1, |job| seen_at(job) > first);
    home.ask(&desk, ask(K1), REQUEST).job();
    let working = home.wait_for_state(&desk, K1, "working");
    let later = home.wait_for(&desk, K1, |job| {
        seen_at(job) > seen_at(&working) && job["worked_seconds"].as_u64() > Some(0)
    });
    assert_eq!(later["state"], "working");
    service.kill();
    let last = seen_at(&home.show(&desk, K1).job());
    thread::sleep(Duration::from_millis(1100));
    assert_eq!(seen_at(&home.show(&desk, K1).job()), last);
}

#[test]
fn a_cancelled_job_has_its_last_cost_once_its_look_up_ended() {
    let home = Home::new(programs());
    home.steer("hold", "");
    home.steer("cost", "0.25");
    let _service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for(&desk, K1, |job| job["cost"] == "0.25");
    let job = home.cancel(&desk, K1).job();
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["cost_final"], false);

    // The look-up still works: the cost may grow, and no other job begins.
    home.ask(&desk, ask(K2), REQUEST).job();
    home.steer("cost", "0.5");
    let job = home.wait_for(&desk, K1, |job| job["cost"] == "0.50");
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["cost_final"], false);
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(home.show(&desk, K2).job()["state"], "waiting");
    assert_eq!(home.calls(), 1);

    home.steer("late-page", "too late");
    home.unsteer("hold");
    let job = home.wait_for(&desk, K1, |job| job["cost_final"] == true);
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["cost"], "0.50");
    assert!(job.get("page").is_none() && job.get("reason").is_none());
    home.wait_for_state(&desk, K2, "working");
    home.wait_for_calls(2);
}

#[test]
fn a_job_above_its_cost_fails() {
    let home = Home::new(programs());
    home.steer("cost", "1.00");
    let _service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    // At its limit it goes on.
    let job = home.wait_for(&desk, K1, |job| job["cost"] == "1.00");
    assert_eq!(job["state"], "working");
    home.steer("late-page", "too late");
    home.steer("cost", "1.000001");
    let job = home.wait_for(&desk, K1, |job| job["cost_final"] == true);
    assert_eq!(job["state"], "failed");
    assert_eq!(job["reason"], "cost");
    assert_eq!(job["cost"], "1.000001");
    assert!(job.get("page").is_none());
}

#[test]
fn a_job_whose_time_is_used_up_fails_without_any_word_of_its_look_up() {
    let home = Home::new(programs());
    home.steer("minute-ms", "1000");
    home.steer("hold", "");
    home.steer("late-page", "too late");
    let _service = home.serve();
    let desk = home.desk();
    let short = Ask {
        minutes: "2",
        ..ask(K1)
    };
    home.ask(&desk, short, REQUEST).job();
    let job = home.wait_for_state(&desk, K1, "failed");
    assert_eq!(job["reason"], "time");
    assert_eq!(job["cost_final"], false);
    assert!(job["worked_seconds"].as_u64() >= Some(2));
    home.unsteer("hold");
    let job = home.wait_for(&desk, K1, |job| job["cost_final"] == true);
    assert_eq!(job["reason"], "time");
    assert!(job.get("page").is_none());

    // A job with more minutes is still at work after that time.
    home.ask(&desk, ask(K2), REQUEST).job();
    home.wait_for_state(&desk, K2, "working");
    thread::sleep(Duration::from_millis(3000));
    assert_eq!(home.show(&desk, K2).job()["state"], "working");
}

/// The time limit goes by the moment the look-up returned, not by the moment
/// the service gets to write it down.
#[test]
fn a_page_from_before_the_limit_counts_however_long_the_lock_is_held() {
    let home = Home::new(programs());
    home.steer("minute-ms", "1500");
    let _service = home.serve();
    let desk = home.desk();
    let short = Ask {
        minutes: "2",
        ..ask(K1)
    };
    home.ask(&desk, short, REQUEST).job();
    home.wait_for_calls(1);
    // The job has begun by now, so its time is used up within 3 s from here.
    let lock = home.hold_lock();
    home.steer("page", "a page in time");
    thread::sleep(Duration::from_millis(3200));
    drop(lock);

    let job = home.wait_for(&desk, K1, |job| job["cost_final"] == true);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["page"], "a page in time");
    assert!(job["worked_seconds"].as_u64() < Some(3));
}

#[test]
fn a_look_up_that_does_not_stop_ends_the_service_as_a_crash() {
    let home = Home::new(programs());
    home.steer("grace-ms", "1500");
    home.steer("hold", "");
    home.steer("cost", "0.25");
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for(&desk, K1, |job| job["cost"] == "0.25");
    home.cancel(&desk, K1).job();
    let ended = service.wait();
    assert_eq!(ended.status.signal(), Some(SIGABRT), "{}", ended.log);
    assert!(!ended.log.contains(K1));
    assert_eq!(home.show(&desk, K1).job()["cost_final"], false);

    let _service = home.serve();
    let job = home.show(&desk, K1).job();
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["cost"], "0.25");
    assert_eq!(job["cost_final"], true);
}

#[test]
fn a_damaged_job_is_left_alone_and_settled_once_it_is_mended() {
    let home = Home::new(programs());
    let service = home.serve();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.wait_for_state(&desk, K1, "working");
    home.wait_for_calls(1);
    service.kill();
    let whole = fs::read(home.job_file(K1)).unwrap();
    let damaged = &whole[..whole.len() / 2];
    replace(&home.job_file(K1), damaged);

    let service = home.serve();
    assert!(service.log().contains("cannot be read, left alone: 1"));
    assert!(!service.log().contains(K1));
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(fs::read(home.job_file(K1)).unwrap(), damaged);

    replace(&home.job_file(K1), &whole);
    let job = home.wait_for_state(&desk, K1, "failed");
    assert_eq!(job["reason"], "interrupted");
    assert_eq!(job["cost_final"], true);
    assert_eq!(home.calls(), 1);
}

#[test]
fn nothing_lost_is_made_anew() {
    let programs = programs();
    for (with_job, lost) in [
        (true, "record.json"),
        (false, "record.json"),
        (true, "jobs"),
        (false, "jobs"),
    ] {
        let home = Home::new(programs);
        home.serve().kill();
        let desk = home.desk();
        if with_job {
            home.forget(&desk, K1).job();
        }
        let away = home.path.join("away");
        fs::rename(home.folder().join(lost), &away).unwrap();
        let before = snapshot(&home.folder());
        let ended = home.serve_to_end();
        assert_eq!(ended.status.code(), Some(78), "{lost}: {}", ended.log);
        assert_eq!(snapshot(&home.folder()), before);
        home.ask(&desk, ask(K1), REQUEST).assert_ended(1);

        // Put back, all is as it was.
        fs::rename(&away, home.folder().join(lost)).unwrap();
        let _service = home.serve();
        assert_eq!(home.desk().name, desk.name);
        if with_job {
            home.ask(&desk, ask(K1), REQUEST).assert_refused("key");
        }
    }
}

#[test]
fn each_desk_has_a_name_of_its_own() {
    let programs = programs();
    let names = [(); 2].map(|()| {
        let home = Home::new(programs);
        home.serve().kill();
        home.desk().name
    });
    assert_ne!(names[0], names[1]);
    for name in names {
        assert_eq!(name.len(), 32);
        assert!(name.bytes().all(|it| b"0123456789abcdef".contains(&it)));
    }
}

#[test]
fn the_shipped_program_has_no_look_up_yet() {
    let home = Home::new(programs());
    home.steer("page", "a page");
    let _service = home.serve_shipped();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let job = home.wait_for_state(&desk, K1, "failed");
    assert_eq!(job["reason"], "error");
    assert_eq!(job["cost"], "0.00");
    assert_eq!(job["cost_final"], true);
}

/// A dump would keep a request where `forget` cannot reach it. The kernel gives
/// these files to root alone when a process cannot be dumped.
#[cfg(target_os = "linux")]
#[test]
fn the_memory_of_the_service_cannot_be_dumped() {
    let home = Home::new(programs());
    let service = home.serve();
    let mut other = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let environ = |id: u32| fs::read(format!("/proc/{id}/environ"));
    let of_other = environ(other.id());
    other.kill().unwrap();
    other.wait().unwrap();
    of_other.expect("this test cannot read the files of a process of its own");
    let of_service = environ(service.id()).map(|_| ()).unwrap_err();
    assert_eq!(of_service.kind(), std::io::ErrorKind::PermissionDenied);

    let limits = fs::read_to_string(format!("/proc/{}/limits", service.id())).unwrap();
    let core: Vec<_> = limits
        .lines()
        .find(|line| line.starts_with("Max core file size"))
        .unwrap()
        .split_whitespace()
        .skip(4)
        .take(2)
        .collect();
    assert_eq!(core, ["0", "0"]);
}

#[test]
fn the_service_files_say_when_to_start_again() {
    programs();
    let read = |name: &str| {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/service/");
        fs::read_to_string(format!("{folder}{name}")).unwrap()
    };
    let unit = read("shirabe.service");
    for line in [
        "ExecStart=%h/.cargo/bin/shirabe serve",
        "Restart=on-failure",
        "RestartSec=10",
        "RestartPreventExitStatus=78",
        "LimitCORE=0",
        "WantedBy=default.target",
    ] {
        assert!(unit.lines().any(|it| it == line), "{line}");
    }
    let plist: String = read("shirabe.plist").split_whitespace().collect();
    let crashed = "<key>KeepAlive</key><dict><key>Crashed</key><true/></dict>";
    let no_core = "<dict><key>Core</key><integer>0</integer></dict>";
    for part in [
        "<key>RunAtLoad</key><true/>",
        crashed,
        &format!("<key>SoftResourceLimits</key>{no_core}"),
        &format!("<key>HardResourceLimits</key>{no_core}"),
    ] {
        assert!(plist.contains(part), "{part}");
    }
}

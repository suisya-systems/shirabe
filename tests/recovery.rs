//! What was damaged or replaced behind the program's back, and its mending.

mod common;

use std::fs::{self, File, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use common::{Home, K1, K2, K3, REQUEST, SETTINGS, ask, programs, replace, snapshot};
use serde_json::{Value, json};

#[test]
fn a_record_without_a_whole_newest_key_stops_everything() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    let path = home.folder().join("record.json");
    let whole = fs::read(&path).unwrap();
    // The job that `../outside` would lead to.
    fs::copy(home.job_file(K1), home.folder().join("outside.json")).unwrap();

    let mut without: Value = serde_json::from_slice(&whole).unwrap();
    without.as_object_mut().unwrap().remove("newest").unwrap();
    let mut damaged = vec![without];
    for newest in [json!("../outside"), json!(""), json!(&K1[1..]), json!(1)] {
        let mut record: Value = serde_json::from_slice(&whole).unwrap();
        record["newest"] = newest;
        damaged.push(record);
    }
    let mut record: Value = serde_json::from_slice(&whole).unwrap();
    record["desk"] = json!("a desk");
    damaged.push(record);

    for record in damaged {
        replace(&path, record.to_string().as_bytes());
        let before = snapshot(&home.folder());
        let ended = home.serve_to_end();
        assert_eq!(ended.status.code(), Some(78), "{record}: {}", ended.log);
        home.ask(&desk, ask(K2), REQUEST).assert_ended(1);
        assert_eq!(snapshot(&home.folder()), before, "{record}");
    }

    // The same while the service runs.
    replace(&path, &whole);
    home.cancel(&desk, K1).job();
    let service = home.serve();
    let mut record: Value = serde_json::from_slice(&whole).unwrap();
    record["newest"] = json!("../outside");
    let outside = fs::read(home.folder().join("outside.json")).unwrap();
    replace(&path, record.to_string().as_bytes());
    assert_eq!(service.wait().status.code(), Some(78));
    assert_eq!(home.calls(), 0);
    assert_eq!(
        fs::read(home.folder().join("outside.json")).unwrap(),
        outside
    );
}

#[test]
fn a_folder_replaced_by_a_link_stops_the_running_service() {
    let home = Home::new(programs());
    home.steer("pulse-ms", "50");
    let service = home.serve();
    let elsewhere = home.path.join("elsewhere");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&elsewhere)
        .unwrap();
    fs::write(elsewhere.join("new"), "of somebody else").unwrap();
    let before = snapshot(&elsewhere);

    let jobs = home.folder().join("jobs");
    fs::rename(&jobs, home.path.join("away")).unwrap();
    symlink(&elsewhere, &jobs).unwrap();
    let ended = service.wait();
    assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    assert_eq!(snapshot(&elsewhere), before);
}

#[test]
fn an_ended_job_gets_its_last_numbers_once_it_is_mended() {
    let home = Home::new(programs());
    home.steer("pulse-ms", "50");
    home.serve().kill();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.cancel(&desk, K1).job();
    // As if it had been cancelled at work, and the service killed then.
    let mut job: Value = serde_json::from_slice(&fs::read(home.job_file(K1)).unwrap()).unwrap();
    job["cost_final"] = json!(false);
    replace(&home.job_file(K1), b"{");

    let service = home.serve();
    assert!(service.log().contains("cannot be read, left alone: 1"));
    thread::sleep(Duration::from_millis(700));
    replace(&home.job_file(K1), job.to_string().as_bytes());
    let job = home.wait_for(&desk, K1, |job| job["cost_final"] == true);
    assert_eq!(job["state"], "cancelled");
    assert_eq!(home.calls(), 0);
}

#[test]
fn an_older_job_gets_its_last_numbers_while_another_is_at_work() {
    let home = Home::new(programs());
    home.steer("pulse-ms", "50");
    home.serve().kill();
    let desk = home.desk();
    home.cancel(&desk, K1).job();
    home.ask(&desk, ask(K2), REQUEST).job();
    let mut job: Value = serde_json::from_slice(&fs::read(home.job_file(K1)).unwrap()).unwrap();
    job["cost_final"] = json!(false);
    replace(&home.job_file(K1), b"{");

    let _service = home.serve();
    home.wait_for_state(&desk, K2, "working");
    replace(&home.job_file(K1), job.to_string().as_bytes());
    home.wait_for(&desk, K1, |job| job["cost_final"] == true);
    assert_eq!(home.show(&desk, K2).job()["state"], "working");
}

#[test]
fn a_waiting_job_that_the_record_does_not_name_is_not_passed_over() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.cancel(&desk, K3).job();
    home.ask(&desk, ask(K1), REQUEST).job();
    let path = home.folder().join("record.json");
    let whole = fs::read(&path).unwrap();

    for newest in [Value::Null, json!(K2), json!(K3)] {
        let mut record: Value = serde_json::from_slice(&whole).unwrap();
        record["newest"] = newest;
        replace(&path, record.to_string().as_bytes());
        home.ask(&desk, ask(K2), REQUEST).assert_refused("busy");
        let ended = home.serve_to_end();
        assert_eq!(ended.status.code(), Some(78), "{record}: {}", ended.log);
        assert!(!ended.log.contains(K1));
        assert_eq!(home.show(&desk, K1).job()["state"], "waiting");
    }

    // What the service asks for lets it go on.
    home.forget(&desk, K1).job();
    let _service = home.serve();
    home.ask(&desk, ask(K2), REQUEST).job();
    home.wait_for_state(&desk, K2, "working");
}

#[test]
fn a_waiting_job_that_comes_to_be_unnamed_stops_the_running_service() {
    let home = Home::new(programs());
    home.steer("pulse-ms", "50");
    home.serve().kill();
    let desk = home.desk();
    let path = home.folder().join("record.json");
    let before = fs::read(&path).unwrap();
    home.ask(&desk, ask(K1), REQUEST).job();
    let waiting = fs::read(home.job_file(K1)).unwrap();
    fs::remove_file(home.job_file(K1)).unwrap();
    replace(&path, &before);

    let service = home.serve();
    replace(&home.job_file(K1), &waiting);
    let ended = service.wait();
    assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    assert_eq!(home.calls(), 0);
}

#[test]
fn a_job_that_is_no_longer_named_once_the_lock_is_free_is_not_begun() {
    let home = Home::new(programs());
    // Long enough that the service waits for the lock to begin the job, and not
    // for its sign of life.
    home.steer("pulse-ms", "2000");
    home.serve().kill();
    let desk = home.desk();
    let path = home.folder().join("record.json");
    let unnamed = fs::read(&path).unwrap();
    home.ask(&desk, ask(K1), REQUEST).job();
    let named = fs::read(&path).unwrap();
    let waiting = fs::read(home.job_file(K1)).unwrap();
    fs::remove_file(home.job_file(K1)).unwrap();

    let service = home.serve();
    let lock = File::options()
        .write(true)
        .open(home.folder().join("lock"))
        .unwrap();
    lock.lock().unwrap();
    replace(&home.job_file(K1), &waiting);
    replace(&path, &named);
    thread::sleep(Duration::from_millis(900));
    replace(&path, &unnamed);
    drop(lock);
    let ended = service.wait();
    assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    assert_eq!(home.calls(), 0);
}

#[test]
fn a_folder_of_jobs_closed_to_reading_is_for_the_person_to_mend() {
    let home = Home::new(programs());
    home.steer("pulse-ms", "50");
    let service = home.serve();
    let jobs = home.folder().join("jobs");
    fs::set_permissions(&jobs, Permissions::from_mode(0o300)).unwrap();
    let running = service.wait();
    let starting = home.serve_to_end();
    fs::set_permissions(&jobs, Permissions::from_mode(0o700)).unwrap();
    for ended in [running, starting] {
        assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    }
    home.serve();
}

#[test]
fn a_record_lost_in_the_middle_of_a_look_up_stops_the_service() {
    let programs = programs();
    for damaged in [None, Some(b"{")] {
        let home = Home::new(programs);
        home.steer("pulse-ms", "50");
        let service = home.serve();
        let desk = home.desk();
        home.ask(&desk, ask(K1), REQUEST).job();
        home.wait_for_calls(1);
        let path = home.folder().join("record.json");
        let away = home.path.join("away");
        fs::copy(&path, &away).unwrap();
        match damaged {
            Some(bytes) => replace(&path, bytes),
            None => fs::remove_file(&path).unwrap(),
        }
        let ended = service.wait();
        assert_eq!(ended.status.code(), Some(78), "{}", ended.log);

        // Put back, all is as after a crash.
        fs::rename(&away, &path).unwrap();
        let _service = home.serve();
        assert_eq!(home.show(&desk, K1).job()["reason"], "interrupted");
        assert_eq!(home.calls(), 1);
    }
}

/// Whoever wrote the job may have been killed before its sync. That the sync is
/// made again shows where it cannot be: in a folder that must not be read.
#[test]
fn a_repeated_call_is_answered_only_once_the_job_is_sure_to_last() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    home.cancel(&desk, K2).job();
    home.forget(&desk, K3).job();
    let repeat = || {
        [
            home.ask(&desk, ask(K1), REQUEST),
            home.cancel(&desk, K2),
            home.forget(&desk, K3),
        ]
    };
    let jobs = home.folder().join("jobs");
    fs::set_permissions(&jobs, Permissions::from_mode(0o300)).unwrap();
    let blocked = repeat();
    fs::set_permissions(&jobs, Permissions::from_mode(0o700)).unwrap();
    for out in blocked {
        out.assert_ended(1);
    }
    for out in repeat() {
        out.job();
    }
}

#[test]
fn a_lost_folder_of_jobs_stops_the_running_service() {
    let home = Home::new(programs());
    home.steer("pulse-ms", "50");
    let service = home.serve();
    fs::rename(home.folder().join("jobs"), home.path.join("away")).unwrap();
    let ended = service.wait();
    assert_eq!(ended.status.code(), Some(78), "{}", ended.log);
    assert!(!home.folder().join("jobs").exists());
}

#[test]
fn an_amount_with_too_many_decimals_is_unreadable_whatever_it_is() {
    let home = Home::new(programs());
    for (amount, kind) in [
        ("0.0000000", "unreadable"),
        ("-1.0000001", "unreadable"),
        ("0.000000", "zero"),
        ("-1.000001", "negative"),
    ] {
        home.set(&SETTINGS.replace("5.00", amount));
        let log = home.serve_to_end().log;
        assert!(
            log.contains(&format!("most_cost is {kind}")),
            "{amount}: {log}"
        );
    }
}

/// Else the person would put an empty job in place of a whole one.
#[test]
fn the_readmes_search_names_no_whole_job() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.cancel(&desk, K1).job();
    home.cancel(&desk, K2).job();
    replace(&home.job_file(K2), b"{");
    let readme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    let (_, search) = readme.split_once("   desk=$(").unwrap();
    let (search, _) = search.split_once("```").unwrap();
    let search = format!("desk=$({search}");
    let named = || {
        let bin = Path::new(programs().shirabe).parent().unwrap();
        let mut shell = home.command("/bin/sh", &["-c", &search]);
        shell.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        let out = shell.current_dir(home.folder()).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(named(), format!("jobs/{K2}.json\n"));

    replace(&home.folder().join("alive.json"), b"{");
    home.show(&desk, K1).assert_ended(1);
    assert_eq!(named(), format!("jobs/{K2}.json\n"));
    // As the README says, the next start writes that file anew.
    let _service = home.serve();
    home.show(&desk, K1).job();
}

/// The commands themselves, not only the line they write.
#[test]
fn the_readme_puts_a_mended_file_in_place() {
    let home = Home::new(programs());
    home.serve().kill();
    let desk = home.desk();
    home.ask(&desk, ask(K1), REQUEST).job();
    replace(&home.job_file(K1), b"{");

    let readme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    let (_, commands) = readme.split_once("   file=jobs/THE-KEY.json\n").unwrap();
    let (commands, _) = commands.split_once("```").unwrap();
    // The list in the README sets them in.
    let commands: String = commands
        .lines()
        .map(|line| format!("{}\n", line.strip_prefix("   ").unwrap_or(line)))
        .collect();
    let commands = format!("file=jobs/{K1}.json\n{commands}");
    let run = |path: &str| {
        let mut shell = home.command("/bin/sh", &["-c", &commands]);
        shell.env("PATH", path).current_dir(home.folder());
        shell.output().unwrap()
    };

    // Broken off before the last step, as there is no `mv`: the key stays used.
    let half = home.path.join("half");
    fs::create_dir(&half).unwrap();
    symlink("/bin/cat", half.join("cat")).unwrap();
    assert!(!run(half.to_str().unwrap()).status.success());
    assert_eq!(fs::read(home.job_file(K1)).unwrap(), b"{");
    home.ask(&desk, ask(K1), REQUEST).assert_ended(1);

    // Nothing goes into a folder that stands there, nor behind a link to one.
    let elsewhere = home.path.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    for is_link in [false, true] {
        fs::remove_file(home.job_file(K1)).unwrap();
        if is_link {
            symlink(&elsewhere, home.job_file(K1)).unwrap();
        } else {
            fs::create_dir(home.job_file(K1)).unwrap();
        }
        assert!(!run("/usr/bin:/bin").status.success());
        assert_eq!(fs::read_dir(home.job_file(K1)).unwrap().count(), 0);
        // Moved away, as the README says.
        fs::rename(home.job_file(K1), home.path.join(format!("away-{is_link}"))).unwrap();
        fs::write(home.job_file(K1), b"{").unwrap();
    }

    let out = run("/usr/bin:/bin");
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");

    assert_eq!(home.show(&desk, K1).job()["state"], "forgotten");
    home.ask(&desk, ask(K1), REQUEST).assert_refused("key");
    assert_eq!(home.job_files(), [format!("{K1}.json")]);
    assert!(!home.folder().join("mended").exists());
    let modes = snapshot(&home.folder());
    let (mode, _) = &modes[&PathBuf::from(format!("jobs/{K1}.json"))];
    assert_eq!(mode & 0o777, 0o600);
}

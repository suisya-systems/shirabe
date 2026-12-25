//! What was damaged or replaced behind the program's back, and its mending.

mod common;

use std::fs;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::thread;
use std::time::Duration;

use common::{Home, K1, K2, REQUEST, ask, programs, replace, snapshot};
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
    let out = home
        .command(
            "/bin/sh",
            &["-c", &format!("file=jobs/{K1}.json\n{commands}")],
        )
        .env("PATH", "/usr/bin:/bin")
        .current_dir(home.folder())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");

    assert_eq!(home.show(&desk, K1).job()["state"], "forgotten");
    home.ask(&desk, ask(K1), REQUEST).assert_refused("key");
    assert_eq!(home.job_files(), [format!("{K1}.json")]);
    assert!(!home.folder().join("mended").exists());
    let modes = snapshot(&home.folder());
    let (mode, _) = &modes[&std::path::PathBuf::from(format!("jobs/{K1}.json"))];
    assert_eq!(mode & 0o777, 0o600);
}

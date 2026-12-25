//! What shirabe's record rests on, shown on each system CI runs.

use std::fs::{File, TryLockError};
use std::path::Path;

#[test]
fn a_file_lock_keeps_a_second_holder_out_until_the_first_is_gone() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("platform-lock");
    let first = File::create(&path).unwrap();
    let second = File::open(&path).unwrap();

    first.lock().unwrap();
    assert!(
        matches!(second.try_lock(), Err(TryLockError::WouldBlock)),
        "a second holder got the lock while the first held it"
    );

    drop(first);
    second
        .try_lock()
        .expect("the lock stayed held after its holder was gone");
}

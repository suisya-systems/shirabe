//! The provider's key.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

/// Far more than a key has.
const MOST: u64 = 4096;

/// It cannot be printed or written down: it has no `Debug`, no `Display` and no
/// `Serialize`, on purpose.
pub struct Key(String);

impl Key {
    /// Reads the file `key` in the folder. Why there is none is told without
    /// anything of what the file holds.
    pub(crate) fn read(folder: &Path) -> Result<Key, String> {
        let path = folder.join("key");
        let unreadable = |error: io::Error| format!("the key cannot be read: {}", error.kind());
        let found = match path.symlink_metadata() {
            Ok(found) => found,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err("there is no key in the folder".into());
            }
            Err(error) => return Err(unreadable(error)),
        };
        if found.is_symlink() {
            return Err("the key is a link".into());
        }
        if !found.is_file() {
            return Err("the key is not a plain file".into());
        }
        let file = File::open(&path).map_err(unreadable)?;
        let opened = file.metadata().map_err(unreadable)?;
        if (opened.dev(), opened.ino()) != (found.dev(), found.ino()) {
            return Err("the key was replaced while it was read".into());
        }
        if opened.permissions().mode() & 0o077 != 0 {
            return Err("the key is open to others than its owner".into());
        }
        let mut bytes = Vec::new();
        // One more, so that a longer file is not taken for its beginning.
        let read = file.take(MOST + 1).read_to_end(&mut bytes);
        if read.map_err(unreadable)? as u64 > MOST {
            return Err("the key is too long for one".into());
        }
        Key::from_line(&bytes).ok_or_else(|| "the key is not one line of visible ASCII".into())
    }

    pub(crate) fn from_line(line: &[u8]) -> Option<Key> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        if line.is_empty() || !line.iter().all(u8::is_ascii_graphic) {
            return None;
        }
        String::from_utf8(line.to_vec()).ok().map(Key)
    }

    /// For the one header it goes into.
    pub(crate) fn text(&self) -> &str {
        &self.0
    }
}

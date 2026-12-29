//! launchd writes what a worker says into a file, and never makes it shorter. On Linux, the journal
//! does that. So on a Mac, the worker looks after that file itself.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, stderr},
    os::{
        fd::AsFd,
        unix::fs::{FileExt, MetadataExt},
    },
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use rustix::fs::{OFlags, fcntl_getfl};

const LOOK_EVERY: Duration = Duration::from_secs(60);
const MOST: u64 = 10_000_000;
const KEPT: u64 = 1_000_000;

/// Looks now and then, for as long as this program runs. Does nothing if this program writes
/// somewhere else than into that file, such as to a terminal.
pub fn keep_short(path: PathBuf) {
    let looks = move || {
        let mut failed = false;
        loop {
            let done = {
                // So that nobody here writes a line meanwhile.
                let own = stderr().lock();
                shorten(own, &path)
            };
            if let Err(error) = &done
                && !failed
            {
                tracing::warn!(%error, "can't shorten the log");
            }
            failed = done.is_err();
            thread::sleep(LOOK_EVERY);
        }
    };
    // Without it, the log only grows.
    if let Err(error) = thread::Builder::new().spawn(looks) {
        tracing::warn!(%error, "nothing shortens the log");
    }
}

/// Keeps the end of a log that has become too long. `own` is where this program writes.
fn shorten(own: impl AsFd, path: &Path) -> io::Result<()> {
    let writes_to = File::from(own.as_fd().try_clone_to_owned()?).metadata()?;
    if !writes_to.is_file() || writes_to.len() <= MOST {
        return Ok(());
    }
    // Otherwise, the next line would go where the end was, and leave a hole before it.
    if !fcntl_getfl(&own)?.contains(OFlags::APPEND) {
        return Ok(());
    }
    let mut file = match File::options().read(true).write(true).open(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        opened => opened?,
    };
    let found = file.metadata()?;
    if (found.dev(), found.ino()) != (writes_to.dev(), writes_to.ino()) {
        return Ok(());
    }
    file.seek(SeekFrom::Start(found.len().saturating_sub(KEPT)))?;
    let mut end = Vec::new();
    (&file).take(KEPT).read_to_end(&mut end)?;
    let line = end.iter().position(|byte| *byte == b'\n');
    let kept = &end[line.map_or(0, |before| before + 1)..];
    // In this order, so that nothing is lost if this program ends in between. A process that this
    // one has started may write too, and loses a line that comes right now.
    file.write_all_at(kept, 0)?;
    file.set_len(kept.len() as u64)
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Write};

    use super::*;

    fn opened(path: &Path, append: bool) -> File {
        let mut how = File::options();
        how.create(true).write(true).append(append);
        how.open(path).unwrap()
    }

    /// Writes lines with their numbers until there are that many bytes.
    fn fill(mut log: &File, bytes: u64) {
        let mut all = String::new();
        for number in 0.. {
            if all.len() as u64 > bytes {
                break;
            }
            all += &format!("{number:08} something that a worker says\n");
        }
        log.write_all(all.as_bytes()).unwrap();
    }

    #[test]
    fn a_long_log_keeps_its_end() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("worker.log");
        let mut log = opened(&path, true);
        // As launchd does it, a second process has the same file.
        let mut other = log.try_clone().unwrap();
        for _ in 0..2 {
            fill(&log, MOST);
            let before = fs::read_to_string(&path).unwrap();
            shorten(&log, &path).unwrap();
            let after = fs::read_to_string(&path).unwrap();
            assert!((KEPT - 100..=KEPT).contains(&(after.len() as u64)));
            assert!(before.ends_with(&format!("\n{after}")));

            log.write_all(b"one more\n").unwrap();
            other.write_all(b"and another\n").unwrap();
            let last = fs::read_to_string(&path).unwrap();
            assert_eq!(last, after + "one more\nand another\n");
        }
        // The space is free again.
        assert!(fs::metadata(&path).unwrap().blocks() * 512 < 2 * KEPT);
    }

    #[test]
    fn other_files_stay_as_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("worker.log");
        let stays = |own: &dyn AsFd, path: &Path| {
            let before = fs::read(path).unwrap();
            shorten(own.as_fd(), path).unwrap();
            assert!(fs::read(path).unwrap() == before);
        };
        let log = opened(&path, true);
        fill(&log, KEPT);
        stays(&log, &path);
        fill(&log, MOST);

        // Somebody chose another file, or a pipe.
        let chosen = folder.path().join("chosen.log");
        let other = opened(&chosen, true);
        fill(&other, MOST);
        stays(&other, &path);
        assert!(fs::metadata(&chosen).unwrap().len() > MOST);
        let (_reads, writes) = io::pipe().unwrap();
        stays(&writes, &path);
        // Not at its end.
        stays(&opened(&path, false), &path);
        // Nobody finds it any more.
        fs::remove_file(&path).unwrap();
        shorten(&log, &path).unwrap();
        assert!(!path.exists());
    }
}

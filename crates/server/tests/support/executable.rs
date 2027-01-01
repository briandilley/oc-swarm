//! Programs that tests write and then start.

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

/// Writes a program that a test starts afterwards. Only a child ever has the file open.
///
/// Linux refuses to start a file that any process still has open for writing ("Text file busy"). Whatever another test
/// starts at that moment has all open files of this process too, until it has become its own program.
pub fn write_program(path: &Path, contents: impl AsRef<[u8]>) {
    let mut child = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(contents.as_ref()).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success(), "can't write {path:?}");
}

/// Copies programs, and what belongs to them, in a child too. `to` is a folder, or the new file.
pub fn copy_programs(from: &[impl AsRef<Path>], to: &Path) {
    let from = from.iter().map(AsRef::as_ref);
    let copied = Command::new("cp").args(from).arg(to).status().unwrap();
    assert!(copied.success(), "can't copy to {to:?}");
}

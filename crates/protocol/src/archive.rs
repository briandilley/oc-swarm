//! The kind of archive that Linux unpacks into memory when it starts. Several can
//! follow each other, and later files replace earlier ones.

use std::io::{self, Write};

pub const FOLDER: u32 = 0o040_755;
pub const PROGRAM: u32 = 0o100_755;
/// A character device, such as `/dev/null`.
pub const DEVICE: u32 = 0o020_666;

/// Adds one entry, whose folder has to come first. A device has a major and a minor
/// number.
pub fn add(
    to: &mut impl Write,
    path: &str,
    mode: u32,
    device: (u32, u32),
    contents: &[u8],
) -> io::Result<()> {
    let size = u32::try_from(contents.len()).map_err(io::Error::other)?;
    let name = path.len() + 1;
    write!(
        to,
        "070701{:08x}{mode:08x}{:08x}{:08x}{:08x}{:08x}{size:08x}{:08x}{:08x}{:08x}{:08x}{name:08x}{:08x}",
        0, 0, 0, 1, 0, 0, 0, device.0, device.1, 0
    )?;
    to.write_all(path.as_bytes())?;
    // The header takes 110 bytes, and everything starts at a multiple of 4.
    to.write_all(&[0; 4][..1 + padding(110 + name)])?;
    to.write_all(contents)?;
    to.write_all(&[0; 4][..padding(contents.len())])
}

pub fn finish(to: &mut impl Write) -> io::Result<()> {
    add(to, "TRAILER!!!", 0, (0, 0), &[])
}

fn padding(length: usize) -> usize {
    length.wrapping_neg() % 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_starts_at_a_multiple_of_four() {
        let mut archive = Vec::new();
        for name in ["a", "ab", "abc", "abcd"] {
            add(&mut archive, name, PROGRAM, (0, 0), name.as_bytes()).unwrap();
            assert_eq!(archive.len() % 4, 0, "{name}");
        }
        finish(&mut archive).unwrap();
        assert_eq!(archive.len() % 4, 0);
        assert_eq!(archive.windows(6).filter(|six| six == b"070701").count(), 5);
        // The header of `a`, its name, and its contents.
        assert_eq!(&archive[110..116], b"a\0a\0\0\0");
    }
}

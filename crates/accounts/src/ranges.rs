//! Numbers that people may use for their containers. An administrator can give somebody a range with
//! our numbers in it, also without knowing. Their containers could then run as a sandbox's account.

use std::{fs, io::ErrorKind, ops::Range, path::Path};

use crate::records::NOBODYS_NUMBER;

/// For users and for groups. Our accounts have the same number as both.
const FILES: [&str; 2] = ["/etc/subuid", "/etc/subgid"];

pub struct Ranges(pub Vec<Range<u64>>);

impl Ranges {
    pub fn read() -> Result<Self, String> {
        Self::from(&FILES.map(Path::new))
    }

    fn from(files: &[&Path]) -> Result<Self, String> {
        let mut all = Vec::new();
        for file in files {
            let text = match fs::read_to_string(file) {
                Ok(text) => text,
                // Then nobody has a range.
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("Can't read {}: {error}.", file.display())),
            };
            for (at, line) in text.lines().enumerate() {
                if line.trim().is_empty() || line.starts_with('#') {
                    continue;
                }
                let range = range_of(line).ok_or_else(|| {
                    format!(
                        "Can't understand line {} of {}, which says whose containers may use \
                         which numbers. Correct it first.",
                        at + 1,
                        file.display()
                    )
                })?;
                all.push(range);
            }
        }
        Ok(Self(all))
    }

    /// Whether somebody could reach a sandbox with this number, or would be ended with it.
    pub fn share(&self, number: u32) -> bool {
        self.cover(number) || self.cover(NOBODYS_NUMBER)
    }

    pub fn cover(&self, number: u32) -> bool {
        self.0.iter().any(|range| range.contains(&number.into()))
    }
}

/// Of a line such as `riley:100000:65536`, with the first number and how many there are.
fn range_of(line: &str) -> Option<Range<u64>> {
    let mut parts = line.split(':');
    let _whose = parts.next().filter(|name| !name.is_empty())?;
    let mut number = || parts.next()?.parse::<u32>().ok().map(u64::from);
    let (first, count) = (number()?, number()?);
    parts.next().is_none().then_some(first..first + count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_every_number_in_a_range() {
        let folder = tempfile::tempdir().unwrap();
        let (users, groups) = (folder.path().join("users"), folder.path().join("groups"));
        let read = || Ranges::from(&[&users, &groups]);
        assert!(!read().unwrap().cover(70000));

        fs::write(
            &users,
            "# People\n\nriley:70002:3\n1500:4294967295:4294967295\n",
        )
        .unwrap();
        fs::write(&groups, "alex:100000:65536\nalex:70010:1\nalex:70020:0").unwrap();
        let ranges = read().unwrap();
        let covered = (70000..=100_000).filter(|&number| ranges.cover(number));
        assert_eq!(
            covered.collect::<Vec<_>>(),
            [70002, 70003, 70004, 70010, 100_000]
        );

        for bad in [
            "riley",
            "riley:70000",
            "riley:70000:",
            "riley:70000:5:1",
            ":70000:5",
            "riley:-1:5",
            "riley:70000:4294967296",
            "riley: 70000:5",
            "riley:all:5",
        ] {
            fs::write(&groups, format!("alex:100000:65536\n{bad}\n")).unwrap();
            let problem = read().err().unwrap_or_default();
            assert!(problem.contains("line 2"), "{bad}: {problem}");
        }
        fs::write(&groups, b"\xff:70000:5\n").unwrap();
        assert!(read().is_err());
    }
}

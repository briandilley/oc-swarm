//! Which Linux user each person has, and their folders. `/people/<number>` belongs to root, with a file
//! that says whose it is. Only `home` in there is the person's own.

use std::{
    collections::HashMap,
    fs::{self, DirBuilder, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, PermissionsExt, chown},
    path::{Path, PathBuf},
};

use uuid::Uuid;

use super::addresses::NUMBERS;

const PEOPLE: &str = "/people";
const WHOSE: &str = "person";

fn folder_of(number: u32) -> PathBuf {
    Path::new(PEOPLE).join(number.to_string())
}

pub fn home_of(number: u32) -> PathBuf {
    folder_of(number).join("home")
}

/// Everyone who has a folder from before. Those that nobody finished making or deleting come second.
pub fn everyone() -> io::Result<(HashMap<Uuid, u32>, Vec<u32>)> {
    fs::set_permissions(PEOPLE, Permissions::from_mode(0o711))?;
    let (mut known, mut unfinished) = (HashMap::new(), Vec::new());
    for folder in fs::read_dir(PEOPLE)? {
        let folder = folder?;
        let number = folder.file_name().to_str().and_then(|it| it.parse().ok());
        // Such as `lost+found`.
        let Some(number) = number.filter(|number| NUMBERS.contains(number)) else {
            continue;
        };
        let whose = fs::read_to_string(folder.path().join(WHOSE)).unwrap_or_default();
        match whose.parse() {
            Ok(person) if !known.contains_key(&person) => _ = known.insert(person, number),
            _ => unfinished.push(number),
        }
    }
    Ok((known, unfinished))
}

pub fn make(person: Uuid, number: u32) -> io::Result<()> {
    let folder = folder_of(number);
    let private = |path: &Path| DirBuilder::new().mode(0o700).create(path);
    private(&folder)?;
    // The person's user may go through, and see nothing of it.
    chown(&folder, None, Some(number))?;
    fs::set_permissions(&folder, Permissions::from_mode(0o710))?;
    let home = home_of(number);
    for path in [home.clone(), home.join("start")] {
        private(&path)?;
    }
    for path in [home.join("start"), home] {
        chown(path, Some(number), Some(number))?;
    }
    // Last, so that it is complete.
    fs::write(folder.join(WHOSE), person.to_string())
}

/// Forgets first whose it was, so that nobody ever gets what is left if this is interrupted.
pub async fn delete(number: u32) -> io::Result<()> {
    let folder = folder_of(number);
    let gone = |result: io::Result<()>| match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    };
    gone(fs::remove_file(folder.join(WHOSE)))?;
    if home_of(number).exists() {
        super::run_as("empty", number).await?;
        fs::remove_dir(home_of(number))?;
    }
    gone(fs::remove_dir(folder))
}

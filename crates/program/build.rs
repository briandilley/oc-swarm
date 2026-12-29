//! Gives the program its version, and the lines about the downloads of that version. The workflow that builds a version
//! has made those lines before, and they go into the tag too. See `deploy/ready-made.sh`.
//!
//! `SWARM_DOWNLOADS` is the file with the lines, and needs `SWARM_VERSION` and `SWARM_COMMIT` as well. Without it, this
//! is a build of someone's own, which downloads nothing.

#[path = "../protocol/version.rs"]
mod version;

use std::{collections::HashSet, env, fs, path::Path};

/// Every server and host needs these.
const PARTS: [&str; 5] = ["server", "builder", "phones", "tools", "worker"];
const PROCESSORS: [&str; 2] = ["amd64", "arm64"];

fn main() {
    version::main();
    println!("cargo:rerun-if-env-changed=SWARM_COMMIT");
    println!("cargo:rerun-if-env-changed=SWARM_DOWNLOADS");
    let commit = env::var("SWARM_COMMIT").unwrap_or_default();
    println!("cargo:rustc-env=SWARM_COMMIT={commit}");
    let lines = match env::var("SWARM_DOWNLOADS") {
        Ok(file) if !file.is_empty() => {
            assert!(
                env::var("SWARM_VERSION").is_ok_and(|version| !version.is_empty()),
                "SWARM_DOWNLOADS needs SWARM_VERSION too"
            );
            assert!(
                is_hexadecimal(&commit, 40),
                "SWARM_DOWNLOADS needs the full SWARM_COMMIT too"
            );
            // Cargo starts this in the folder of the crate, but people name files from the top.
            let file = Path::new("../..").join(file);
            println!("cargo:rerun-if-changed={}", file.display());
            let text = fs::read_to_string(&file)
                .unwrap_or_else(|error| panic!("{} can't be read: {error}", file.display()));
            read(&text)
        }
        _ => String::new(),
    };
    let to = Path::new(&env::var("OUT_DIR").unwrap()).join("downloads.txt");
    fs::write(to, lines).unwrap();
}

/// Whole lines like `download server amd64 sha256:3f9a… 41234567`, and nothing else.
fn read(text: &str) -> String {
    let mut seen = HashSet::new();
    let mut lines = String::new();
    for line in text.lines() {
        let words: Vec<_> = line.split(' ').collect();
        let ["download", part, processor, sum, size] = words[..] else {
            panic!("This isn't a line about a download: {line}");
        };
        let sum = sum.strip_prefix("sha256:").unwrap_or_default();
        let name =
            |word: &str| !word.is_empty() && word.bytes().all(|one| one.is_ascii_lowercase());
        assert!(
            name(part)
                && PROCESSORS.contains(&processor)
                && is_hexadecimal(sum, 64)
                && size.parse::<u64>().is_ok_and(|size| size > 0),
            "This isn't a line about a download: {line}"
        );
        assert!(
            seen.insert((part, processor)),
            "There are two downloads for {part} {processor}"
        );
        lines += line;
        lines.push('\n');
    }
    for part in PARTS {
        for processor in PROCESSORS {
            assert!(
                seen.contains(&(part, processor)),
                "There is no download for {part} {processor}"
            );
        }
    }
    lines
}

fn is_hexadecimal(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|one| matches!(one, b'0'..=b'9' | b'a'..=b'f'))
}

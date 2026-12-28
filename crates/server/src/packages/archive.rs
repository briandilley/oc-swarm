//! Looks through a package before anyone unpacks it. Nothing is written anywhere, and nothing here
//! needs its contents.
//!
//! npm unpacks it later, in the builder, and skips over what it can't read. So whatever could mean
//! something else to npm than it does here is refused, and not skipped.

use std::io::{self, ErrorKind, Read};

use anyhow::{Context, bail, ensure};
use flate2::read::MultiGzDecoder;

const BLOCK: usize = 512;
/// Unpacked. The largest one that we use has 58 MB.
const LARGEST: u64 = 512 * 1024 * 1024;
/// The largest one that we use has 4,715.
const MOST_ENTRIES: usize = 50_000;
/// What an entry says about the next one.
const LONGEST_NOTES: u64 = 64 * 1024;

/// Whether it only has files and folders that stay in the folder that it is unpacked to.
pub fn check(packed: &[u8]) -> anyhow::Result<()> {
    check_up_to(packed, LARGEST)
}

fn check_up_to(packed: &[u8], largest: u64) -> anyhow::Result<()> {
    let mut contents = MultiGzDecoder::new(packed).take(largest);
    let mut entries = 0;
    // From notes, for the next entry.
    let mut long_name = None;
    while let Some(header) = Header::read(&mut contents)? {
        entries += 1;
        ensure!(entries <= MOST_ENTRIES, "it has too many files");
        match header.kind {
            b'x' | b'g' => {
                let notes = Notes::read(&mut contents, &header)?;
                // Those with `g` are about all entries after it. Nobody needs that for these.
                let is_plain = notes.name.is_none() && notes.size.is_none();
                ensure!(header.kind == b'x' || is_plain, "it renames all its files");
                long_name = notes.name.or(long_name);
                if let Some(size) = notes.size {
                    // Without this, npm could read the next entry from another place than we do.
                    let next = Header::read(&mut contents)?.context("it ends too early")?;
                    ensure!(next.size == size, "it has two sizes for one file");
                    next.check(long_name.take())?;
                    next.skip(&mut contents)?;
                }
            }
            _ => {
                header.check(long_name.take())?;
                header.skip(&mut contents)?;
            }
        }
    }
    ensure!(entries > 0, "it is empty");
    Ok(())
}

struct Header {
    kind: u8,
    size: u64,
    folder: Vec<u8>,
    name: Vec<u8>,
}

impl Header {
    /// Returns nothing at the end.
    fn read(contents: &mut impl Read) -> anyhow::Result<Option<Self>> {
        let mut block = [0; BLOCK];
        if !fill(contents, &mut block)? {
            return Ok(None);
        }
        if block == [0; BLOCK] {
            // npm also unpacks what comes after the end.
            while fill(contents, &mut block)? {
                ensure!(block == [0; BLOCK], "it goes on after its end");
            }
            return Ok(None);
        }
        // npm takes the contents of a file for further entries if this is wrong.
        let sum = number(&block[148..156])?;
        let others = block[..148].iter().chain(&block[156..]);
        let actual = others.map(|&byte| u64::from(byte)).sum::<u64>() + 8 * u64::from(b' ');
        ensure!(sum == actual, "one of its entries is damaged");
        Ok(Some(Self {
            kind: block[156],
            size: number(&block[124..136])?,
            folder: until_zero(&block[345..500]).into(),
            name: until_zero(&block[..100]).into(),
        }))
    }

    fn check(&self, long_name: Option<String>) -> anyhow::Result<()> {
        match self.kind {
            b'0' | b'\0' => {}
            b'5' => ensure!(self.size == 0, "it has a folder with contents"),
            b'1' | b'2' => bail!("it has a link"),
            _ => bail!("it has something other than files and folders"),
        }
        let name = str::from_utf8(&self.name)?;
        let folder = str::from_utf8(&self.folder)?;
        // The folder is a part of the name in some archives, and means something else in others.
        let stays = is_inside(name)
            && (folder.is_empty() || is_inside(folder))
            && long_name.as_deref().is_none_or(is_inside);
        ensure!(stays, "it has a file outside of its folder");
        Ok(())
    }

    fn skip(&self, contents: &mut impl Read) -> anyhow::Result<()> {
        let length = self.size.next_multiple_of(BLOCK as u64);
        let skipped = io::copy(&mut contents.take(length), &mut io::sink())?;
        ensure!(skipped == length, "it ends too early, or is too large");
        Ok(())
    }
}

/// What an entry in front of another one says about that.
#[derive(Default)]
struct Notes {
    name: Option<String>,
    size: Option<u64>,
}

impl Notes {
    fn read(contents: &mut impl Read, header: &Header) -> anyhow::Result<Self> {
        ensure!(header.size <= LONGEST_NOTES, "it has too long notes");
        let mut text = vec![0; usize::try_from(header.size)?.next_multiple_of(BLOCK)];
        contents.read_exact(&mut text)?;
        text.truncate(usize::try_from(header.size)?);
        let text = String::from_utf8(text)?;
        let mut notes = Self::default();
        // Each is on a line of its own, with its length in front. npm skips one with a wrong length.
        for line in text.split_terminator('\n') {
            let (length, note) = line.split_once(' ').context("it has unknown notes")?;
            let fits = length.parse() == Ok(line.len() + 1);
            ensure!(fits, "it has notes with a wrong length");
            let (what, value) = note.split_once('=').context("it has unknown notes")?;
            match what {
                "path" => notes.name = Some(value.into()),
                "size" => notes.size = Some(value.parse()?),
                "linkpath" => bail!("it has a link"),
                _ => {}
            }
        }
        Ok(notes)
    }
}

/// Returns false if nothing is left.
fn fill(contents: &mut impl Read, block: &mut [u8; BLOCK]) -> anyhow::Result<bool> {
    let first = loop {
        match contents.read(&mut block[..]) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            read => break read?,
        }
    };
    if first == 0 {
        return Ok(false);
    }
    contents
        .read_exact(&mut block[first..])
        .context("it ends too early, or is too large")?;
    Ok(true)
}

fn until_zero(field: &[u8]) -> &[u8] {
    field.split(|&byte| byte == 0).next().unwrap_or_default()
}

fn number(field: &[u8]) -> anyhow::Result<u64> {
    let text = str::from_utf8(until_zero(field))?.trim_matches(' ');
    let is_plain = text.bytes().all(|one| (b'0'..=b'7').contains(&one));
    ensure!(is_plain, "one of its entries is damaged");
    if text.is_empty() {
        return Ok(0);
    }
    Ok(u64::from_str_radix(text, 8)?)
}

fn is_inside(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains(|one: char| one == '\\' || one.is_control())
        && name.split('/').all(|part| part != "..")
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    /// One entry of an archive.
    pub fn entry(kind: u8, name: &str, contents: &[u8]) -> Vec<u8> {
        let mut block = [0; BLOCK];
        block[..name.len()].copy_from_slice(name.as_bytes());
        block[124..135].copy_from_slice(format!("{:011o}", contents.len()).as_bytes());
        block[156] = kind;
        block[257..265].copy_from_slice(b"ustar\x0000");
        let mut all = sealed(block).to_vec();
        all.extend(contents);
        all.resize(all.len().next_multiple_of(BLOCK), 0);
        all
    }

    fn sealed(mut block: [u8; BLOCK]) -> [u8; BLOCK] {
        block[148..156].fill(b' ');
        let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
        block[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        block
    }

    fn note(what: &str, value: &str) -> Vec<u8> {
        let rest = format!(" {what}={value}\n");
        let mut length = rest.len();
        while format!("{length}{rest}").len() != length {
            length += 1;
        }
        format!("{length}{rest}").into_bytes()
    }

    pub fn pack(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
        for entry in entries {
            packed.write_all(entry).unwrap();
        }
        packed.write_all(&[0; 2 * BLOCK]).unwrap();
        packed.finish().unwrap()
    }

    fn problem(entries: &[Vec<u8>]) -> String {
        format!("{:#}", check(&pack(entries)).unwrap_err())
    }

    #[test]
    fn files_and_folders_in_a_package_are_fine() {
        let long = format!("package/{}/a.js", "long".repeat(40));
        check(&pack(&[
            entry(b'5', "package/", b""),
            entry(b'0', "package/package.json", b"{}"),
            entry(b'0', "package/..a/b..js", &[1; 1000]),
            entry(b'x', "notes", &note("path", &long)),
            entry(b'0', "package/short", b"long"),
            entry(b'x', "notes", &note("size", "4")),
            entry(b'0', "package/sized", b"four"),
            entry(b'g', "notes", &note("comment", "from Git")),
            entry(b'\0', "package/old", b""),
        ]))
        .unwrap();
    }

    #[test]
    fn nothing_leads_out_of_the_folder() {
        for name in [
            "/etc/passwd",
            "../a",
            "package/../../a",
            "package/..",
            "a\\..\\b",
            "a\nb",
        ] {
            let told = problem(&[entry(b'0', name, b"")]);
            assert!(told.contains("outside"), "{name}: {told}");
            // Also not in a note, which counts more than the name after it.
            let hidden = [
                entry(b'x', "notes", &note("path", &name.replace('\n', "\r"))),
                entry(b'0', "package/a", b""),
            ];
            assert!(problem(&hidden).contains("outside"), "{name}");
        }
        // Nor in the part of the name that has a place of its own.
        let mut block: [u8; BLOCK] = entry(b'0', "a", b"").try_into().unwrap();
        block[345..352].copy_from_slice(b"../../b");
        assert!(problem(&[sealed(block).into()]).contains("outside"));
    }

    #[test]
    fn links_and_devices_are_refused() {
        for kind in [b'1', b'2'] {
            assert_eq!(problem(&[entry(kind, "package/a", b"")]), "it has a link");
        }
        for kind in *b"3467LKSV" {
            let told = problem(&[entry(kind, "package/a", b"")]);
            assert!(told.contains("other than files"), "{told}");
        }
        let link = [
            entry(b'x', "notes", &note("linkpath", "/etc")),
            entry(b'0', "package/a", b""),
        ];
        assert_eq!(problem(&link), "it has a link");
    }

    /// npm would read each of these in another way than we do.
    #[test]
    fn nothing_hides_from_the_check() {
        let bad = entry(b'2', "package/a", b"");
        let good = entry(b'0', "package/a", b"");
        // After the end.
        let end = vec![0; 2 * BLOCK];
        assert!(problem(&[good.clone(), end, bad.clone()]).contains("after its end"));
        // In the contents of an entry with a wrong sum, which npm skips without them.
        let mut wrong = entry(b'0', "package/a", &bad);
        wrong[0] = b'q';
        assert!(problem(&[wrong]).contains("damaged"));
        // In the contents of a file that is shorter for npm.
        let sizes = [
            entry(b'x', "notes", &note("size", "0")),
            entry(b'0', "package/a", &bad),
        ];
        assert!(problem(&sizes).contains("two sizes"));
        // In notes for all entries, or with a wrong length.
        let all = [entry(b'g', "notes", &note("path", "../a")), good.clone()];
        assert!(problem(&all).contains("renames"));
        let wrong = [entry(b'x', "notes", b"99 path=../a\n"), good];
        assert!(problem(&wrong).contains("wrong length"));
    }

    #[test]
    fn it_has_to_be_whole_and_not_endless() {
        assert!(check(b"nothing").is_err());
        assert_eq!(problem(&[]), "it is empty");
        let packed = pack(&[entry(b'0', "package/a", &[7; 5000])]);
        assert!(check(&packed[..packed.len() / 2]).is_err());
        // The rest never comes.
        let mut short = entry(b'0', "package/a", &[7; 5000]);
        short.truncate(3 * BLOCK);
        assert!(problem(&[short]).contains("ends too early"));
        // Small here, and huge once it is unpacked.
        let packed = pack(&[entry(b'0', "package/a", &vec![0; 1024 * 1024])]);
        assert!(packed.len() < 16 * 1024);
        check(&packed).unwrap();
        let told = check_up_to(&packed, 1024 * 1024).unwrap_err();
        assert!(format!("{told:#}").contains("too large"));
        let many = vec![entry(b'0', "a", b""); MOST_ENTRIES + 1];
        assert!(problem(&many).contains("too many"));
    }
}

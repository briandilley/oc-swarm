//! Writes a zip while its files arrive, so that a download never waits for all of them or needs
//! room here. That is why each size comes after its file.
//!
//! What is in it comes from a sandbox, so nothing here trusts a name: every one stays inside the
//! folder that someone unpacks it to, and means the same on Linux, macOS and Windows.

use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    io::Write,
};

use flate2::{Compression, Crc, write::DeflateEncoder};
use time::OffsetDateTime;
use unicode_normalization::UnicodeNormalization;

/// What doesn't fit in the small fields says so with this, and is in larger ones elsewhere.
const LARGE: u32 = u32::MAX;
/// Files that may get larger than the small fields need larger ones from the start. Compressing
/// can also add a little.
const MAYBE_LARGE: u64 = 0xF000_0000;
const NAMES_ARE_UTF8: u16 = 1 << 11;
const SIZES_FOLLOW: u16 = 1 << 3;
const DEFLATED: u16 = 8;
/// The oldest version of the format that has the larger fields.
const NEEDS: u16 = 45;
/// Says that permissions are those of Unix.
const MADE_BY: u16 = 3 << 8 | NEEDS;
const FOLDER: u32 = 0o040_755 << 16 | 0x10;
const FILE: u32 = 0o100_644 << 16;
const PROGRAM: u32 = 0o100_755 << 16;

pub struct Item<'a> {
    pub name: &'a str,
    /// In seconds since 1970.
    pub changed: i64,
    pub kind: Kind,
}

pub enum Kind {
    Folder,
    /// It may turn out shorter than this, but never longer.
    File {
        bytes: u64,
        executable: bool,
    },
}

#[derive(Default)]
pub struct Zip {
    /// How much was written so far.
    length: u64,
    open: Option<Open>,
    done: Vec<Done>,
}

struct Open {
    about: Done,
    contents: DeflateEncoder<Vec<u8>>,
    sum: Crc,
    large: bool,
}

/// Is written again at the end of the zip.
struct Done {
    name: String,
    changed: i64,
    attributes: u32,
    start: u64,
    sum: u32,
    packed: u64,
    bytes: u64,
}

/// Each of these returns what comes next in the zip.
impl Zip {
    /// The contents of a file follow in [`Self::add`].
    pub fn start(&mut self, item: &Item) -> Vec<u8> {
        let mut out = self.end_file();
        let (attributes, large) = match item.kind {
            Kind::Folder => (FOLDER, false),
            Kind::File { bytes, executable } => {
                let attributes = if executable { PROGRAM } else { FILE };
                (attributes, bytes >= MAYBE_LARGE)
            }
        };
        let about = Done {
            name: item.name.into(),
            changed: item.changed,
            attributes,
            start: self.length,
            sum: 0,
            packed: 0,
            bytes: 0,
        };
        let mut more = about.exact_time();
        let size = if large {
            more.extend([1, 0, 16, 0]);
            more.extend([0; 16]);
            LARGE
        } else {
            0
        };
        let start = out.len();
        put(&mut out, 0x0403_4b50_u32.to_le_bytes());
        about.put_common(&mut out, [0, size, size], more.len());
        out.extend(about.name.as_bytes());
        out.extend(more);
        self.length += (out.len() - start) as u64;
        if matches!(item.kind, Kind::Folder) {
            self.done.push(about);
            return out;
        }
        self.open = Some(Open {
            about,
            contents: DeflateEncoder::new(Vec::new(), Compression::fast()),
            sum: Crc::new(),
            large,
        });
        out
    }

    pub fn add(&mut self, contents: &[u8]) -> Vec<u8> {
        let Some(open) = &mut self.open else {
            return Vec::new();
        };
        open.sum.update(contents);
        open.about.bytes += contents.len() as u64;
        // Writing to memory can't fail.
        let _ = open.contents.write_all(contents);
        let out = std::mem::take(open.contents.get_mut());
        open.about.packed += out.len() as u64;
        self.length += out.len() as u64;
        out
    }

    fn end_file(&mut self) -> Vec<u8> {
        let Some(open) = self.open.take() else {
            return Vec::new();
        };
        let mut about = open.about;
        let mut out = open.contents.finish().unwrap_or_default();
        about.packed += out.len() as u64;
        about.sum = open.sum.sum();
        put(&mut out, 0x0807_4b50_u32.to_le_bytes());
        put(&mut out, about.sum.to_le_bytes());
        for size in [about.packed, about.bytes] {
            if open.large {
                put(&mut out, size.to_le_bytes());
            } else {
                put(&mut out, small(size).to_le_bytes());
            }
        }
        self.length += out.len() as u64;
        self.done.push(about);
        out
    }

    /// Ends the zip with a list of everything in it.
    pub fn finish(mut self) -> Vec<u8> {
        let mut out = self.end_file();
        let list = out.len();
        for one in &self.done {
            let mut large = Vec::new();
            for size in [one.bytes, one.packed, one.start] {
                if small(size) == LARGE {
                    put(&mut large, size.to_le_bytes());
                }
            }
            let mut more = one.exact_time();
            if !large.is_empty() {
                more.extend([1, 0, large.len() as u8, 0]);
                more.extend(large);
            }
            put(&mut out, 0x0201_4b50_u32.to_le_bytes());
            put(&mut out, MADE_BY.to_le_bytes());
            let sizes = [one.sum, small(one.packed), small(one.bytes)];
            one.put_common(&mut out, sizes, more.len());
            // No comment, on the first disk, and nothing about whether it is text.
            out.extend([0; 6]);
            put(&mut out, one.attributes.to_le_bytes());
            put(&mut out, small(one.start).to_le_bytes());
            out.extend(one.name.as_bytes());
            out.extend(more);
        }
        let length = (out.len() - list) as u64;
        let start = self.length;
        let count = self.done.len() as u64;
        let few = u16::try_from(count).unwrap_or(u16::MAX);
        if few == u16::MAX || small(length) == LARGE || small(start) == LARGE {
            put(&mut out, 0x0606_4b50_u32.to_le_bytes());
            put(&mut out, 44_u64.to_le_bytes());
            put(&mut out, MADE_BY.to_le_bytes());
            put(&mut out, NEEDS.to_le_bytes());
            out.extend([0; 8]);
            for number in [count, count, length, start] {
                put(&mut out, number.to_le_bytes());
            }
            put(&mut out, 0x0706_4b50_u32.to_le_bytes());
            out.extend([0; 4]);
            put(&mut out, (start + length).to_le_bytes());
            put(&mut out, 1_u32.to_le_bytes());
        }
        put(&mut out, 0x0605_4b50_u32.to_le_bytes());
        out.extend([0; 4]);
        put(&mut out, few.to_le_bytes());
        put(&mut out, few.to_le_bytes());
        put(&mut out, small(length).to_le_bytes());
        put(&mut out, small(start).to_le_bytes());
        out.extend([0; 2]);
        out
    }
}

impl Done {
    /// What both descriptions of a file have in the middle. The numbers are its checksum, its
    /// size in the zip and its real size.
    fn put_common(&self, out: &mut Vec<u8>, numbers: [u32; 3], more: usize) {
        // A folder has no contents, and some programs don't like it if it could.
        let (flags, method) = if self.attributes == FOLDER {
            (NAMES_ARE_UTF8, 0)
        } else {
            (NAMES_ARE_UTF8 | SIZES_FOLLOW, DEFLATED)
        };
        for number in [NEEDS, flags, method] {
            put(out, number.to_le_bytes());
        }
        for number in dos_time(self.changed) {
            put(out, number.to_le_bytes());
        }
        for number in numbers {
            put(out, number.to_le_bytes());
        }
        // `Names` keeps them shorter than that.
        put(out, (self.name.len() as u16).to_le_bytes());
        put(out, (more as u16).to_le_bytes());
    }

    /// The other time has no time zone, so it is wrong in most places.
    fn exact_time(&self) -> Vec<u8> {
        let Ok(changed) = i32::try_from(self.changed) else {
            return Vec::new();
        };
        let mut out = vec![b'U', b'T', 5, 0, 1];
        put(&mut out, changed.to_le_bytes());
        out
    }
}

fn put<const N: usize>(out: &mut Vec<u8>, bytes: [u8; N]) {
    out.extend(bytes);
}

fn small(size: u64) -> u32 {
    u32::try_from(size).unwrap_or(LARGE)
}

/// The time and the date as DOS had them, which starts in 1980.
fn dos_time(seconds: i64) -> [u16; 2] {
    let at = OffsetDateTime::from_unix_timestamp(seconds).ok();
    let Some(at) = at.filter(|at| (1980..=2107).contains(&at.year())) else {
        return [0, 1 << 5 | 1];
    };
    let number = |part: u8| u16::from(part);
    let year = (at.year() - 1980) as u16;
    [
        number(at.hour()) << 11 | number(at.minute()) << 5 | (number(at.second()) / 2),
        year << 9 | number(at.month().into()) << 5 | number(at.day()),
    ]
}

/// Longer ones fit in no field, and in few systems.
const LONGEST_NAME: usize = 200;
const LONGEST_PATH: usize = 32 * 1024;

/// Gives everything in a zip a name that works everywhere and that nothing else there has.
pub struct Names {
    /// The folder that everything is in.
    top: String,
    /// What the folders of the sandbox are called in the zip.
    folders: HashMap<Vec<u8>, String>,
    /// Sums of a folder's name and one in it, as a system sees that which ignores case and how
    /// accents are written. If two are equal by chance, one only gets a number for nothing.
    taken: HashSet<u64>,
    /// The next number to try for a name that is taken, because thousands can be the same.
    next: HashMap<u64, u32>,
    sums: RandomState,
    length: usize,
}

impl Names {
    pub fn new(top: &[u8]) -> Self {
        Self {
            top: safe(top),
            folders: HashMap::new(),
            taken: HashSet::new(),
            next: HashMap::new(),
            sums: RandomState::new(),
            length: 0,
        }
    }

    /// How much memory all names take, here and in the zip that uses them.
    pub fn length(&self) -> usize {
        self.length
    }

    pub fn file(&mut self, path: &[u8]) -> String {
        let (folder, name) = match path.iter().rposition(|byte| *byte == b'/') {
            Some(slash) => (self.folder(&path[..slash]), &path[slash + 1..]),
            None => (format!("{}/", self.top), path),
        };
        let name = self.free(&folder, name);
        self.length += name.len();
        name
    }

    /// Ends with a slash, which is what makes it a folder in a zip.
    pub fn folder(&mut self, path: &[u8]) -> String {
        if let Some(name) = self.folders.get(path) {
            return name.clone();
        }
        // The one that it is in is usually known. Otherwise all on the way may be new too.
        let parent = path.iter().rposition(|byte| *byte == b'/');
        let known = parent.and_then(|end| Some((end + 1, self.folders.get(&path[..end])?.clone())));
        let (start, mut name) = known.unwrap_or_else(|| (0, format!("{}/", self.top)));
        let mut end = start;
        for part in path[start..].split(|byte| *byte == b'/') {
            end += part.len();
            let here = &path[..end];
            name = match self.folders.get(here) {
                Some(name) => name.clone(),
                None => {
                    let name = format!("{}/", self.free(&name, part));
                    // The zip has it too.
                    self.length += here.len() + 2 * name.len();
                    self.folders.insert(here.into(), name.clone());
                    name
                }
            };
            end += 1;
        }
        name
    }

    fn free(&mut self, folder: &str, name: &[u8]) -> String {
        // Nothing real is that deep, and a zip can't say it.
        let top = format!("{}/", self.top);
        let folder = if folder.len() > LONGEST_PATH {
            &top
        } else {
            folder
        };
        let name = safe(name);
        let first = self.sum(folder, &name);
        if self.taken.insert(first) {
            return format!("{folder}{name}");
        }
        let (stem, ending) = match name.rfind('.') {
            Some(dot) if dot > 0 => name.split_at(dot),
            _ => (name.as_str(), ""),
        };
        let mut number = self.next.get(&first).copied().unwrap_or(1);
        let name = loop {
            let name = format!("{stem} ({number}){ending}");
            number += 1;
            // Something else can really be called that.
            if self.taken.insert(self.sum(folder, &name)) {
                break name;
            }
        };
        self.next.insert(first, number);
        format!("{folder}{name}")
    }

    fn sum(&self, folder: &str, name: &str) -> u64 {
        self.sums.hash_one((folder, same(name)))
    }
}

/// Names that are equal here can't be in one folder on a Mac or on Windows.
fn same(name: &str) -> String {
    let plain: String = name.nfd().collect();
    plain.to_lowercase().nfd().collect()
}

/// One part of a path, without anything that a system would treat differently or not show.
pub fn safe(name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    let mut safe = String::new();
    for character in name.chars() {
        let bad =
            character.is_control() || r#"/\:*?"<>|"#.contains(character) || is_invisible(character);
        let character = if bad { '_' } else { character };
        if safe.len() + character.len_utf8() > LONGEST_NAME {
            break;
        }
        safe.push(character);
    }
    // Windows drops these, which also covers "." and "..".
    if safe.ends_with(['.', ' ']) {
        safe.pop();
        safe.push('_');
    }
    if safe.is_empty() {
        safe.push('_');
    }
    // Windows takes these for devices, whatever their ending.
    let stem = safe.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered = |device| {
        let number = stem.strip_prefix(device);
        number.is_some_and(|number: &str| {
            number.chars().count() == 1 && "0123456789¹²³".contains(number)
        })
    };
    if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        safe.insert(0, '_');
    }
    safe
}

/// Characters that only change how others look, such as their direction.
pub fn is_invisible(character: char) -> bool {
    matches!(character,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};

    use super::*;

    fn file(name: &str, bytes: u64) -> Item<'_> {
        Item {
            name,
            changed: 1_700_000_001,
            kind: Kind::File {
                bytes,
                executable: name.ends_with("run"),
            },
        }
    }

    /// Has Python check every file in the zip that it gets as input.
    fn python() -> Child {
        let script = "import zipfile
z = zipfile.ZipFile('/tmp/a.zip')
assert z.testzip() is None
all = z.infolist()
print(len(all))
for i in all[:5]: print(i.filename, i.file_size, i.date_time, oct(i.external_attr >> 16), z.open(i).read(9))";
        let read = "cat > /tmp/a.zip; exec python3 -I -c \"$0\"";
        Command::new("docker")
            .args([
                "run",
                "--rm",
                "-i",
                "--network",
                "none",
                "python:3.12-alpine",
            ])
            .args(["sh", "-c", read, script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// What it finds.
    fn look(mut python: Child, zip: &[u8]) -> String {
        python.stdin.take().unwrap().write_all(zip).unwrap();
        let out = python.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn other_programs_can_read_it() {
        let mut zip = Zip::default();
        let empty = Item {
            name: "top/empty/",
            changed: 0,
            kind: Kind::Folder,
        };
        let mut all = zip.start(&empty);
        all.extend(zip.start(&file("top/run", 11)));
        all.extend(zip.add(b"hello "));
        all.extend(zip.add(b"world"));
        // Could have been large, so it uses the larger fields.
        all.extend(zip.start(&file("top/zoë.txt", 5 << 30)));
        all.extend(zip.add(b"short"));
        all.extend(zip.start(&file("top/nothing", 0)));
        all.extend(zip.finish());
        let time = "(2023, 11, 14, 22, 13, 20)";
        let expected = format!(
            "4\ntop/empty/ 0 (1980, 1, 1, 0, 0, 0) 0o40755 b''\n\
             top/run 11 {time} 0o100755 b'hello wor'\n\
             top/zoë.txt 5 {time} 0o100644 b'short'\n\
             top/nothing 0 {time} 0o100644 b''\n"
        );
        assert_eq!(look(python(), &all), expected);
    }

    #[test]
    fn a_zip_can_have_more_files_than_its_small_fields_can_count() {
        let mut zip = Zip::default();
        let mut all = Vec::new();
        for number in 0..70_000 {
            all.extend(zip.start(&file(&format!("top/{number}"), 1)));
            all.extend(zip.add(b"x"));
        }
        all.extend(zip.finish());
        assert!(look(python(), &all).starts_with("70000\ntop/0 1 "));
    }

    #[test]
    #[ignore = "writes more than 4 GB"]
    fn a_zip_can_be_larger_than_its_small_fields_can_say() {
        let mut python = python();
        let mut out = python.stdin.take().unwrap();
        let mut zip = Zip::default();
        // Doesn't get smaller.
        let mut part = vec![0; 1 << 20];
        getrandom::fill(&mut part).unwrap();
        out.write_all(&zip.start(&file("top/large", 4200 << 20)))
            .unwrap();
        for _ in 0..4200 {
            out.write_all(&zip.add(&part)).unwrap();
        }
        out.write_all(&zip.start(&file("top/last", 4))).unwrap();
        out.write_all(&zip.add(b"last")).unwrap();
        python.stdin = Some(out);
        let seen = look(python, &zip.finish());
        assert!(seen.starts_with("2\ntop/large 4404019200 "), "{seen}");
        assert!(seen.contains("\ntop/last 4 "), "{seen}");
    }

    #[test]
    fn names_stay_in_their_folder_and_work_everywhere() {
        for (name, expected) in [
            (&b"plain.txt"[..], "top/plain.txt"),
            (b"..", "top/._"),
            (b"../../etc/passwd", "top/._ (1)/._/etc/passwd"),
            (b"/etc/passwd", "top/_/etc/passwd"),
            (b"C:\\Windows\\x", "top/C__Windows_x"),
            (b"con.txt", "top/_con.txt"),
            (b"Com1", "top/_Com1"),
            (b"command", "top/command"),
            (b"dot.", "top/dot_"),
            (b"new\nline", "top/new_line"),
            ("cod\u{202e}exe.txt".as_bytes(), "top/cod_exe.txt"),
            (b"not\xfftext", "top/not\u{fffd}text"),
        ] {
            let mut names = Names::new(b"top");
            // So that the third one also shows a taken name.
            if name.starts_with(b"../..") {
                names.file(b"..");
            }
            assert_eq!(names.file(name), expected);
        }
        assert!(Names::new(b"..").file(b"x").starts_with("._/"));
        let long = Names::new(b"top").file(&[b'x'; 255]);
        assert_eq!(long.len(), "top/".len() + LONGEST_NAME);
    }

    #[test]
    fn names_that_some_systems_take_for_the_same_get_a_number() {
        let mut names = Names::new(b"top");
        let mut file = |name: &str| names.file(name.as_bytes());
        assert_eq!(file("README.md"), "top/README.md");
        assert_eq!(file("readme.md"), "top/readme (1).md");
        assert_eq!(file("Zo\u{eb}"), "top/Zo\u{eb}");
        assert_eq!(file("zoe\u{308}"), "top/zoe\u{308} (1)");
        assert_eq!(file(".env"), "top/.env");
        assert_eq!(file(".ENV"), "top/.ENV (1)");
        // Folders keep what is in them apart.
        assert_eq!(names.folder(b"src"), "top/src/");
        assert_eq!(names.folder(b"SRC"), "top/SRC (1)/");
        assert_eq!(names.file(b"SRC/a"), "top/SRC (1)/a");
        assert_eq!(names.file(b"src/a"), "top/src/a");
        assert_eq!(names.file(b"src"), "top/src (2)");
    }

    /// Fails instead of taking for ever.
    fn soon(start: std::time::Instant) {
        assert!(start.elapsed().as_secs() < 20, "this takes too long");
    }

    #[test]
    fn many_equal_names_take_no_longer_than_others() {
        let start = std::time::Instant::now();
        let mut names = Names::new(b"top");
        // Someone may really use the names that the next ones would get.
        for number in 1..=100 {
            let name = format!("{} ({number})", "_".repeat(200));
            assert!(names.taken.insert(names.sum("top/", &name)));
        }
        // Trying every number from the start each time would take hours for these.
        for number in 0..20_000 {
            let mut name = vec![b'?'; 200];
            name.extend(number.to_string().bytes());
            let name = names.file(&name);
            let expected = match number {
                0 => String::new(),
                _ => format!(" ({})", number + 100),
            };
            assert_eq!(name, format!("top/{}{expected}", "_".repeat(200)));
            soon(start);
        }
    }

    #[test]
    fn folders_far_down_take_no_longer_than_others() {
        let start = std::time::Instant::now();
        let mut names = Names::new(b"top");
        let deep = "a/".repeat(1990);
        for number in 0..4000 {
            let name = names.folder(format!("{deep}{number}").as_bytes());
            assert_eq!(name, format!("top/{deep}{number}/"));
            soon(start);
        }
    }
}

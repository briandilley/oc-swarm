//! The latest output of a terminal, to show it again. Older output is gone, but it may have
//! changed how a terminal treats what follows, such as with a second screen for editors. So
//! this follows what it forgets, and can bring an empty terminal to the same state.

use std::collections::{BTreeMap, VecDeque};

/// More than any useful sequence has. The rest of a longer one is a title or a picture.
const LONGEST: usize = 256;
/// Programs only use a few of them.
const MOST_MODES: usize = 64;
/// These select the second screen, each in its own way.
const SECOND_SCREEN: [u16; 3] = [1049, 1047, 47];
/// The cursor's place, and a pause in drawing. Neither lasts.
const PASSING: [u16; 2] = [1048, 2026];

pub struct Kept {
    most: usize,
    /// How much was forgotten so far.
    start: u64,
    bytes: VecDeque<u8>,
    /// Where a terminal is after everything that was forgotten.
    before: Screen,
}

impl Kept {
    pub fn new(most: usize) -> Self {
        Self {
            most,
            start: 0,
            bytes: VecDeque::new(),
            before: Screen::default(),
        }
    }

    pub fn add(&mut self, bytes: &[u8]) {
        self.bytes.extend(bytes);
        let too_many = self.bytes.len().saturating_sub(self.most);
        for byte in self.bytes.drain(..too_many) {
            self.before.follow(byte);
        }
        self.start += too_many as u64;
    }

    pub fn start(&self) -> u64 {
        self.start
    }

    pub fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }

    /// Up to `most` bytes from this place on.
    pub fn part(&self, from: u64, most: usize) -> Vec<u8> {
        let skip = usize::try_from(from.saturating_sub(self.start)).unwrap_or(usize::MAX);
        self.bytes.iter().skip(skip).take(most).copied().collect()
    }

    /// What to show an empty terminal before the bytes that are kept.
    pub fn before(&self) -> Vec<u8> {
        self.before.sequences()
    }

    /// Whether an editor or something like it has the whole screen now.
    pub fn on_second_screen(&self) -> bool {
        let mut now = self.before.clone();
        self.bytes.iter().for_each(|byte| now.follow(*byte));
        SECOND_SCREEN
            .iter()
            .any(|mode| now.modes.get(mode) == Some(&true))
    }
}

/// Where a terminal is within its input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Within {
    #[default]
    Text,
    /// A character that needs this many more bytes.
    Character(u8),
    Escape,
    /// Ends with a letter.
    Control,
    /// Such as a title. Ends with a sequence of its own, or for some also with a bell.
    Message {
        bell: bool,
    },
}

/// Only what lasts and what programs rely on. Colors start again soon.
#[derive(Clone, Debug, Default, PartialEq)]
struct Screen {
    within: Within,
    /// The start of a sequence or character that isn't over.
    open: Vec<u8>,
    modes: BTreeMap<u16, bool>,
    /// Overwriting or inserting, and what a line feed does.
    old_modes: BTreeMap<u16, bool>,
    /// The rows that scroll.
    rows: Vec<u8>,
    /// Two sets of characters, one of them for drawing lines, and which one is in use.
    characters: [Option<u8>; 2],
    second_set: bool,
    keypad: bool,
}

impl Screen {
    fn follow(&mut self, byte: u8) {
        const ESCAPE: u8 = 0x1b;
        if self.open.len() < LONGEST {
            self.open.push(byte);
        }
        match (self.within, byte) {
            (Within::Character(left), 0x80..=0xbf) => {
                // Two bytes can also be one control character that starts a sequence.
                self.within = match self.open[..] {
                    [0xc2, 0x9b] => Within::Control,
                    [0xc2, 0x9d] => Within::Message { bell: true },
                    [0xc2, 0x90 | 0x98 | 0x9e | 0x9f] => Within::Message { bell: false },
                    _ if left > 1 => Within::Character(left - 1),
                    _ => Within::Text,
                };
            }
            (Within::Character(_), _) => {
                // It was cut off, and this byte is something new.
                self.within = Within::Text;
                self.open.clear();
                return self.follow(byte);
            }
            (_, ESCAPE) => {
                self.open = vec![ESCAPE];
                self.within = Within::Escape;
            }
            // Both end any sequence.
            (_, 0x18 | 0x1a) => self.within = Within::Text,
            (Within::Text, 0x0e) => self.second_set = true,
            (Within::Text, 0x0f) => self.second_set = false,
            (Within::Text, 0xc2..=0xdf) => self.within = Within::Character(1),
            (Within::Text, 0xe0..=0xef) => self.within = Within::Character(2),
            (Within::Text, 0xf0..=0xf4) => self.within = Within::Character(3),
            (Within::Text, _) => {}
            (Within::Escape, b'[') if self.open.len() == 2 => self.within = Within::Control,
            (Within::Escape, b']') if self.open.len() == 2 => {
                self.within = Within::Message { bell: true };
            }
            (Within::Escape, b'P' | b'X' | b'^' | b'_') if self.open.len() == 2 => {
                self.within = Within::Message { bell: false };
            }
            (Within::Escape, 0x30..=0x7e) => {
                self.within = Within::Text;
                self.escape();
            }
            (Within::Control, 0x40..=0x7e) => {
                self.within = Within::Text;
                self.control();
            }
            (Within::Message { bell: true }, 0x07) => self.within = Within::Text,
            (Within::Escape | Within::Control | Within::Message { .. }, _) => {}
        }
        if self.within == Within::Text {
            self.open.clear();
        }
    }

    fn escape(&mut self) {
        match self.open[1..] {
            [b'c'] => *self = Self::default(),
            [b'='] => self.keypad = true,
            [b'>'] => self.keypad = false,
            [b'(', set] => self.characters[0] = Some(set),
            [b')', set] => self.characters[1] = Some(set),
            _ => {}
        }
    }

    fn control(&mut self) {
        let open = std::mem::take(&mut self.open);
        // Both ways to begin one have two bytes.
        let [_, _, given @ .., last] = &open[..] else {
            return;
        };
        if open.len() == LONGEST {
            return;
        }
        let numbers = |given: &[u8]| -> Vec<u16> {
            let given = String::from_utf8_lossy(given);
            given
                .split(';')
                .filter_map(|one| one.parse().ok())
                .collect()
        };
        let on = *last == b'h';
        match (given, last) {
            ([b'?', given @ ..], b'h' | b'l') => {
                for mode in numbers(given) {
                    if !on && SECOND_SCREEN.contains(&mode) {
                        self.modes.retain(|mode, _| !SECOND_SCREEN.contains(mode));
                    } else if !PASSING.contains(&mode) && self.modes.len() < MOST_MODES {
                        self.modes.insert(mode, on);
                    }
                }
            }
            (given, b'h' | b'l') => {
                let known = numbers(given)
                    .into_iter()
                    .filter(|mode| [4, 20].contains(mode));
                self.old_modes.extend(known.map(|mode| (mode, on)));
            }
            (given, b'r') if given.iter().all(|byte| b"0123456789;".contains(byte)) => {
                self.rows = given.into();
            }
            // Sets back what makes a shell unusable, but not which screen it is.
            (b"!", b'p') => {
                *self = Self {
                    modes: std::mem::take(&mut self.modes),
                    ..Self::default()
                };
                self.modes.retain(|mode, _| ![1, 6, 25].contains(mode));
            }
            _ => {}
        }
    }

    fn sequences(&self) -> Vec<u8> {
        let mut all = String::new();
        let sign = |on: &bool| if *on { 'h' } else { 'l' };
        // The screen first, because the rest may belong to it.
        for screen in [true, false] {
            for (mode, on) in &self.modes {
                if SECOND_SCREEN.contains(mode) == screen {
                    all += &format!("\x1b[?{mode}{}", sign(on));
                }
            }
        }
        for (mode, on) in &self.old_modes {
            all += &format!("\x1b[{mode}{}", sign(on));
        }
        if self.keypad {
            all += "\x1b=";
        }
        let mut all = all.into_bytes();
        for (set, name) in self.characters.iter().zip([b'(', b')']) {
            all.extend(set.iter().flat_map(|set| [0x1b, name, *set]));
        }
        if self.second_set {
            all.push(0x0e);
        }
        if !self.rows.is_empty() {
            all.extend([b"\x1b[", &self.rows[..], b"r"].concat());
        }
        all.extend(&self.open);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(bytes: &[u8]) -> Screen {
        let mut screen = Screen::default();
        bytes.iter().for_each(|byte| screen.follow(*byte));
        screen
    }

    /// What someone would read, without sequences.
    fn text(bytes: &[u8]) -> String {
        let (mut screen, mut text) = (Screen::default(), Vec::new());
        for byte in bytes {
            let was = screen.within;
            screen.follow(*byte);
            match (was, screen.within) {
                (Within::Text, Within::Text) if *byte >= b' ' => text.push(*byte),
                (Within::Text, Within::Character(_)) | (Within::Character(_), _) => {
                    text.push(*byte);
                }
                _ => {}
            }
        }
        String::from_utf8(text).unwrap()
    }

    /// What brings a terminal to the state after these bytes.
    fn before(bytes: &str) -> String {
        String::from_utf8(after(bytes.as_bytes()).sequences()).unwrap()
    }

    #[test]
    fn output_can_be_cut_anywhere() {
        let long = "t".repeat(700);
        for output in [
            "a\x1b[31mred\x1b[0m b",
            "a\x1b[?1049h\x1b[?25l\x1b[2J\x1b[Hfull\x1b[?25h\x1b[?1049lb",
            "a\x1b[?1000;1006hb\x1b[?1000;1006l",
            "a\x1b]0;title\x07b\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\c",
            &format!("a\x1b]0;{long}\x07b\x1bP{long}\x1b\\c"),
            "a\x1b(0lqk\x1b(Bb\x1b)0\x0eq\x0fc",
            "a\x1b[2;20rb\x1b[r\x1b[4hc\x1b[4ld",
            "a\x1b=\x1b[?1hb\x1b[!pc\x1b[?2004hd\x1bce",
            "é € 😀 日本語 é",
            "a\x1b[3\x181mb\x1b[?2\x1b[?1hc",
        ] {
            let whole = output.as_bytes();
            for start in 0..=whole.len() {
                let mut kept = Kept::new(whole.len() - start);
                whole.chunks(3).for_each(|part| kept.add(part));
                assert_eq!(kept.start(), start as u64);
                assert_eq!(kept.end(), whole.len() as u64);
                let rest = kept.part(kept.start(), usize::MAX);
                assert_eq!(rest, whole[start..]);
                let again = [kept.before(), rest].concat();
                assert_eq!(after(&again), after(whole), "{start} of {output:?}");
                // Only text that wasn't forgotten, and nothing of a sequence. A character
                // is whole or gone.
                let shown = text(&again);
                assert!(text(whole).ends_with(&shown), "{start}: {shown:?}");
            }
        }
    }

    #[test]
    fn a_state_is_as_short_as_what_lasts() {
        for (output, state) in [
            ("ls\r\n\x1b[31mred", ""),
            (
                "\x1b[?1h\x1b[?1049h\x1b[?25l",
                "\x1b[?1049h\x1b[?1h\x1b[?25l",
            ),
            ("\x1b[?1049h\x1b[?25l\x1b[?25h\x1b[?1049l", "\x1b[?25h"),
            ("\x1b[?1049h\x1b[?47l", ""),
            ("\x1b[?2004h\x1b[3", "\x1b[?2004h\x1b[3"),
            ("\u{9b}?1h\u{9d}0;title", "\x1b[?1h\u{9d}0;title"),
            ("\x1b[?1h\x1b[2;5r\x1b=\x1bc", ""),
            ("\x1b[?2026h\x1b[?1048h\x1b[?12$p", ""),
            ("\x1b[2;5r\x1b(0", "\x1b(0\x1b[2;5r"),
        ] {
            assert_eq!(before(output), state, "{output:?}");
        }
        // However much a program tries.
        let many: String = (0..1000).map(|mode| format!("\x1b[?{mode}h")).collect();
        assert!(before(&many).len() < 1000);
        assert!(before(&format!("\x1b]0;{many}")).len() < 1000);
    }

    #[test]
    fn knows_the_second_screen() {
        let mut kept = Kept::new(4);
        for (output, second) in [
            ("\x1b[?1049h", true),
            ("long text", true),
            ("\x1b[?1049l", false),
        ] {
            kept.add(output.as_bytes());
            assert_eq!(kept.on_second_screen(), second);
        }
    }
}

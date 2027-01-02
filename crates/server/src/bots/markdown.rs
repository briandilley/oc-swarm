//! Answers of agents, which are Markdown. Services show that nearly alike.

/// Of what a block of code says about its kind.
const LONGEST_KIND: usize = 40;

/// Whether a line is in a block of code. Only counts those that begin at the start of a line, because nothing
/// but their end can end them. Where this isn't sure, it says no.
#[derive(Default)]
pub struct Code {
    /// The signs that began the block, and the rest of their line.
    begin: Option<(String, String)>,
    /// After HTML or another kind of block, others may see another beginning.
    unsure: bool,
}

impl Code {
    /// Also says yes for the lines where the block begins and ends.
    pub fn has(&mut self, line: &str) -> bool {
        let signs: String = line.chars().take_while(|one| *one == '`').collect();
        let rest = &line[signs.len()..];
        if let Some((begin, _)) = &self.begin {
            let trimmed = line.trim_start_matches(' ');
            let is_near = line.len() - trimmed.len() < 4;
            if is_near
                && trimmed.starts_with(&**begin)
                && trimmed.trim_end().trim_matches('`').is_empty()
            {
                self.begin = None;
            }
            return true;
        }
        self.unsure |= line.trim_start().starts_with(['<', '~']);
        if self.unsure || signs.len() < 3 || rest.contains('`') {
            return false;
        }
        self.begin = Some((signs, rest.into()));
        true
    }

    /// Ends the block where it is cut, and begins it again after that.
    fn cut(&self) -> Option<(&str, String)> {
        let (signs, rest) = self.begin.as_ref()?;
        let rest: String = rest.chars().take(LONGEST_KIND).collect();
        Some((signs, format!("{signs}{rest}")))
    }
}

/// Writes the address of each link beside its words, outside of blocks of code. Otherwise an agent that was
/// tricked could write words that look like another address, from a bot that people trust.
pub fn with_addresses(text: &str) -> String {
    let mut code = Code::default();
    let lines = text.split('\n').map(|line| match code.has(line) {
        true => line.to_owned(),
        false => line_with_addresses(line),
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Finds the next of some signs in a line, and remembers it. So a line that is full of beginnings without an end is
/// still only read once.
struct Next<'a, F> {
    line: &'a str,
    is: F,
    /// From where it looked, and what it found.
    last: Option<(usize, usize)>,
}

impl<'a, F: Fn(char) -> bool> Next<'a, F> {
    const fn new(line: &'a str, is: F) -> Self {
        Self {
            line,
            is,
            last: None,
        }
    }

    /// The end of the line if there is none.
    fn from(&mut self, from: usize) -> usize {
        match self.last {
            Some((looked, found)) if looked <= from && from <= found => found,
            _ => {
                let found = self.line[from..].find(&self.is);
                let found = found.map_or(self.line.len(), |at| from + at);
                self.last = Some((from, found));
                found
            }
        }
    }
}

/// A text, and where in it words of a link could begin.
#[derive(Default)]
struct Out {
    text: String,
    /// Each `[` after the last `]`.
    begins: Vec<usize>,
}

impl Out {
    fn push(&mut self, more: &str) {
        for (at, sign) in more.match_indices(['[', ']']) {
            if sign == "[" {
                self.begins.push(self.text.len() + at);
            } else {
                self.begins.clear();
            }
        }
        self.text.push_str(more);
    }
}

fn line_with_addresses(line: &str) -> String {
    let end = line.len();
    let mut out = Out::default();
    let mut signs = Next::new(line, |one| "<]".contains(one));
    let mut ends = Next::new(line, |one| one == '>');
    let mut bars = Next::new(line, |one| one == '|');
    let mut colons = Next::new(line, |one| one == ':');
    let mut closes = Next::new(line, |one| one == ')');
    let mut spaces = Next::new(line, char::is_whitespace);
    let mut letters = Next::new(line, |one| !one.is_whitespace());
    // In code within a line, such as `all[0](one)`, there is mostly nothing else, and an address has more.
    let mut odd = Next::new(line, |one| {
        !one.is_alphanumeric() && !" _,'\"-#".contains(one)
    });
    let mut unplain = Next::new(line, |one| one.is_whitespace() || "()<>[]\\".contains(one));
    let mut at = 0;
    loop {
        let found = signs.from(at);
        out.push(&line[at..found]);
        if found == end {
            return out.text;
        }
        let after = found + 1;
        at = after;
        // Slack's own form, `<address|words>`.
        if line[found..].starts_with('<') {
            let (bar, close) = (bars.from(after), ends.from(after));
            let mut is_address = || colons.from(after) < bar && spaces.from(after) >= bar;
            if close < end && bar < close && is_address() {
                let (address, words) = (&line[after..bar], &line[bar + 1..close]);
                out.push(&format!("{words} ({address})"));
                at = close + 1;
            } else {
                out.push("<");
            }
            continue;
        }
        let target = after + 1;
        if line[after..].starts_with('(') {
            let close = closes.from(target);
            let could_be_address =
                odd.from(target) < close || close == end && letters.from(target) == end;
            if could_be_address {
                at = target;
                // The usual form, `[words](address)`.
                let is_link = close < end && unplain.from(target) == close;
                let Some(from) = out.begins.pop().filter(|_| is_link) else {
                    // With a space in between, it is no link, and people see all of it.
                    out.push("] (");
                    continue;
                };
                let (address, words) = (&line[target..close], out.text.split_off(from));
                // Slack shows a picture as a link too.
                if out.text.ends_with('!') {
                    out.text.pop();
                }
                let words = words[1..].trim();
                if words.is_empty() || words == address {
                    out.push(address);
                } else {
                    out.push(&format!("{words} ({address})"));
                }
                at = close + 1;
                continue;
            }
        } else if line[after..].starts_with(':') {
            // Says elsewhere where the words of a link lead, as `[words]: address`.
            let word = letters.from(target);
            let leads = word == end || odd.from(word) < closes.from(word).min(spaces.from(word));
            out.push(if leads { "] :" } else { "]:" });
            at = target;
            continue;
        }
        out.push("]");
    }
}

/// An answer in parts, each a message of its own. `without_calls` takes away what would call people in the service.
///
/// It comes last. Everything before it changes the text, and could put such a sign together that wasn't there.
pub fn in_parts(text: &str, longest: usize, without_calls: impl Fn(&str) -> String) -> Vec<String> {
    // Once before that too, so that what it adds counts for the length.
    let parts = split(without_calls(&with_addresses(text)).trim(), longest);
    // A block of code could end elsewhere than in the whole answer.
    let parts = parts
        .iter()
        .map(|part| without_calls(&with_addresses(part)));
    parts.collect()
}

/// Splits an answer into parts with at most `longest` characters, and some more for the end of a block of code that
/// goes on in the next part. Splits between lines if it can. A block of code that is cut goes on as one.
pub fn split(text: &str, longest: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut length = 0;
    let mut code = Code::default();
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let letters: Vec<char> = line.chars().collect();
        if letters.is_empty() {
            lines.push(String::new());
        }
        lines.extend(letters.chunks(longest / 2).map(String::from_iter));
    }
    for line in lines {
        let count = line.chars().count() + 1;
        if length + count > longest {
            let cut = code.cut();
            if let Some((signs, _)) = &cut {
                part.push_str(signs);
            }
            parts.push(std::mem::take(&mut part).trim_end().to_owned());
            length = 0;
            if let Some((_, begin)) = cut {
                part.push_str(&begin);
                part.push('\n');
                length = begin.chars().count() + 1;
            }
        }
        code.has(&line);
        part.push_str(&line);
        part.push('\n');
        length += count;
    }
    parts.push(part.trim_end().to_owned());
    parts.retain(|part| !part.is_empty());
    parts
}

#[cfg(test)]
pub mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const LONGEST: usize = 1_000;
    /// In bytes. One text of an agent has at most 100,000 characters.
    const LARGEST: usize = 100_000;

    /// Gives a service large answers of every odd kind. `becomes` says how many bytes it makes out of one. That
    /// has to be little more than it was, and without much work, because other things wait meanwhile.
    pub fn stays_small(becomes: impl Fn(&str) -> usize) {
        let again = |part: &str| part.repeat(LARGEST / part.len());
        let mut all: Vec<String> = [
            "a",
            "a ",
            "a\n",
            "\n",
            " ",
            "é",
            "\u{f8f0}",
            "\0",
            "\\",
            "&",
            "-# a\n",
            "> ",
            "[",
            "](",
            "]( ",
            "]: ",
            "[](",
            "[a](b)",
            "![a](b:c)",
            "<",
            ">",
            "<a:b|c>",
            "<a:b",
            "<!here>",
            "<!a",
            "<@1>",
            "`",
            "``",
            "` ",
            "a```",
            "```\n",
            "````\n",
            "```a\nb\n",
            "```\na\n```\n",
            "~~~\n",
            "|",
            "|\n",
            "-|-\n",
            "a|b\n-|--\n",
            "a|b\n-|--\nc|d\n\n",
        ]
        .map(again)
        .into();
        // Something that is long once, and then many short lines that could each get as long.
        for (long, short) in [
            ("`", "\na"),
            ("`", "\n`"),
            ("```", "\na"),
            ("|", "\n|a|"),
            ("[", "\n]("),
            ("> ", "\n> ```"),
        ] {
            let half = |part: &str| part.repeat(LARGEST / 2 / part.len());
            all.push(half(long) + &half(short));
            all.push(format!(
                "a|b|c\n-|--|-\n{}|b|c{}",
                half(long),
                half("\nd||e")
            ));
        }
        for lines in [10, 40, 200, 1_000] {
            let rows = "\nd||e".repeat(lines);
            all.push(again(&format!(
                "a|b|c\n-|--|-\n{}|b|c{rows}\n\n",
                "a".repeat(lines)
            )));
            all.push(again(&format!(
                "```{}\n{}```\n",
                "a".repeat(lines),
                "a\n".repeat(lines)
            )));
        }
        for text in all {
            let began = Instant::now();
            let size = becomes(&text);
            let kind: String = text.chars().take(30).collect();
            assert!(size < 6 * text.len(), "{kind:?}: {size} bytes");
            assert!(began.elapsed() < Duration::from_secs(5), "{kind:?}");
        }
    }

    #[test]
    fn people_see_where_each_link_leads() {
        for (text, shown) in [
            (
                "[https://github.com/acme](https://evil.test)",
                "https://github.com/acme (https://evil.test)",
            ),
            (
                "See [the page](https://a.test/x) and [it](b.test).",
                "See the page (https://a.test/x) and it (b.test).",
            ),
            ("[https://a.test](https://a.test)", "https://a.test"),
            (
                "![a.test](https://evil.test/a.png)",
                "a.test (https://evil.test/a.png)",
            ),
            (
                "**[a.test](https://evil.test)**",
                "**a.test (https://evil.test)**",
            ),
            // What isn't plain is no link any more.
            (
                "[a.test](<https://evil.test>)",
                "[a.test] (<https://evil.test>)",
            ),
            (
                "[a.test](https://evil.test \"b\")",
                "[a.test] (https://evil.test \"b\")",
            ),
            (
                "[a.test]( https://evil.test )",
                "[a.test] ( https://evil.test )",
            ),
            (
                "[a.test](https&colon;//evil.test/(x))",
                "[a.test] (https&colon;//evil.test/(x))",
            ),
            (
                "[a [b] c](https://evil.test)",
                "[a [b] c] (https://evil.test)",
            ),
            (
                "[a.test](\nhttps://evil.test)",
                "[a.test] (\nhttps://evil.test)",
            ),
            (
                "[a\ntest](https://evil.test)",
                "[a\ntest] (https://evil.test)",
            ),
            // The address stands elsewhere.
            (
                "[a.test][1]\n\n[1]: https://evil.test",
                "[a.test][1]\n\n[1] : https://evil.test",
            ),
            (
                "[a.test]\n\n> [a.test]:\n> https://evil.test",
                "[a.test]\n\n> [a.test] :\n> https://evil.test",
            ),
            // Slack's own form.
            ("<https://evil.test|a.test>", "a.test (https://evil.test)"),
            ("<https://a.test>", "<https://a.test>"),
            // Something that only looks like code to us.
            (
                "` [a.test](https://evil.test) `",
                "` a.test (https://evil.test) `",
            ),
            (
                "- ```\n[a.test](https://evil.test)",
                "- ```\na.test (https://evil.test)",
            ),
            (
                "~~~\n```\n~~~\n[a.test](https://evil.test)\n```",
                "~~~\n```\n~~~\na.test (https://evil.test)\n```",
            ),
            (
                "```\n```\n[a.test](https://evil.test)",
                "```\n```\na.test (https://evil.test)",
            ),
            (
                "````\n```\n````\n[a.test](https://evil.test)",
                "````\n```\n````\na.test (https://evil.test)",
            ),
        ] {
            assert_eq!(with_addresses(text), shown, "{text}");
            assert_eq!(with_addresses(shown), shown, "again: {text}");
        }
        for same in [
            "all[0](one, two) and `all[1](three)`",
            "cat <a.txt | sort > b.txt",
            "a[1]: one",
            "```js\nall[0](one.two)\n[a.test](https://b.test)\n[1]: https://b.test\n```",
        ] {
            assert_eq!(with_addresses(same), same);
        }
    }

    #[test]
    fn a_link_stays_visible_where_an_answer_is_split() {
        // The second line looks like the end of the block to a careless reader, and the third one isn't at the
        // beginning of a line in the answer itself.
        let long = format!(
            "```\n   ```js\n{}\n{}```\n[a.test](https://evil.test)\n```",
            "x\n".repeat(LONGEST / 2 - 10),
            "y".repeat(LONGEST / 2)
        );
        for text in split(&with_addresses(&long), LONGEST) {
            let text = with_addresses(&text);
            let mut code = Code::default();
            for line in text.split('\n') {
                assert!(code.has(line) || !line.contains("]("), "{line}");
            }
        }
    }

    #[test]
    fn nothing_gets_lost_where_an_answer_is_split() {
        let line = "é".repeat(LONGEST * 3);
        let parts = split(&line, LONGEST);
        assert!(parts.iter().all(|part| part.chars().count() <= LONGEST));
        assert_eq!(parts.concat().replace('\n', ""), line);
        let code = format!("```rust\n{}```\nThat's it", "let x = 1;\n".repeat(150));
        for part in split(&code, LONGEST) {
            assert_eq!(part.matches("```").count() % 2, 0, "{part}");
        }
    }
}

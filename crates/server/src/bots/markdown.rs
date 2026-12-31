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

/// Whether what follows could be an address. In code within a line, such as `all[0](one)`, it mostly can't.
fn could_be_address(text: &str) -> bool {
    let end = text.find([')', '\n']).unwrap_or(text.len());
    let is_word = |one: char| one.is_alphanumeric() || " _,'\"-#".contains(one);
    !text[..end].chars().all(is_word) || text[..end].trim().is_empty() && end == text.len()
}

fn line_with_addresses(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(['<', ']']) {
        let (before, found) = rest.split_at(at);
        out.push_str(before);
        // Slack's own form, `<address|words>`.
        if let Some(sign) = found.strip_prefix('<') {
            let link = sign.split_once('>').and_then(|(sign, after)| {
                let (address, words) = sign.split_once('|')?;
                Some((address, words, after))
            });
            let is_address = |one: &str| one.contains(':') && !one.contains(char::is_whitespace);
            match link.filter(|(address, ..)| is_address(address)) {
                Some((address, words, after)) => {
                    out.push_str(&format!("{words} ({address})"));
                    rest = after;
                }
                None => {
                    out.push('<');
                    rest = sign;
                }
            }
            continue;
        }
        let after = &found[1..];
        if let Some(target) = after.strip_prefix('(').filter(|one| could_be_address(one)) {
            // The usual form, `[words](address)`.
            let is_plain = |one: char| !one.is_whitespace() && !"()<>[]\\".contains(one);
            let end = target
                .find(')')
                .filter(|end| target[..*end].chars().all(is_plain));
            let words = out.rfind('[').filter(|from| !out[*from..].contains(']'));
            if let (Some(end), Some(from)) = (end, words) {
                let (address, words) = (&target[..end], out.split_off(from));
                // Slack shows a picture as a link too.
                if out.ends_with('!') {
                    out.pop();
                }
                let words = words[1..].trim();
                if words.is_empty() || words == address {
                    out.push_str(address);
                } else {
                    out.push_str(&format!("{words} ({address})"));
                }
                rest = &target[end + 1..];
            } else {
                // With a space in between, it is no link, and people see all of it.
                out.push_str("] (");
                rest = target;
            }
        } else if let Some(target) = after.strip_prefix(':') {
            // Says elsewhere where the words of a link lead, as `[words]: address`.
            let word = target.split_whitespace().next().unwrap_or_default();
            let leads = target.trim().is_empty() || could_be_address(word);
            out.push_str(if leads { "] :" } else { "]:" });
            rest = target;
        } else {
            out.push(']');
            rest = after;
        }
    }
    out.push_str(rest);
    out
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
mod tests {
    use super::*;

    const LONGEST: usize = 1_000;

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

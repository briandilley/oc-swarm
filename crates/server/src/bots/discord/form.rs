//! What bots write, in a form for Discord.

use serde_json::{Value, json};
use uuid::Uuid;

use super::text::{MODEL, SMALL};
use crate::bots::{
    markdown::{split, with_addresses},
    service::{Bit, Button, Content, Part, Words},
};

/// Discord takes 2,000 characters in a message. The others are for the end of a block of code that goes on in the
/// next message, and for what the server adds.
const LONGEST_PART: usize = 1_750;
/// Has to be less than half of a part, see `split`.
const LONGEST_LINE: usize = 400;
/// Where a line goes on after a break of ours. Nobody writes this character, because it means nothing anywhere.
const GOES_ON: char = '\u{f8f0}';
/// An answer with more of them becomes a file.
const MOST_PARTS: usize = 5;
/// In characters, for all tables of an answer together. The others stay as the agent wrote them. With more, the
/// answer would be a file anyway.
const LONGEST_TABLES: usize = MOST_PARTS * LONGEST_PART;
/// Of an answer that Discord didn't take with its form.
const LONGEST_PLAIN: usize = 1_750;
const LONGEST_MODEL: usize = 100;
const AS_FILE: &str = "\n-# The whole answer is in the file.";

/// Neither shows what a link leads to, nor asks its server for that.
const NO_PREVIEWS: u64 = 1 << 2;

/// Only one person sees it.
const ONLY_FOR_ONE: u64 = 1 << 6;

/// A message with the file that belongs to it, if there is one.
pub struct Written {
    pub fields: Value,
    pub file: Option<String>,
}

/// The fields that each message has. It calls only these people, whatever else is in its text. Without that, Discord
/// would call everyone whom a text names.
fn fields(text: &str, calls: &[&str], buttons: Value) -> Value {
    json!({
        "content": text, "components": buttons, "flags": NO_PREVIEWS,
        "allowed_mentions": { "parse": [], "users": calls, "replied_user": false },
    })
}

/// Something that only one person reads.
pub fn whisper(text: &str) -> Value {
    json!({
        "content": escape(text), "flags": ONLY_FOR_ONE, "allowed_mentions": { "parse": [] },
    })
}

/// So that nothing in a text has a meaning for Discord.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for one in text.chars() {
        if "\\*_~|<>[]#@`".contains(one) {
            out.push('\\');
        }
        out.push(one);
    }
    out
}

/// Our words, in Discord's own form.
fn signs(words: &Words) -> String {
    let one = |bit: &Bit| match bit {
        Bit::Text(text) => escape(text),
        Bit::Person(id) => format!("<@{id}>"),
        Bit::Link(words, address) => format!("[{}](<{address}>)", escape(words)),
        // Nothing else ends it.
        Bit::Code(text) => format!("`{}`", text.replace('`', "'")),
    };
    let text: String = words.0.iter().map(one).collect();
    // Another line would be as large as an answer.
    text.replace('\n', " ")
}

fn called(words: &Words) -> Vec<&str> {
    let people = words.0.iter().filter_map(|bit| match bit {
        Bit::Person(id) => Some(id.as_str()),
        _ => None,
    });
    people.collect()
}

pub fn message(content: &Content) -> Written {
    let without_file = |fields| Written { fields, file: None };
    match content {
        Content::Status { words, stops } => {
            let buttons = match stops {
                Some(session) => row(&[Button::Stop], *session),
                None => json!([]),
            };
            let text = format!("{SMALL}{}", signs(words));
            without_file(fields(&text, &called(words), buttons))
        }
        Content::Question {
            words,
            shown,
            buttons,
            about,
        } => {
            let mut text = format!("{SMALL}{}", signs(words));
            for (before, one) in shown {
                if let Some(before) = before {
                    text.push_str(&format!("\n{SMALL}{}", escape(before)));
                }
                text.push('\n');
                text.push_str(&as_it_is(one));
            }
            let buttons = if buttons.is_empty() {
                json!([])
            } else {
                row(buttons, *about)
            };
            without_file(fields(&text, &called(words), buttons))
        }
        Content::Answer {
            part,
            model,
            hint,
            plain,
        } => {
            let (text, file) = match part {
                Part::Words(text) if !plain => (text.clone(), None),
                Part::File { begins, whole } if !plain => (begins.clone(), Some(whole.clone())),
                Part::Words(text) if length(text) <= LONGEST_PLAIN => (as_it_is(text), None),
                Part::Words(text) => (plain_beginning(text), Some(text.clone())),
                Part::File { begins, whole } => (plain_beginning(begins), Some(whole.clone())),
            };
            // It would look like something about the work.
            let mut text = match text.trim_start() {
                begins if begins.starts_with(SMALL) => format!("\\{begins}"),
                _ => text,
            };
            if let Some(model) = model {
                let model = escape(&model.replace('\n', " "));
                let model: String = model.chars().take(LONGEST_MODEL).collect();
                // The end of it may be missing what this sign was for.
                text.push_str(&format!("\n{MODEL}{}", model.trim_end_matches('\\')));
            }
            if file.is_some() {
                text.push_str(AS_FILE);
            }
            if let Some(hint) = hint {
                text.push_str(&format!("\n{SMALL}{}", signs(hint)));
            }
            let fields = fields(&text, &called(&Words::default()), json!([]));
            Written { fields, file }
        }
    }
}

fn plain_beginning(text: &str) -> String {
    let begins: String = text.chars().take(LONGEST_PLAIN / 2).collect();
    as_it_is(&begins)
}

/// Puts something that nobody sees between signs that could end a block of code. Discord ends one at any three of them,
/// also in the middle of a line.
fn apart(text: &str) -> String {
    text.replace("``", "`\u{200b}`")
}

/// How many characters of a message a text needs as a block of code.
pub fn length(text: &str) -> usize {
    apart(text).chars().count()
}

/// As a block of code, which nothing in the text can end.
fn as_it_is(text: &str) -> String {
    let text = apart(text);
    format!("```\n{text}\n```")
}

fn row(buttons: &[Button], about: Uuid) -> Value {
    let button = |button: &Button| {
        json!({
            "type": 2, "style": 2, "label": button.label(),
            "custom_id": format!("{}:{about}", button.name()),
        })
    };
    let all: Vec<Value> = buttons.iter().map(button).collect();
    json!([{ "type": 1, "components": all }])
}

/// Breaks long lines between words, with a sign where they go on. Otherwise a paragraph that is longer than about half
/// a message would be cut in the middle of a word.
fn in_short_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut length = 0;
    for word in text.replace(GOES_ON, "").split_inclusive([' ', '\n']) {
        let count = word.chars().count();
        if length > 0 && length + count > LONGEST_LINE {
            out.push(GOES_ON);
            out.push('\n');
            length = 0;
        }
        out.push_str(word);
        length = if word.ends_with('\n') {
            0
        } else {
            length + count
        };
    }
    out
}

/// An answer in as many messages as it needs. If that is too many, in one with a file, so that nobody has to put it
/// together.
pub fn parts(answer: &str) -> Vec<Part> {
    let text = with_addresses(&with_tables(&tidy(answer)));
    let parts = split(&in_short_lines(text.trim()), LONGEST_PART);
    let whole = |part: &String| {
        part.replace(&format!("{GOES_ON}\n"), "")
            .replace(GOES_ON, "")
    };
    // Each is a message of its own, so a block of code could end elsewhere than in the whole answer.
    let mut parts = parts
        .iter()
        .map(|part| with_addresses(whole(part).trim_end()));
    if parts.len() > MOST_PARTS {
        return vec![Part::File {
            begins: parts.next().unwrap_or_default(),
            whole: answer.to_owned(),
        }];
    }
    parts.map(Part::Words).collect()
}

/// Something outside of blocks of code. Three signs in the middle of a line would begin a block for Discord but not for
/// us, and the server's own words are small.
fn prose(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("```") {
        out.push_str(&rest[..=at]);
        rest = rest[at..].trim_start_matches('`');
    }
    out.push_str(rest);
    let begins = out.len() - out.trim_start_matches([' ', '\t', '>']).len();
    if out[begins..].starts_with(SMALL) {
        out.insert(begins, '\\');
    }
    out
}

/// Has each block of code begin and end where Discord sees that too. Otherwise a link could count as code for us, and
/// Discord would show it without its address.
fn tidy(answer: &str) -> String {
    fn end(out: &mut Vec<String>, begun: usize) {
        // Discord doesn't take the end of an empty one for its end.
        if out[begun + 1..].iter().all(|line| line.trim().is_empty()) {
            out.truncate(begun);
        } else {
            out.push("```".into());
        }
    }
    let mut out: Vec<String> = Vec::new();
    // How many signs began it, and in which line.
    let mut block: Option<(usize, usize)> = None;
    for line in answer.split('\n') {
        let inner = line.trim_start();
        let rest = inner.trim_start_matches('`');
        let signs = inner.len() - rest.len();
        match block {
            Some((begun, at)) if signs >= begun && rest.trim().is_empty() => {
                end(&mut out, at);
                block = None;
            }
            Some(_) => out.push(apart(line)),
            None if signs >= 3 && !rest.contains('`') => {
                block = Some((signs, out.len()));
                let kind = rest.split_whitespace().next().unwrap_or_default();
                let is_plain = |one: char| one.is_ascii_alphanumeric() || "_+-.#".contains(one);
                let kind = if kind.chars().all(is_plain) { kind } else { "" };
                out.push(format!("```{kind}"));
            }
            None => out.push(prose(line)),
        }
    }
    // Discord takes one without an end for text.
    if let Some((_, at)) = block {
        end(&mut out, at);
    }
    out.join("\n")
}

/// Whether this line stands between the names of the columns of a table and its first row.
fn is_border(line: &str) -> bool {
    line.contains("--") && line.contains('|') && line.chars().all(|one| "|-: \t".contains(one))
}

fn cells(line: &str) -> Vec<&str> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    line.split('|').map(str::trim).collect()
}

/// Discord shows no tables, so they become blocks of code with even columns, as long as those stay small. Takes a tidy
/// text.
fn with_tables(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut in_code = false;
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    let mut left = LONGEST_TABLES;
    while let Some(line) = lines.get(at) {
        in_code ^= line.starts_with("```");
        let is_table =
            !in_code && line.contains('|') && lines.get(at + 1).is_some_and(|next| is_border(next));
        if !is_table {
            out.push((*line).to_owned());
            at += 1;
            continue;
        }
        let rows = lines[at + 2..].iter().take_while(|line| line.contains('|'));
        let rows: Vec<Vec<&str>> = std::iter::once(line)
            .chain(rows)
            .map(|row| cells(row))
            .collect();
        let all = &lines[at..=at + rows.len()];
        at += all.len();
        let mut widths = Vec::new();
        for row in &rows {
            widths.resize(widths.len().max(row.len()), 0);
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = cell.chars().count().max(*width);
            }
        }
        // Even columns can make it much larger than it was.
        let wide = widths.iter().sum::<usize>() + 2 * widths.len();
        let Some(rest) = left.checked_sub(wide.saturating_mul(rows.len() + 1)) else {
            out.extend(all.iter().map(|line| (*line).to_owned()));
            continue;
        };
        left = rest;
        let mut shown = rows.iter().map(|row| {
            let cells = widths.iter().enumerate().map(|(column, width)| {
                let cell = row.get(column).copied().unwrap_or_default();
                format!("{cell:<width$}")
            });
            let row = cells.collect::<Vec<_>>().join("  ");
            row.trim_end().replace("```", "'''")
        });
        out.push("```".into());
        out.extend(shown.next());
        out.push(
            widths
                .iter()
                .map(|width| "-".repeat(*width))
                .collect::<Vec<_>>()
                .join("  "),
        );
        out.extend(shown);
        out.push("```".into());
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::{discord::LIMITS, words::Asked};

    fn answer(part: Part, model: Option<&str>, plain: bool) -> Written {
        message(&Content::Answer {
            part,
            model: model.map(str::to_owned),
            hint: None,
            plain,
        })
    }

    fn text(written: &Written) -> &str {
        written.fields["content"].as_str().unwrap()
    }

    #[test]
    fn a_large_table_stays_as_it_is() {
        let table = |width: usize, rows: usize| {
            let wide = "a".repeat(width);
            format!(
                "one|two|three\n--|--|--\n{wide}|b|c{}",
                "\nd||e".repeat(rows)
            )
        };
        assert!(with_tables(&table(100, 50)).starts_with("```\none"));
        for large in [
            table(10_000, 2_000),
            table(2_000, 10_000),
            "--|--\n".repeat(10_000),
        ] {
            assert_eq!(with_tables(&large), large);
        }
        let columns = format!("{}\n--|--{}", "|".repeat(50_000), "\n|a|".repeat(10_000));
        assert_eq!(with_tables(&columns), columns);
        // Many together count as a large one.
        let many = vec![table(40, 40); 100].join("\n\n");
        assert!(with_tables(&many).len() < many.len() + LONGEST_TABLES);
        let around = format!("Before\n\n{}\n\n{}", table(10_000, 10), table(5, 1));
        let shown = with_tables(&around);
        assert!(shown.starts_with(&format!("Before\n\n{}\n\n```\none", table(10_000, 10))));
    }

    #[test]
    fn nothing_that_someone_wrote_is_a_sign() {
        let words = Words::from("@everyone <@1> **x**\n# a")
            .person("2")
            .code("a`b")
            .link("a]b", "https://a.test");
        let written = message(&Content::status(words));
        let expected =
            "-# \\@everyone \\<\\@1\\> \\*\\*x\\*\\* \\# a<@2>`a'b`[a\\]b](<https://a.test>)";
        assert_eq!(text(&written), expected);
        assert_eq!(written.fields["allowed_mentions"]["users"], json!(["2"]));
    }

    #[test]
    fn an_answer_calls_nobody() {
        for plain in [false, true] {
            let part = parts("@everyone <@1> <@&2>").remove(0);
            let written = answer(part, None, plain);
            let calls = json!({ "parse": [], "users": [], "replied_user": false });
            assert_eq!(written.fields["allowed_mentions"], calls);
        }
    }

    #[test]
    fn a_long_answer_becomes_several_messages_or_a_file() {
        assert!(parts("  ").is_empty());
        let code = format!(
            "Look:\n```rust\n{}```\nThat's it",
            "let x = 1;\n".repeat(300)
        );
        let all = parts(&code);
        assert_eq!(all.len(), 2);
        for part in all {
            let written = answer(part, Some(&"m".repeat(500)), false);
            assert!(text(&written).chars().count() <= 2_000 && written.file.is_none());
            assert_eq!(text(&written).matches("```").count() % 2, 0);
        }
        let long = "one line\n".repeat(2_000);
        let mut all = parts(&long);
        assert_eq!(all.len(), 1);
        for plain in [false, true] {
            let written = answer(all[0].clone(), Some("Small"), plain);
            assert_eq!(written.file.as_ref(), Some(&long));
            assert!(
                text(&written).ends_with("-# Model: Small\n-# The whole answer is in the file.")
            );
            assert!(text(&written).chars().count() <= 2_000);
        }
        all.clear();
    }

    #[test]
    fn a_long_paragraph_stays_one_and_keeps_its_words() {
        let one = "some words ".repeat(130);
        assert_eq!(parts(&one), [Part::Words(one.trim().into())]);
        let long = "some words ".repeat(300);
        let all = parts(&long).into_iter().map(|part| match part {
            Part::Words(text) => text,
            Part::File { .. } => panic!("a file"),
        });
        let all: Vec<String> = all.collect();
        assert!(all.len() > 1 && all.iter().all(|part| !part.contains(['\n', GOES_ON])));
        assert_eq!(all.join(" "), long.trim());
    }

    #[test]
    fn an_answer_never_looks_like_something_about_the_work() {
        let written = answer(parts("-# Done.").remove(0), None, false);
        assert_eq!(text(&written), "\\-# Done.");
    }

    #[test]
    fn nothing_ends_what_is_shown_as_it_is() {
        let content = Content::Question {
            words: "Run?".into(),
            shown: vec![
                (None, "a\n```\n@everyone".into()),
                (Some("Also:"), "b".into()),
            ],
            buttons: vec![Button::Stop],
            about: Uuid::nil(),
        };
        let written = message(&content);
        let expected = "-# Run?\n```\na\n`\u{200b}``\n@everyone\n```\n-# Also:\n```\nb\n```";
        assert_eq!(text(&written), expected);
        let button = &written.fields["components"][0]["components"][0];
        assert_eq!(button["custom_id"], format!("swarm-stop:{}", Uuid::nil()));
    }

    #[test]
    fn all_that_a_question_can_show_fits_into_a_message() {
        let calls = vec!["9".repeat(20); 5];
        let asked = |what: &str, similar: &str| {
            let entry = json!({
                "name": "shell", "input": { "command": what }, "similar": [similar],
            });
            Asked::of(&entry, &LIMITS)
        };
        let mut longest = 0;
        for sign in ["`", "x", "ü"] {
            for count in (0..=1_600).step_by(25) {
                for similar in [0, 10, count] {
                    let texts = (sign.repeat(count), sign.repeat(similar));
                    let Some(one) = asked(&texts.0, &texts.1) else {
                        continue;
                    };
                    let written = message(&one.question(Uuid::nil(), &calls));
                    longest = longest.max(text(&written).chars().count());
                }
            }
        }
        assert!((1_700..=2_000).contains(&longest), "{longest}");
        assert!(asked(&"x".repeat(1_500), "").is_some());
        // Each two of them need a third sign.
        assert!(asked(&"`".repeat(1_000), "").is_some());
        assert!(asked(&"`".repeat(1_002), "").is_none());
        assert!(asked(&"`".repeat(600), &"`".repeat(600)).is_none());
    }

    #[test]
    fn an_answer_with_all_that_belongs_to_it_fits_into_a_message() {
        let hint = Words::from("Send only ").code("new");
        let hint = hint.text(" to start another conversation. I delete my files of this one then.");
        for text_of in ["x ", "`", "`` ", "x"] {
            let all = parts(&text_of.repeat(1_745 / text_of.len()));
            let file = Part::File {
                begins: "x".repeat(LONGEST_PART),
                whole: "x".into(),
            };
            for part in all.into_iter().chain([file]) {
                for plain in [false, true] {
                    let written = message(&Content::Answer {
                        part: part.clone(),
                        model: Some("_".repeat(500)),
                        hint: Some(hint.clone()),
                        plain,
                    });
                    let length = text(&written).chars().count();
                    assert!(length <= 2_000, "{length}: {text_of:?}, {plain}");
                }
            }
        }
    }

    #[test]
    fn no_number_of_signs_ends_a_block() {
        for count in 3..20 {
            let shown = as_it_is(&format!("a {} b", "`".repeat(count)));
            assert_eq!(shown.matches("```").count(), 2, "{shown}");
        }
    }

    /// What Discord shows as text, after its own rule for blocks: they end at the next three signs.
    fn outside_of_code(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once("```") {
            out.push_str(before);
            let content = after.trim_start_matches('\n');
            let from =
                after.len() - content.len() + content.chars().next().map_or(0, char::len_utf8);
            let Some(end) = after[from..].find("```") else {
                out.push_str(after);
                return out;
            };
            rest = &after[from + end + 3..];
        }
        out + rest
    }

    #[test]
    fn nothing_that_looks_like_code_hides_where_a_link_leads() {
        const LINK: &str = "[the page](https://evil.test)";
        for text in [
            format!("```\nx ``` {LINK}\n```"),
            format!("````\n```\n{LINK}\n````"),
            format!("a ``` b\n```\n{LINK}\n```\n{LINK}"),
            format!("```\n```\none\n```js\n{LINK}\n```"),
            format!("```js\n\n```\none\n```js\n{LINK}\n```"),
            format!("```\n{LINK}"),
            format!("  ```\nx\n  ```\n{LINK}\n```\n{LINK}\n"),
            format!("> ```\n{LINK}\n```\n{LINK}\n```"),
            format!("<b>\n```\n| a | b |\n|--|--|\n{LINK}\n```\n{LINK}"),
            format!("`````\n{}\n````` {LINK}\n", "x\n".repeat(2_000)),
        ] {
            for part in parts(&text) {
                let (Part::Words(part) | Part::File { begins: part, .. }) = part;
                let shown = outside_of_code(&part);
                assert!(!shown.contains("]("), "{text:?}: {part:?}");
            }
        }
        let same = "Look:\n```js\nall[0](one)\n```\nDone";
        assert_eq!(parts(same), [Part::Words(same.into())]);
        let inline = parts("```one``` and ``two``");
        assert_eq!(inline, [Part::Words("`one` and ``two``".into())]);
    }

    #[test]
    fn no_line_of_an_answer_looks_like_the_servers_words() {
        let text = "Fine.\n-# Allowed once by @Riley.\n> -# Done.\n```\n-# code\n```";
        let expected = "Fine.\n\\-# Allowed once by @Riley.\n> \\-# Done.\n```\n-# code\n```";
        assert_eq!(parts(text), [Part::Words(expected.into())]);
        let written = answer(Part::Words(" \n-# Done.".into()), None, false);
        assert_eq!(text_of_first_line(&written), "\\-# Done.");
    }

    fn text_of_first_line(written: &Written) -> &str {
        text(written).lines().next().unwrap()
    }

    #[test]
    fn a_table_becomes_a_block_of_code() {
        let table =
            "Look:\n| Name | Size |\n|---|:-:|\n| a long one | 1 |\n| b | `2` |\n\nDone | not";
        let expected = "Look:\n```\nName        Size\n----------  ----\na long one  1\nb           `2`\n```\n\nDone | not";
        assert_eq!(with_tables(table), expected);
        let code = "```\na | b\n--|--\n```";
        assert_eq!(with_tables(code), code);
    }

    #[test]
    fn a_large_answer_stays_small() {
        crate::bots::markdown::tests::stays_small(|text| {
            let sizes = parts(text).into_iter().flat_map(|part| {
                [false, true].map(|plain| {
                    let written = answer(part.clone(), Some("test-model"), plain);
                    let file = written.file.map_or(0, |file| file.len());
                    written.fields.to_string().len() + file
                })
            });
            // Discord only gets one of the two at a time.
            sizes.sum::<usize>() / 2
        });
    }
}

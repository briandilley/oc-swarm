//! What bots write, in a form for Discord.

use serde_json::{Value, json};
use uuid::Uuid;

use super::text::{MODEL, SMALL};
use crate::bots::{
    markdown::{Code, split, with_addresses},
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
/// Of an answer that Discord didn't take with its form.
const LONGEST_PLAIN: usize = 1_800;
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
                Part::Words(text) if text.chars().count() <= LONGEST_PLAIN => {
                    (as_it_is(text), None)
                }
                Part::Words(text) => (plain_beginning(text), Some(text.clone())),
                Part::File { begins, whole } => (plain_beginning(begins), Some(whole.clone())),
            };
            // It would look like something about the work.
            let mut text = match text.strip_prefix(SMALL) {
                Some(_) => format!("\\{text}"),
                None => text,
            };
            if let Some(model) = model {
                let model: String = model.chars().take(LONGEST_MODEL).collect();
                text.push_str(&format!("\n{MODEL}{}", escape(&model.replace('\n', " "))));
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

/// As a block of code, which nothing in the text can end.
fn as_it_is(text: &str) -> String {
    let text = text.replace("```", "``\u{200b}`");
    // The sign at its end could go together with those that end the block, and an empty one is none.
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
    let text = with_addresses(&with_tables(answer));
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

/// Discord shows no tables, so they become blocks of code with even columns.
fn with_tables(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut code = Code::default();
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    while let Some(line) = lines.get(at) {
        let is_table = !code.has(line)
            && line.contains('|')
            && lines.get(at + 1).is_some_and(|next| is_border(next));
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
        at += rows.len() + 1;
        let columns = rows.iter().map(Vec::len).max().unwrap_or_default();
        let width = |column: usize| {
            let cells = rows.iter().filter_map(|row| row.get(column));
            cells
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or_default()
        };
        let widths: Vec<usize> = (0..columns).map(width).collect();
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
        let expected = "-# Run?\n```\na\n``\u{200b}`\n@everyone\n```\n-# Also:\n```\nb\n```";
        assert_eq!(text(&written), expected);
        let button = &written.fields["components"][0]["components"][0];
        assert_eq!(button["custom_id"], format!("swarm-stop:{}", Uuid::nil()));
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
}

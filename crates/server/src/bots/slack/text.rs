//! What people write in Slack, in words for an agent, and what bots write, in a form for Slack.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::bots::{
    markdown::in_parts,
    service::{Attached, Bit, Button, Content, Part, Person, Said, Words},
    words::visible,
};

/// Slack takes 12,000 characters in all blocks of a message together. Some are for the end of a
/// block of code that goes on in the next message.
const LONGEST_PART: usize = 11_000;
/// An agent that writes more than this isn't answering a question any more.
const MOST_PARTS: usize = 5;
const LONGEST_PREVIEW: usize = 200;
/// Slack takes 3,000 there.
const LONGEST_SECTION: usize = 2_900;
const LONGEST_NAME: usize = 200;

/// The block of a message that says something about the work, and isn't an answer.
const STATUS: &str = "swarm-status";

/// Nothing for what nobody wrote, and for what the bot says about its own work.
pub fn said(message: &Value) -> Option<Said> {
    let text = |field: &str| message[field].as_str().map(str::to_owned);
    let blocks = message["blocks"].as_array().into_iter().flatten();
    let is_status = blocks.into_iter().any(|block| block["block_id"] == STATUS);
    let written = matches!(
        message["subtype"].as_str(),
        None | Some("file_share" | "thread_broadcast" | "bot_message")
    );
    if is_status || !written {
        return None;
    }
    Some(Said {
        at: text("ts")?,
        author: text("user").or_else(|| text("bot_id"))?,
        text: text("text").unwrap_or_default(),
        files: (message["files"].as_array().into_iter().flatten())
            .map(attached)
            .collect(),
    })
}

fn attached(file: &Value) -> Attached {
    let name = file["name"].as_str().or(file["title"].as_str());
    let name: String = name.unwrap_or("file").chars().take(LONGEST_NAME).collect();
    // Others are links to files elsewhere, or were deleted.
    let is_here = matches!(file["mode"].as_str(), Some("hosted" | "snippet"));
    let address = file["url_private_download"].as_str();
    let address = address.or(file["url_private"].as_str());
    Attached {
        // Macs put a narrow space into the names of screenshots.
        name: visible(&name.replace('/', "_").replace(['\u{202f}', '\n'], " ")),
        bytes: file["size"].as_i64().unwrap_or_default().max(0),
        address: address.filter(|_| is_here).map(str::to_owned),
    }
}

/// The IDs of everyone whom a text names.
pub fn mentioned(text: &str) -> Vec<String> {
    let parts = text.split("<@").skip(1);
    let ids = parts.filter_map(|part| part.split(['>', '|']).next());
    ids.map(str::to_owned).collect()
}

/// Takes Slack's own signs out of a text. Leaves out mentions of the bot itself.
pub fn in_words(text: &str, people: &HashMap<String, Person>, bot: &str) -> String {
    let mut words = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('<') {
        words.push_str(before);
        let Some((sign, after)) = after.split_once('>') else {
            // Slack writes every other one as &lt;.
            rest = after;
            continue;
        };
        rest = after;
        let (target, label) = match sign.split_once('|') {
            Some((target, label)) => (target, Some(label)),
            None => (sign, None),
        };
        if let Some(id) = target.strip_prefix('@') {
            if id == bot {
                // Nothing would stay between two spaces.
                if words.is_empty() || words.ends_with(char::is_whitespace) {
                    rest = rest.strip_prefix(' ').unwrap_or(rest);
                }
                continue;
            }
            let name = people.get(id).map(|person| person.name.as_str());
            words.push('@');
            words.push_str(name.or(label).unwrap_or(id));
        } else if let Some(id) = target.strip_prefix('#') {
            words.push('#');
            words.push_str(label.filter(|label| !label.is_empty()).unwrap_or(id));
        } else if let Some(all) = target.strip_prefix('!') {
            let name = all.split('^').next().unwrap_or(all);
            match label {
                Some(label) => words.push_str(label),
                None => {
                    words.push('@');
                    words.push_str(name);
                }
            }
        } else {
            let address = target.strip_prefix("mailto:").unwrap_or(target);
            match label {
                Some(label) if !address.ends_with(label) => {
                    words.push_str(&format!("{label} ({target})"));
                }
                _ => words.push_str(address),
            }
        }
    }
    words.push_str(rest);
    let words = words.replace("&lt;", "<").replace("&gt;", ">");
    words.replace("&amp;", "&").trim().to_owned()
}

/// For Slack's own form, where these begin a sign.
pub fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;")
}

/// Our words, in Slack's own form.
fn signs(words: &Words) -> String {
    let one = |bit: &Bit| match bit {
        Bit::Text(text) => escape(text),
        Bit::Person(id) => format!("<@{id}>"),
        Bit::Link(words, address) => {
            let address = escape(address).replace('|', "%7C");
            format!("<{address}|{}>", escape(words))
        }
        // Nothing else ends it.
        Bit::Code(text) => format!("`{}`", escape(&text.replace('`', "'"))),
    };
    words.0.iter().map(one).collect()
}

/// A message, as a short text for notifications and the blocks that people see.
pub fn message(content: &Content) -> (String, Value) {
    match content {
        Content::Status { words, stops } => {
            let words = signs(words);
            let mut blocks = vec![section(&words)];
            if let Some(session) = stops {
                blocks.push(actions(&[Button::Stop], *session));
            }
            (words, json!(blocks))
        }
        Content::Question {
            words,
            shown,
            buttons,
            about,
        } => {
            let words = signs(words);
            let mut blocks = vec![section(&words)];
            for (before, text) in shown {
                if let Some(before) = before {
                    blocks.push(json!({
                        "type": "context",
                        "elements": [{ "type": "plain_text", "emoji": false, "text": before }],
                    }));
                }
                blocks.push(as_it_is(text));
            }
            if !buttons.is_empty() {
                blocks.push(actions(buttons, *about));
            }
            (words, json!(blocks))
        }
        Content::Answer {
            part, model, plain, ..
        } => {
            let (Part::Words(text) | Part::File { begins: text, .. }) = part;
            let mut blocks = if *plain {
                plainly(text)
            } else {
                vec![json!({ "type": "markdown", "text": text })]
            };
            if let Some(model) = model {
                blocks.push(json!({
                    "type": "context",
                    "elements": [{ "type": "plain_text", "text": format!("Model: {model}") }],
                }));
            }
            (escape(&shortened(text)), json!(blocks))
        }
    }
}

/// Just the words, for what Slack didn't take with its form. Nothing in there is a sign.
fn plainly(text: &str) -> Vec<Value> {
    let letters: Vec<char> = text.chars().collect();
    let parts = letters.chunks(LONGEST_SECTION).map(String::from_iter);
    let parts = parts.filter(|part: &String| !part.trim().is_empty());
    let plain = parts.map(|part| {
        json!({
            "type": "section",
            "text": { "type": "plain_text", "emoji": false, "text": part },
        })
    });
    plain.collect()
}

fn as_it_is(text: &str) -> Value {
    json!({
        "type": "rich_text",
        "elements": [{
            "type": "rich_text_preformatted",
            "elements": [{ "type": "text", "text": text }],
        }],
    })
}

fn actions(buttons: &[Button], about: uuid::Uuid) -> Value {
    let button = |button: &Button| {
        json!({
            "type": "button", "action_id": button.name(), "value": about.to_string(),
            "text": { "type": "plain_text", "text": button.label() },
        })
    };
    let all: Vec<Value> = buttons.iter().map(button).collect();
    json!({ "type": "actions", "elements": all })
}

fn section(text: &str) -> Value {
    let text: String = text.chars().take(LONGEST_SECTION).collect();
    json!({
        "type": "section", "block_id": STATUS,
        "text": { "type": "mrkdwn", "text": text, "verbatim": true },
    })
}

/// An answer in as many messages as it needs.
pub fn parts(text: &str) -> Vec<Part> {
    let mut parts = in_parts(text, LONGEST_PART, without_calls);
    if parts.len() > MOST_PARTS {
        parts.truncate(MOST_PARTS);
        parts.push("The rest of this answer is too long for Slack. Ask for a shorter one.".into());
    }
    parts.into_iter().map(Part::Words).collect()
}

/// For a notification.
fn shortened(text: &str) -> String {
    let mut short: String = text.chars().take(LONGEST_PREVIEW).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

/// Slack's signs that call someone, a group or everyone, or that hide an address. An agent wrote the answer, so it
/// must not do either. All else stays as it is, such as `<!DOCTYPE html>`.
fn without_calls(text: &str) -> String {
    const SIGNS: [&str; 5] = ["channel", "here", "everyone", "subteam", "date"];
    let mut parts = text.split("<!");
    let mut out = String::from(parts.next().unwrap_or_default());
    for part in parts {
        let name = part.split(|one: char| !one.is_ascii_alphabetic()).next();
        let name = name.unwrap_or_default().to_ascii_lowercase();
        out.push_str(if SIGNS.contains(&&*name) {
            "<\u{200b}!"
        } else {
            "<!"
        });
        out.push_str(part);
    }
    out.replace("<@", "<\u{200b}@")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people() -> HashMap<String, Person> {
        let riley = Person {
            name: "Riley".into(),
            ..Person::default()
        };
        HashMap::from([("U1".into(), riley)])
    }

    fn written(text: &str) -> Vec<Value> {
        let parts = parts(text).into_iter();
        let message = parts.map(|part| {
            message(&Content::Answer {
                part,
                model: Some("Small".into()),
                hint: None,
                plain: false,
            })
        });
        message.map(|(_, blocks)| blocks).collect()
    }

    fn shown(text: &str) -> String {
        written(text)[0][0]["text"].as_str().unwrap().into()
    }

    #[test]
    fn an_agent_reads_words_instead_of_signs() {
        for (text, words) in [
            ("<@UBOT> fix the login", "fix the login"),
            ("please <@UBOT> fix it", "please fix it"),
            ("ask <@U1> or <@U2|alex>", "ask @Riley or @alex"),
            ("see <#C1|general> and <#C2>", "see #general and #C2"),
            ("<!here> and <!subteam^S1|@team>", "@here and @team"),
            ("<https://a.test/x>", "https://a.test/x"),
            ("<https://a.test/x|the page>", "the page (https://a.test/x)"),
            ("<https://a.test|a.test>", "https://a.test"),
            ("<mailto:a@b.test|a@b.test>", "a@b.test"),
            ("if a &lt; b &amp;&amp; c &gt; d", "if a < b && c > d"),
            ("&amp;lt;", "&lt;"),
            ("not < closed", "not  closed"),
        ] {
            assert_eq!(in_words(text, &people(), "UBOT"), words, "{text}");
        }
        assert_eq!(mentioned("hey <@UBOT|swarm>"), ["UBOT"]);
        assert_eq!(mentioned("hey <@UBOT2>"), ["UBOT2"]);
    }

    #[test]
    fn what_the_bot_says_about_its_work_is_no_message() {
        let mut one = json!({ "ts": "1.2", "user": "UBOT", "text": "Done" });
        assert!(said(&one).is_some());
        one["blocks"] = message(&Content::status("Done".into())).1;
        assert_eq!(said(&one), None);
        let joined = json!({ "ts": "1.2", "user": "U1", "subtype": "channel_join" });
        assert_eq!(said(&joined), None);
    }

    #[test]
    fn nothing_that_someone_wrote_is_a_sign() {
        let words = Words::from("<!channel> & ")
            .person("U1")
            .text(" ")
            .code("a`b <x>");
        let words = words.link("a|b>", "https://a.test");
        let (text, _) = message(&Content::status(words));
        let expected = "&lt;!channel&gt; &amp; <@U1> `a'b &lt;x&gt;`<https://a.test|a|b&gt;>";
        assert_eq!(text, expected);
    }

    #[test]
    fn a_long_answer_becomes_several_messages() {
        assert_eq!(written("Hello").len(), 1);
        assert!(written("  ").is_empty());
        let code = format!(
            "Look:\n```rust\n{}```\nThat's it",
            "let x = 1;\n".repeat(1500)
        );
        let all = written(&code);
        assert_eq!(all.len(), 2);
        for blocks in &all {
            let text = blocks[0]["text"].as_str().unwrap();
            assert!(text.chars().count() <= 12_000);
            assert_eq!(text.matches("```").count() % 2, 0);
        }
        assert_eq!(written(&"x\n".repeat(100_000)).len(), MOST_PARTS + 1);
    }

    #[test]
    fn an_answer_calls_nobody() {
        for all in [
            "<!channel>",
            "<!here|x>",
            "<!Everyone>",
            "<!subteam^S1>",
            "<!date^1^x^https://a.test|b>",
            "<@U1>",
            // Without the picture or the link, these would be signs.
            "<![](!channel)>",
            "<![](!here)>",
            "<![](!subteam^S1)>",
            "<![!channel|a](x.y)>",
            "<[](@U1)>",
            "<<x:|!channel>",
            "<<x:|@U1>",
        ] {
            let part = parts(&format!("{all} look & <b>")).remove(0);
            for plain in [false, true] {
                let part = part.clone();
                let (text, blocks) = message(&Content::Answer {
                    part,
                    model: None,
                    hint: None,
                    plain,
                });
                let blocks = blocks.to_string();
                assert!(!blocks.contains("<!") && !blocks.contains("<@"), "{blocks}");
                assert!(!text.contains('<'), "{text}");
            }
        }
        // Whoever copies this gets what the agent wrote.
        let page = "```html\n<!DOCTYPE html>\n<!-- one -->\n```";
        assert_eq!(shown(page), page);
    }

    #[test]
    fn an_answer_can_also_come_without_its_form() {
        let long = format!("**A** <b>\n{}", "é".repeat(5_000));
        let part = Part::Words(long.clone());
        let (text, plain) = message(&Content::Answer {
            part,
            model: None,
            hint: None,
            plain: true,
        });
        assert!(text.starts_with("**A** &lt;b&gt;"), "{text}");
        let plain = plain.as_array().unwrap();
        let whole = plain
            .iter()
            .map(|one| one["text"]["text"].as_str().unwrap());
        assert_eq!(whole.collect::<String>(), long);
        assert!(plain.iter().all(|one| one["text"]["type"] == "plain_text"));
    }

    #[test]
    fn only_files_in_slack_itself_have_an_address() {
        let address = "https://files.slack.com/files-pri/T1-F1/download/a.png";
        let file = |mode: &str| {
            attached(&json!({
                "name": "../a.png", "mode": mode, "size": 3, "url_private_download": address
            }))
        };
        let hosted = file("hosted");
        assert_eq!((&*hosted.name, hosted.bytes), (".._a.png", 3));
        assert_eq!(hosted.address.as_deref(), Some(address));
        assert_eq!(file("external").address, None);
        assert_eq!(file("tombstone").address, None);
    }

    #[test]
    fn a_large_answer_stays_small() {
        crate::bots::markdown::tests::stays_small(|text| {
            // Also before those are left out that are too many.
            let all = in_parts(text, LONGEST_PART, without_calls);
            let sizes = parts(text).into_iter().flat_map(|part| {
                [false, true].map(|plain| {
                    let (short, blocks) = message(&Content::Answer {
                        part: part.clone(),
                        model: Some("test-model".into()),
                        hint: None,
                        plain,
                    });
                    short.len() + blocks.to_string().len()
                })
            });
            let all = all.iter().map(String::len).sum::<usize>();
            all.max(sizes.sum::<usize>() / 2)
        });
    }
}

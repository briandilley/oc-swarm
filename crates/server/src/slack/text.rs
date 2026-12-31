//! What people write in Slack, in words for an agent, and what an agent writes, in a form for
//! Slack.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{
    client::{ALLOW, ALLOW_ALL, DONT_MERGE, MERGE, REFUSE, STATUS, STOP},
    files::Attached,
};
use crate::sessions::Answer;

/// Slack takes 12,000 characters in all blocks of a message together. Some are for the end of a
/// block of code that goes on in the next message.
const LONGEST_PART: usize = 11_000;
/// An agent that writes more than this isn't answering a question any more.
const MOST_PARTS: usize = 5;
const LONGEST_PREVIEW: usize = 200;
/// Slack takes 3,000 there.
const LONGEST_STATUS: usize = 2_900;
/// The most people whom a question calls.
const MOST_CALLED: usize = 5;
/// Of a whole thread, for a new session.
const LONGEST_THREAD: usize = 60_000;

#[derive(Clone)]
pub struct Person {
    pub name: String,
    pub is_guest: bool,
}

/// A message in a thread.
#[derive(Debug, PartialEq)]
pub struct Said {
    /// Its time, which is Slack's ID for it.
    pub at: String,
    pub author: String,
    pub text: String,
    pub files: Vec<Attached>,
    /// What became of its files, with why the agent doesn't get one.
    pub shown: Vec<(String, Option<&'static str>)>,
}

impl Said {
    /// Nothing for what nobody wrote, and for what the bot says about its own work.
    pub fn of(message: &Value) -> Option<Self> {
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
        Some(Self {
            at: text("ts")?,
            author: text("user").or_else(|| text("bot_id"))?,
            text: text("text").unwrap_or_default(),
            files: (message["files"].as_array().into_iter().flatten())
                .map(Attached::of)
                .collect(),
            shown: Vec::new(),
        })
    }
}

/// The IDs of everyone whom a text names.
pub fn mentioned(text: &str) -> Vec<String> {
    let parts = text.split("<@").skip(1);
    let ids = parts.filter_map(|part| part.split(['>', '|']).next());
    ids.map(str::to_owned).collect()
}

pub fn mentions(text: &str, id: &str) -> bool {
    mentioned(text).iter().any(|one| one == id)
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

/// What an agent hears about repositories, or nothing. `before` are those that the thread worked on
/// already. `may_propose` is whether an administrator lets them open pull requests.
pub fn repositories(names: &str, before: &str, may_propose: bool) -> String {
    let mut text = match names {
        "" => return String::new(),
        names => format!(
            " This channel has the repositories {names}. If the task needs one, get it with \
             open_repository first."
        ),
    };
    // The text that all agents of the swarm get tells them to ask before each of these.
    if may_propose {
        text.push_str(
            " You may commit, push your branch and open a pull request without asking, if the task \
             is to change something.",
        );
    }
    if !before.is_empty() {
        text.push_str(&format!(
            " You already have a branch from before in {before}, and opening it goes on there."
        ));
    }
    text
}

/// What an agent reads when a session begins.
pub fn introduction(channel: &str, starts_again: bool, repositories: &str) -> String {
    let again = if starts_again {
        " You worked in this thread before, but your files from then are deleted."
    } else {
        ""
    };
    format!(
        "You answer in a thread in the Slack channel #{channel}. Everyone there \
         reads the last thing that you write, so keep that short. Markdown works. You start \
         in an empty folder.{repositories}{again} Each message below begins with who wrote \
         it. Do what the last one asks.\n\n"
    )
}

/// One message, as an agent reads it.
/// `may` is whether its author can give the bot work.
pub fn message(said: &Said, people: &HashMap<String, Person>, bot: &str, may: bool) -> String {
    let who = if said.author == bot {
        "You answered".into()
    } else {
        let name = people.get(&said.author).map(|person| person.name.as_str());
        let only_talks = if may { "" } else { ", who can't give you work" };
        format!("{} wrote{only_talks}", name.unwrap_or("Someone"))
    };
    let mut message = format!("[{who}]\n{}", in_words(&said.text, people, bot));
    for (name, why_not) in &said.shown {
        message.push_str(&match why_not {
            None => format!("\n(With the file {name}.)"),
            Some(why_not) => format!("\n(With the file {name}, which you don't get: {why_not}.)"),
        });
    }
    message
}

/// Puts messages one after the other. If they are too long together, those after the first one go,
/// up to the newest that fit.
pub fn together(messages: &[String]) -> String {
    let Some((first, others)) = messages.split_first() else {
        return String::new();
    };
    let mut length = first.len();
    let mut kept = Vec::new();
    for one in others.iter().rev() {
        length += one.len();
        // The last one is what the agent has to do.
        if length > LONGEST_THREAD && !kept.is_empty() {
            break;
        }
        kept.push(one.as_str());
    }
    let mut parts = vec![first.as_str()];
    if kept.len() < others.len() {
        parts.push("[Some messages are left out here, because the thread is long]");
    }
    parts.extend(kept.into_iter().rev());
    parts.join("\n\n")
}

/// For Slack's own form, where these begin a sign.
pub fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;")
}

/// The message that says how far the agent is. With a button to stop it while it works.
pub fn status(text: &str, stops: Option<uuid::Uuid>) -> Value {
    let text: String = text.chars().take(LONGEST_STATUS).collect();
    let mut blocks = vec![section(&text)];
    if let Some(session) = stops {
        blocks.push(json!({
            "type": "actions",
            "elements": [{
                "type": "button", "action_id": STOP, "value": session.to_string(),
                "text": { "type": "plain_text", "text": "Stop" },
            }],
        }));
    }
    json!(blocks)
}

/// Characters that nobody sees, or that change the order of others. Like `HIDDEN` in the plugin's
/// `text.ts`.
fn is_hidden(one: char) -> bool {
    matches!(one,
        '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{a0}' | '\u{ad}' | '\u{34f}'
        | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
        | '\u{2000}'..='\u{200f}' | '\u{2028}'..='\u{202f}' | '\u{205f}'..='\u{206f}' | '\u{2800}'
        | '\u{3000}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Shows such characters by their number, because someone decides by this text.
pub fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for one in text.chars() {
        if is_hidden(one) {
            shown.push_str(&format!("⟨U+{:04X}⟩", u32::from(one)));
        } else {
            shown.push(one);
        }
    }
    shown
}

/// What an agent wants to do, as people in Slack see it.
pub struct Asked {
    is_command: bool,
    /// All of it.
    what: String,
    /// What it could then also do in this thread without asking.
    similar: String,
}

impl Asked {
    /// Nothing if it is too long to show all of it, because then nobody knows what they allow.
    pub fn of(entry: &Value) -> Option<Self> {
        let input = entry["input"].as_object()?;
        let command = input.get("command").and_then(Value::as_str);
        let mut parts: Vec<String> = command.map(visible).into_iter().collect();
        for (name, value) in input {
            if name == "command" && command.is_some() {
                continue;
            }
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            parts.push(format!("{}: {}", visible(name), visible(&value)));
        }
        let name = entry["name"].as_str()?;
        if command.is_none() {
            parts.insert(0, visible(name));
        }
        let similar = entry["similar"].as_array().into_iter().flatten();
        let similar: Vec<_> = similar.filter_map(Value::as_str).map(visible).collect();
        let asked = Self {
            is_command: name == "shell" && command.is_some(),
            what: parts.join("\n"),
            similar: similar.join("\n"),
        };
        let length = asked.what.chars().count() + asked.similar.chars().count();
        (length > 0 && length <= LONGEST_STATUS).then_some(asked)
    }

    /// As it is, whatever signs it has.
    fn shown(text: &str) -> Value {
        json!({
            "type": "rich_text",
            "elements": [{
                "type": "rich_text_preformatted",
                "elements": [{ "type": "text", "text": text }],
            }],
        })
    }

    /// The message that asks for it, with its short text. `id` is what the buttons are about.
    pub fn question(&self, id: uuid::Uuid, only: Option<&[String]>) -> (String, Value) {
        let mut words = String::from(if self.is_command {
            "The agent wants to run this command:"
        } else {
            "The agent wants to do this:"
        });
        call(&mut words, only);
        let mut blocks = vec![section(&words), Self::shown(&self.what)];
        let button = |action: &str, label: &str| button(action, label, id);
        let mut buttons = vec![button(ALLOW, "Allow once")];
        if !self.similar.is_empty() {
            blocks.push(json!({
                "type": "context",
                "elements": [{
                    "type": "plain_text", "emoji": false,
                    "text": "\"Allow for this thread\" also allows everything like this later:",
                }],
            }));
            blocks.push(Self::shown(&self.similar));
            buttons.push(button(ALLOW_ALL, "Allow for this thread"));
        }
        buttons.push(button(REFUSE, "Refuse"));
        blocks.push(json!({ "type": "actions", "elements": buttons }));
        (words, json!(blocks))
    }
}

/// Adds the people who can answer, so that they hear of it.
fn call(words: &mut String, only: Option<&[String]>) {
    for one in only.unwrap_or_default().iter().take(MOST_CALLED) {
        words.push_str(&format!(" <@{one}>"));
    }
}

fn button(action: &str, label: &str, about: uuid::Uuid) -> Value {
    json!({
        "type": "button", "action_id": action, "value": about.to_string(),
        "text": { "type": "plain_text", "text": label },
    })
}

/// Asks whether to merge. `what` is in Slack's own form, and `title` as someone wrote it.
pub fn merge_question(
    what: &str,
    title: &str,
    id: uuid::Uuid,
    only: Option<&[String]>,
) -> (String, Value) {
    let mut words = format!("Merge {what}?");
    call(&mut words, only);
    let title: String = visible(title).chars().take(LONGEST_STATUS).collect();
    let mut blocks = vec![section(&words)];
    if !title.is_empty() {
        blocks.push(Asked::shown(&title));
    }
    blocks.push(json!({
        "type": "actions",
        "elements": [button(MERGE, "Merge", id), button(DONT_MERGE, "Don't merge", id)],
    }));
    (words, json!(blocks))
}

pub const OVER: &str = "This doesn't wait for an answer any more.";

/// How a question ended, in Slack's own form. `allowed` is whether the agent got a yes, also without
/// a click.
pub fn how_it_ended(answered: Option<(Answer, &str)>, allowed: bool) -> String {
    match answered {
        Some((Answer::Once, by)) => format!("Allowed once by <@{by}>."),
        Some((Answer::Session, by)) => format!("Allowed for this thread by <@{by}>."),
        Some((Answer::Refuse, by)) => format!("Refused by <@{by}>."),
        None if allowed => "Allowed, by the settings of the bot or an earlier answer.".into(),
        None => OVER.into(),
    }
}

/// The same message once nobody has to answer it.
pub fn ended(words: &str, asked: Option<&Asked>) -> Value {
    let mut blocks = vec![section(words)];
    blocks.extend(asked.map(|asked| Asked::shown(&asked.what)));
    json!(blocks)
}

fn section(text: &str) -> Value {
    json!({
        "type": "section", "block_id": STATUS,
        "text": { "type": "mrkdwn", "text": text, "verbatim": true },
    })
}

/// An answer in as many messages as it needs, each with a short text for notifications. The last one
/// says which model wrote it.
pub fn answer(text: &str, model: &str) -> Vec<(String, Value)> {
    // Slack would tell everyone in the channel, because the agent wrote that.
    let text = text.replace("<!", "<\u{200b}!");
    let mut parts = split(text.trim());
    if parts.len() > MOST_PARTS {
        parts.truncate(MOST_PARTS);
        parts.push("The rest of this answer is too long for Slack. Ask for a shorter one.".into());
    }
    let last = parts.len().saturating_sub(1);
    let blocks = |(n, part): (usize, String)| {
        let mut blocks = vec![json!({ "type": "markdown", "text": part })];
        if n == last {
            blocks.push(json!({
                "type": "context",
                "elements": [{ "type": "plain_text", "text": format!("Model: {model}") }],
            }));
        }
        let mut preview: String = part.chars().take(LONGEST_PREVIEW).collect();
        if preview.len() < part.len() {
            preview.push('…');
        }
        (escape(&preview), json!(blocks))
    };
    parts.into_iter().enumerate().map(blocks).collect()
}

/// Splits between lines if it can. A block of code that is cut goes on as one.
fn split(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut length = 0;
    let mut code: Option<String> = None;
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let letters: Vec<char> = line.chars().collect();
        if letters.is_empty() {
            lines.push(String::new());
        }
        lines.extend(letters.chunks(LONGEST_PART / 2).map(String::from_iter));
    }
    for line in lines {
        let count = line.chars().count() + 1;
        if length + count > LONGEST_PART {
            if code.is_some() {
                part.push_str("```");
            }
            parts.push(std::mem::take(&mut part).trim_end().to_owned());
            length = 0;
            if let Some(begin) = &code {
                part.push_str(begin);
                part.push('\n');
                length = begin.chars().count() + 1;
            }
        }
        if line.trim_start().starts_with("```") {
            code = match code {
                Some(_) => None,
                None => Some(line.chars().take(40).collect()),
            };
        }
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

    fn people() -> HashMap<String, Person> {
        let riley = Person {
            name: "Riley".into(),
            is_guest: false,
        };
        HashMap::from([("U1".into(), riley)])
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
        assert!(mentions("hey <@UBOT|swarm>", "UBOT"));
        assert!(!mentions("hey <@UBOT2>", "UBOT"));
    }

    #[test]
    fn what_the_bot_says_about_its_work_is_no_message() {
        let mut message = json!({ "ts": "1.2", "user": "UBOT", "text": "Done" });
        assert!(Said::of(&message).is_some());
        message["blocks"] = status("Done", None);
        assert_eq!(Said::of(&message), None);
        let joined = json!({ "ts": "1.2", "user": "U1", "subtype": "channel_join" });
        assert_eq!(Said::of(&joined), None);
    }

    #[test]
    fn a_long_thread_keeps_its_first_and_newest_messages() {
        let long = "x".repeat(LONGEST_THREAD / 2 - 3);
        let messages = ["first", "second", &long, &long].map(str::to_owned);
        let kept = together(&messages);
        assert!(
            kept.starts_with("first\n\n[Some messages"),
            "{}",
            &kept[..80]
        );
        assert_eq!(kept.matches(&long).count(), 2);
        let short = ["first", "second"].map(str::to_owned);
        assert_eq!(together(&short), "first\n\nsecond");
        // Whatever it takes.
        let huge = ["first".to_owned(), "x".repeat(LONGEST_THREAD * 2)];
        assert!(together(&huge).ends_with('x'));
    }

    #[test]
    fn a_long_answer_becomes_several_messages() {
        assert_eq!(answer("Hello", "Small").len(), 1);
        assert!(answer("  ", "Small").is_empty());
        let code = format!(
            "Look:\n```rust\n{}```\nThat's it",
            "let x = 1;\n".repeat(1500)
        );
        let parts = answer(&code, "Small");
        assert_eq!(parts.len(), 2);
        for (n, (_, blocks)) in parts.iter().enumerate() {
            let text = blocks[0]["text"].as_str().unwrap();
            assert!(text.chars().count() <= 12_000);
            assert_eq!(text.matches("```").count() % 2, 0, "{n}");
            assert_eq!(blocks[1].is_object(), n == 1);
        }
        let line = "é".repeat(30_000);
        let whole: String = split(&line).concat().replace('\n', "");
        assert_eq!(whole, line);
        assert_eq!(
            answer(&"x\n".repeat(100_000), "Small").len(),
            MOST_PARTS + 1
        );
    }

    #[test]
    fn an_answer_calls_nobody() {
        let (text, blocks) = answer("<!channel> look & <b>", "Small").remove(0);
        assert!(!blocks.to_string().contains("<!channel>"), "{blocks}");
        assert!(!text.contains('<'), "{text}");
    }
}

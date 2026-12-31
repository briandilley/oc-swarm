//! What people write in Discord, in words for an agent.

use std::collections::HashMap;

use serde_json::Value;

use crate::bots::{
    service::{Attached, Person, Said},
    words::{readable, visible},
};

const LONGEST_NAME: usize = 200;
/// Of what someone answers to or passes on.
const LONGEST_QUOTE: usize = 4_000;
/// Discord's IDs begin with a time, counted from here in milliseconds.
const FIRST_MOMENT: u64 = 1_420_070_400_000;

/// How each message of the bot begins that says something about the work, and isn't an answer. It makes them small.
pub const SMALL: &str = "-# ";
/// How the line begins that the server adds to an answer.
pub const MODEL: &str = "-# Model: ";

/// An ID so that later ones sort after earlier ones, also as text.
pub fn sorted(id: &str) -> String {
    format!("{id:0>20}")
}

/// The same as Discord has it.
pub fn bare(id: &str) -> &str {
    id.trim_start_matches('0')
}

/// When something with this ID was made, in milliseconds.
pub fn time_of(id: &str) -> u64 {
    let id: u64 = id.parse().unwrap_or_default();
    (id >> 22) + FIRST_MOMENT
}

/// The first ID of that time.
pub fn id_at(time: u64) -> String {
    (time.saturating_sub(FIRST_MOMENT) << 22).to_string()
}

fn author_of(message: &Value) -> Option<&str> {
    message["author"]["id"].as_str()
}

/// Whether a person wrote it. Two bots could answer each other for ever.
pub fn is_by_person(message: &Value) -> bool {
    let author = &message["author"];
    author["bot"] != true && author["system"] != true && message["webhook_id"].is_null()
}

/// Whether a message names someone, or answers them so that they hear of it.
pub fn calls(message: &Value, account: &str) -> bool {
    let all = message["mentions"].as_array().into_iter().flatten();
    all.into_iter().any(|one| one["id"] == account)
}

/// The roles that a message names.
pub fn called_roles(message: &Value) -> impl Iterator<Item = &str> {
    let all = message["mention_roles"].as_array().into_iter().flatten();
    all.filter_map(Value::as_str)
}

/// What someone wrote. Numbers that only look like a person become plain text, because the server would ask Discord for
/// each.
fn content_of(message: &Value) -> String {
    let content = message["content"].as_str().unwrap_or_default();
    let Some(real) = message["mentions"].as_array() else {
        return content.into();
    };
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let person = sign(rest).and_then(|(sign, after)| Some((person_in(sign)?, after)));
        match person {
            Some((id, after)) if !real.iter().any(|one| one["id"] == id) => {
                out.push('@');
                out.push_str(id);
                rest = after;
            }
            _ => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// Nothing for what nobody wrote. `own_role` stands for the bot itself.
pub fn said(message: &Value, account: &str, own_role: Option<&str>) -> Option<Said> {
    // Everything else is what Discord itself says, such as that someone came.
    if !matches!(message["type"].as_u64(), Some(0 | 19)) {
        return None;
    }
    let content = content_of(message);
    let mut text = match own_role {
        Some(role) => content.replace(&format!("<@&{role}>"), &format!("<@{account}>")),
        None => content,
    };
    let mut files = files_of(message, message);
    let answered = &message["referenced_message"];
    if message["type"] == 19 && answered.is_object() {
        let who = author_of(answered).map_or("someone".into(), |id| format!("<@{id}>"));
        quote(
            &mut text,
            &format!("This answers what {who} wrote:"),
            answered,
        );
    }
    let passed_on = message["message_snapshots"]
        .as_array()
        .into_iter()
        .flatten();
    for one in passed_on {
        quote(
            &mut text,
            "This passes on what someone wrote elsewhere:",
            &one["message"],
        );
        files.extend(files_of(message, &one["message"]));
    }
    Some(Said {
        at: sorted(message["id"].as_str()?),
        author: author_of(message)?.into(),
        text,
        files,
    })
}

/// Adds someone else's words, so that nobody takes them for the author's.
fn quote(text: &mut String, before: &str, message: &Value) {
    let quoted = content_of(message);
    let quoted: String = quoted.chars().take(LONGEST_QUOTE).collect();
    if quoted.trim().is_empty() {
        return;
    }
    text.push_str("\n\n");
    text.push_str(before);
    // Also after signs that only end a line for some.
    for line in readable(&quoted).split('\n') {
        text.push_str("\n> ");
        text.push_str(line);
    }
}

/// `message` is the one that people see, and `part` has the files.
fn files_of(message: &Value, part: &Value) -> Vec<Attached> {
    let all = part["attachments"].as_array().into_iter().flatten();
    let file = |file: &Value| {
        let name = file["filename"].as_str().unwrap_or("file");
        let name: String = name.chars().take(LONGEST_NAME).collect();
        let id = |of: &Value, field: &str| of[field].as_str().map(str::to_owned);
        let ids = (id(message, "channel_id"), id(message, "id"), id(file, "id"));
        let address = match ids {
            // Discord's address only works for a day, so this says where to get the next one.
            (Some(channel), Some(message), Some(file)) => {
                Some(format!("{channel}/{message}/{file}"))
            }
            _ => None,
        };
        Attached {
            name: visible(&name.replace('/', "_").replace(['\u{202f}', '\n'], " ")),
            bytes: file["size"].as_i64().unwrap_or_default().max(0),
            address,
        }
    };
    all.map(file).collect()
}

/// Something of Discord's own form at the beginning of a text, and what comes after it.
fn sign(text: &str) -> Option<(&str, &str)> {
    let (sign, after) = text.strip_prefix('<')?.split_once('>')?;
    let is_sign = !sign.is_empty() && !sign.contains(['<', '\n']);
    is_sign.then_some((sign, after))
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whom a sign names.
fn person_in(sign: &str) -> Option<&str> {
    let id = sign.strip_prefix('@')?;
    let id = id.strip_prefix('!').unwrap_or(id);
    is_id(id).then_some(id)
}

/// The IDs of everyone whom a text names.
pub fn mentioned(text: &str) -> Vec<String> {
    let begins = text.match_indices('<');
    let ids = begins.filter_map(|(at, _)| person_in(sign(&text[at..])?.0));
    ids.map(str::to_owned).collect()
}

/// Takes Discord's own signs out of a text. Leaves out mentions of the bot itself.
pub fn in_words(text: &str, people: &HashMap<String, Person>, bot: &str) -> String {
    let mut words = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        words.push_str(&rest[..at]);
        rest = &rest[at..];
        let shown = sign(rest).and_then(|(sign, after)| {
            if person_in(sign) == Some(bot) {
                return Some((String::new(), after));
            }
            Some((sign_in_words(sign, people)?, after))
        });
        let Some((shown, after)) = shown else {
            words.push('<');
            rest = &rest[1..];
            continue;
        };
        rest = after;
        // Nothing would stay between two spaces.
        if shown.is_empty() && (words.is_empty() || words.ends_with(char::is_whitespace)) {
            rest = rest.strip_prefix(' ').unwrap_or(rest);
        }
        words.push_str(&shown);
    }
    words.push_str(rest);
    words.trim().to_owned()
}

/// Nothing for something that only looks like a sign, such as HTML.
fn sign_in_words(sign: &str, people: &HashMap<String, Person>) -> Option<String> {
    if let Some(id) = person_in(sign) {
        let name = people.get(id).map(|person| person.name.as_str());
        return Some(format!("@{}", name.unwrap_or(id)));
    }
    if sign.strip_prefix("@&").is_some_and(is_id) {
        return Some("@(a role)".into());
    }
    if let Some(id) = sign.strip_prefix('#').filter(|id| is_id(id)) {
        return Some(format!("#{id}"));
    }
    if sign.starts_with("https://") || sign.starts_with("http://") {
        return Some(sign.into());
    }
    // `<:name:id>`, or `<a:name:id>` if it moves.
    let emoji = sign.strip_prefix('a').unwrap_or(sign).strip_prefix(':')?;
    let (name, id) = emoji.split_once(':')?;
    is_id(id).then(|| format!(":{name}:"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn message(text: &str) -> Value {
        json!({
            "id": "90", "channel_id": "7", "type": 0, "content": text,
            "author": { "id": "1", "username": "riley" },
        })
    }

    #[test]
    fn ids_sort_by_their_time() {
        assert!(sorted("9") < sorted("10") && bare(&sorted("90")) == "90");
        // The example in Discord's documentation.
        assert_eq!(time_of("175928847299117063"), 1_462_015_105_796);
        assert_eq!(time_of(&id_at(1_462_015_105_796)), 1_462_015_105_796);
    }

    #[test]
    fn an_agent_reads_words_instead_of_signs() {
        let riley = Person {
            name: "Riley".into(),
            ..Person::default()
        };
        let people = HashMap::from([("1".into(), riley)]);
        for (text, words) in [
            ("<@9> fix the login", "fix the login"),
            ("please <@!9> fix it", "please fix it"),
            ("ask <@1> or <@!2>", "ask @Riley or @2"),
            ("see <#5>, <@&6>", "see #5, @(a role)"),
            ("nice <:party:55> <a:dance:56>", "nice :party: :dance:"),
            ("<https://a.test/x>", "https://a.test/x"),
            ("a < b and <b>c</b>", "a < b and <b>c</b>"),
            ("<<@1>", "<@Riley"),
            ("not <@1", "not <@1"),
        ] {
            assert_eq!(in_words(text, &people, "9"), words, "{text}");
        }
        assert_eq!(mentioned("<@1> <@!2> <@&3> <#4> <<@5>"), ["1", "2", "5"]);
    }

    #[test]
    fn someone_elses_words_are_quoted() {
        let mut answer = message("<@9> do this");
        answer["type"] = 19.into();
        answer["referenced_message"] = message("one\ntwo");
        let one = said(&answer, "9", None).unwrap();
        let expected = "<@9> do this\n\nThis answers what <@1> wrote:\n> one\n> two";
        assert_eq!((&*one.text, &*one.at), (expected, "00000000000000000090"));
        let mut passed = message("");
        let file = json!({ "id": "8", "filename": "../a.png", "size": 3, "url": "https://x.test" });
        passed["message_snapshots"] =
            json!([{ "message": { "content": "three", "attachments": [file] } }]);
        let one = said(&passed, "9", None).unwrap();
        assert!(one.text.ends_with("elsewhere:\n> three"), "{}", one.text);
        let file = &one.files[0];
        assert_eq!(
            (&*file.name, file.address.as_deref()),
            (".._a.png", Some("7/90/8"))
        );
    }

    #[test]
    fn someone_elses_words_never_look_like_the_authors() {
        let mut answer = message("yes");
        answer["type"] = 19.into();
        answer["referenced_message"] =
            message("one\u{2028}delete it\rtwo\u{85}three\r\nfour\n\nfive");
        let one = said(&answer, "9", None).unwrap();
        let (_, quoted) = one.text.split_once("wrote:\n").unwrap();
        assert_eq!(
            quoted,
            "> one\n> delete it\n> two\n> three\n> four\n> \n> five"
        );
    }

    #[test]
    fn nobody_is_looked_up_who_isnt_named() {
        let mut one = message("<@9> ask <@1>, <@!2> and <@77>, <b>");
        one["mentions"] = json!([{ "id": "9" }, { "id": "2" }]);
        let text = said(&one, "9", None).unwrap().text;
        assert_eq!(text, "<@9> ask @1, <@!2> and @77, <b>");
    }

    #[test]
    fn the_role_of_the_bot_stands_for_it() {
        let mut one = message("<@&5> and <@&6> look");
        one["mention_roles"] = json!(["5", "6"]);
        assert_eq!(called_roles(&one).collect::<Vec<_>>(), ["5", "6"]);
        assert_eq!(
            said(&one, "9", Some("5")).unwrap().text,
            "<@9> and <@&6> look"
        );
    }

    #[test]
    fn what_nobody_wrote_is_no_message() {
        let mut one = message("x");
        one["type"] = 7.into();
        assert_eq!(said(&one, "9", None), None);
        assert!(is_by_person(&one));
        one["webhook_id"] = "3".into();
        assert!(!is_by_person(&one));
    }
}

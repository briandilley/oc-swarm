//! What people and bots may do in a server and its channels. Discord says what each role may do, and what a channel
//! changes about that. Everyone else has to put it together, as its documentation describes.

use std::collections::HashMap;

use serde_json::Value;

pub const ADMINISTRATOR: u64 = 1 << 3;
pub const VIEW: u64 = 1 << 10;
pub const SEND: u64 = 1 << 11;
pub const ATTACH: u64 = 1 << 15;
pub const READ_BEFORE: u64 = 1 << 16;
pub const MAKE_THREADS: u64 = 1 << 35;
pub const SEND_IN_THREADS: u64 = 1 << 38;

/// All that a bot needs, as Discord calls each.
pub const NEEDED: [(u64, &str); 6] = [
    (VIEW, "View Channels"),
    (SEND, "Send Messages"),
    (MAKE_THREADS, "Create Public Threads"),
    (SEND_IN_THREADS, "Send Messages in Threads"),
    (READ_BEFORE, "Read Message History"),
    (ATTACH, "Attach Files"),
];

/// They are too large for some programs, so Discord writes them as text.
pub fn bits(value: &Value) -> u64 {
    let text = value.as_str().and_then(|text| text.parse().ok());
    text.or_else(|| value.as_u64()).unwrap_or_default()
}

/// Those that are missing, or nothing.
pub fn missing(rights: u64) -> Option<String> {
    if rights & ADMINISTRATOR != 0 {
        return None;
    }
    let missing = NEEDED.iter().filter(|(bit, _)| rights & bit == 0);
    let missing: Vec<_> = missing.map(|(_, name)| *name).collect();
    (!missing.is_empty()).then(|| missing.join(", "))
}

/// The first one that is missing in a channel, in words for the owner of a bot.
pub fn missing_there(rights: u64) -> Option<&'static str> {
    let missing = NEEDED.iter().find(|(bit, _)| rights & bit == 0);
    missing.map(|(bit, _)| match *bit {
        VIEW => "The bot can't see this channel.",
        SEND => "The bot lacks \"Send Messages\" in this channel.",
        MAKE_THREADS => "The bot lacks \"Create Public Threads\" in this channel.",
        SEND_IN_THREADS => "The bot lacks \"Send Messages in Threads\" in this channel.",
        READ_BEFORE => "The bot lacks \"Read Message History\" in this channel.",
        _ => "The bot lacks \"Attach Files\" in this channel.",
    })
}

/// A server with its roles.
pub struct Home {
    /// Also the ID of the role that everyone has.
    pub id: String,
    owner: String,
    roles: HashMap<String, u64>,
}

impl Home {
    pub fn of(guild: &Value) -> Option<Self> {
        let roles = guild["roles"].as_array()?.iter();
        let roles = roles
            .filter_map(|role| Some((role["id"].as_str()?.into(), bits(&role["permissions"]))));
        Some(Self {
            id: guild["id"].as_str()?.into(),
            owner: guild["owner_id"].as_str().unwrap_or_default().into(),
            roles: roles.collect(),
        })
    }

    fn of_role(&self, role: &str) -> u64 {
        self.roles.get(role).copied().unwrap_or_default()
    }

    /// What someone with these roles may do in a channel.
    pub fn rights_in(&self, channel: &Value, who: &str, roles: &[String]) -> u64 {
        let base = roles.iter().map(|role| self.of_role(role));
        let base = base.fold(self.of_role(&self.id), |all, one| all | one);
        if who == self.owner || base & ADMINISTRATOR != 0 {
            return u64::MAX;
        }
        let rules = Rules::of(channel);
        let mut rights = rules.change(base, |rule| rule.id == self.id && !rule.is_person);
        rights = rules.change(rights, |rule| {
            !rule.is_person && rule.id != self.id && roles.iter().any(|role| role == rule.id)
        });
        rights = rules.change(rights, |rule| rule.is_person && rule.id == who);
        // Without this, nothing else counts.
        if rights & VIEW == 0 { 0 } else { rights }
    }
}

struct Rule<'a> {
    id: &'a str,
    /// Otherwise it is for a role.
    is_person: bool,
    allow: u64,
    deny: u64,
}

/// What a channel changes.
struct Rules<'a>(Vec<Rule<'a>>);

impl<'a> Rules<'a> {
    fn of(channel: &'a Value) -> Self {
        let all = channel["permission_overwrites"].as_array();
        let rule = |one: &'a Value| {
            Some(Rule {
                id: one["id"].as_str()?,
                is_person: one["type"] == 1,
                allow: bits(&one["allow"]),
                deny: bits(&one["deny"]),
            })
        };
        Self(all.into_iter().flatten().filter_map(rule).collect())
    }

    /// Those that count together. What one of them allows, no other one takes away.
    fn change(&self, rights: u64, counts: impl Fn(&Rule<'_>) -> bool) -> u64 {
        let (mut allow, mut deny) = (0, 0);
        for rule in self.0.iter().filter(|rule| counts(rule)) {
            allow |= rule.allow;
            deny |= rule.deny;
        }
        (rights & !deny) | allow
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn home() -> Home {
        Home::of(&json!({
            "id": "1", "owner_id": "90",
            "roles": [
                { "id": "1", "permissions": (VIEW | SEND).to_string() },
                { "id": "2", "permissions": "0" },
                { "id": "3", "permissions": ADMINISTRATOR.to_string() },
            ],
        }))
        .unwrap()
    }

    fn rule(id: &str, person: bool, allow: u64, deny: u64) -> Value {
        json!({
            "id": id, "type": u8::from(person), "allow": allow.to_string(), "deny": deny.to_string()
        })
    }

    #[test]
    fn a_channel_changes_what_roles_may() {
        let home = home();
        let team = ["2".to_owned()];
        let may =
            |channel: &Value, who: &str, roles: &[String]| home.rights_in(channel, who, roles);
        let open = json!({});
        assert_eq!(may(&open, "50", &[]), VIEW | SEND);
        // Only for one role, and for one person who can only read.
        let closed = json!({ "permission_overwrites": [
            rule("1", false, 0, VIEW), rule("2", false, VIEW, 0), rule("51", true, VIEW, SEND),
        ] });
        assert_eq!(may(&closed, "50", &[]), 0);
        assert_eq!(may(&closed, "50", &team), VIEW | SEND);
        assert_eq!(may(&closed, "51", &team), VIEW);
        // These may do everything.
        assert_eq!(may(&closed, "90", &[]), u64::MAX);
        assert_eq!(may(&closed, "50", &["3".into()]), u64::MAX);
        // A person has the last word, and no role does.
        let mixed = json!({ "permission_overwrites": [
            rule("2", false, SEND, 0), rule("4", false, 0, SEND), rule("52", true, 0, VIEW),
        ] });
        assert_eq!(may(&mixed, "50", &["2".into(), "4".into()]), VIEW | SEND);
        assert_eq!(may(&mixed, "50", &["4".into()]), VIEW);
        assert_eq!(may(&mixed, "52", &team), 0);
    }

    #[test]
    fn it_says_what_the_bot_may_not_do() {
        let all = NEEDED.iter().fold(0, |all, (bit, _)| all | bit);
        assert_eq!(all, 309_237_746_688);
        assert_eq!((missing(all), missing(ADMINISTRATOR)), (None, None));
        let without = missing(all & !SEND & !ATTACH);
        assert_eq!(without.as_deref(), Some("Send Messages, Attach Files"));
    }
}

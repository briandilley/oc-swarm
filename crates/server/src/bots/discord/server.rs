//! The server that a bot is in, with its channels and roles, and who can do what there.

use serde_json::Value;

use super::{
    client::{As, Discord, digits, why},
    client::{in_one_line, is_silenced, member_of},
    rights::{self, Home},
};
use crate::bots::service::{Answer, Channel, Choosable, Failure};

/// How many people someone sees who looks for one.
const MOST_FOUND: usize = 50;
/// How many roles the page names that can read a channel.
const MOST_NAMED: usize = 10;

const NOT_THIS_KIND: &str = "Bots can only work in text, announcement and forum channels.";
const NOT_THERE: &str = "The bot can't see this channel. Let its role see it in Discord first.";

/// Whether a bot can have threads there.
fn is_for_bots(channel: &Value) -> bool {
    matches!(channel["type"].as_u64(), Some(0 | 5 | 15))
}

fn name_of(one: &Value) -> String {
    in_one_line(one["name"].as_str().unwrap_or_default())
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// Whether Discord made a role for a bot.
fn is_of_bot(role: &Value) -> bool {
    role["tags"]["bot_id"].is_string()
}

/// A number as people write it.
fn amount(number: u64) -> String {
    let digits = number.to_string();
    let parts = digits.as_bytes().rchunks(3).rev();
    let parts = parts.map(|part| String::from_utf8_lossy(part).into_owned());
    parts.collect::<Vec<_>>().join(",")
}

/// Who can read a channel, for the owner of a bot. `counts` says how many people have each role, if Discord said so.
fn who_reads(
    channel: &Value,
    home: &Home,
    guild: &Value,
    counts: &Value,
    bot: &str,
) -> Vec<String> {
    const ADMINISTRATORS: &str = "Administrators of the server can always read it.";
    let sees =
        |who: &str, roles: &[String]| home.rights_in(channel, who, roles) & rights::VIEW != 0;
    let mut all = Vec::new();
    if sees("", &[]) {
        let mut text = String::from("Everyone in the server can read this channel");
        if let Some(count) = guild["approximate_member_count"].as_u64() {
            text.push_str(&format!(", about {} people", amount(count)));
        }
        text.push('.');
        if list(&guild["features"]).any(|one| one == "DISCOVERABLE") {
            text.push_str(" Anyone can join this server.");
        }
        all.push(text);
    } else {
        let roles = list(&guild["roles"]).filter(|role| {
            let is_administrator = rights::bits(&role["permissions"]) & rights::ADMINISTRATOR != 0;
            let id = role["id"].as_str().unwrap_or_default();
            id != home.id && !is_administrator && !is_of_bot(role) && sees("", &[id.to_owned()])
        });
        let roles = roles.map(|role| {
            let count = role["id"].as_str().and_then(|id| counts[id].as_u64());
            let count = count.map(|count| format!(" ({})", amount(count)));
            name_of(role) + &count.unwrap_or_default()
        });
        let mut roles: Vec<String> = roles.collect();
        let more = roles.len().saturating_sub(MOST_NAMED);
        roles.truncate(MOST_NAMED);
        if !roles.is_empty() {
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            all.push(format!(
                "These roles can read it: {}{more}.",
                roles.join(", ")
            ));
        }
        let bots = list(&guild["roles"]).filter(|role| {
            let id = role["id"].as_str().unwrap_or_default();
            is_of_bot(role) && role["tags"]["bot_id"] != bot && sees("", &[id.to_owned()])
        });
        let bots: Vec<String> = bots.take(MOST_NAMED).map(name_of).collect();
        if !bots.is_empty() {
            all.push(format!("Other bots can read it too: {}.", bots.join(", ")));
        }
        let people = list(&channel["permission_overwrites"]).filter(|rule| {
            let id = rule["id"].as_str().unwrap_or_default();
            rule["type"] == 1 && id != bot && sees(id, &[])
        });
        match people.count() {
            0 => {}
            1 => all.push("1 person can read it by name.".into()),
            many => all.push(format!("{many} people can read it by name.")),
        }
        all.push(ADMINISTRATORS.into());
    }
    if channel["type"] == 5 {
        all.push(
            "Other servers can follow this channel, and get what someone publishes there.".into(),
        );
    }
    all
}

impl Discord {
    async fn home(&self, by: As<'_>) -> Answer<(Home, Value)> {
        let path = format!("guilds/{}?with_counts=true", digits(by.home)?);
        let guild = self.get(by, &path).await?;
        let home = Home::of(&guild).ok_or(Failure::Unclear)?;
        Ok((home, guild))
    }

    /// The roles of someone, if they are in the server and may do more than read.
    async fn roles_of(&self, by: As<'_>, who: &str) -> Answer<Option<Vec<String>>> {
        let path = format!("guilds/{}/members/{}", digits(by.home)?, digits(who)?);
        let member = match self.get(by, &path).await {
            Ok(member) => member,
            Err(Failure::Refused(why)) if why == why::UNKNOWN_MEMBER => return Ok(None),
            Err(failure) => return Err(failure),
        };
        if is_silenced(&member) {
            return Ok(None);
        }
        let roles = member["roles"].as_array().into_iter().flatten();
        let roles = roles.filter_map(Value::as_str).map(str::to_owned);
        Ok(Some(roles.collect()))
    }

    /// Why the bot can't work in a channel, if so.
    fn why_not(channel: &Value, home: &Home, bot: &str, roles: &[String]) -> Option<&'static str> {
        if !is_for_bots(channel) {
            return Some(NOT_THIS_KIND);
        }
        let may = home.rights_in(channel, bot, roles);
        if may & rights::VIEW == 0 {
            return Some(NOT_THERE);
        }
        rights::missing_there(may)
    }

    /// Those that the bot can see, without who reads there.
    pub async fn channels(&self, by: As<'_>) -> Answer<Vec<Channel>> {
        let path = format!("guilds/{}/channels", digits(by.home)?);
        let all = self.get(by, &path).await?;
        let (home, _) = self.home(by).await?;
        let own = self.roles_of(by, by.account).await?.unwrap_or_default();
        let all = list(&all).filter(|one| is_for_bots(one)).filter_map(|one| {
            let problem = Self::why_not(one, &home, by.account, &own);
            let id = one["id"].as_str().filter(|_| problem != Some(NOT_THERE))?;
            Some(Channel {
                id: id.into(),
                name: name_of(one),
                problem,
                warnings: Vec::new(),
            })
        });
        let mut all: Vec<Channel> = all.collect();
        all.sort_by(|one, other| one.name.cmp(&other.name));
        Ok(all)
    }

    /// One of them, with who reads there.
    pub async fn channel(&self, by: As<'_>, id: &str) -> Answer<Channel> {
        let channel = self.get(by, &format!("channels/{}", digits(id)?)).await?;
        if channel["guild_id"] != by.home {
            return Err(Failure::Refused(why::UNKNOWN_CHANNEL.into()));
        }
        let (home, guild) = self.home(by).await?;
        let own = self.roles_of(by, by.account).await?.unwrap_or_default();
        let problem = Self::why_not(&channel, &home, by.account, &own);
        let counts = format!("guilds/{}/roles/member-counts", digits(by.home)?);
        let counts = match self.get(by, &counts).await {
            Ok(counts) => counts,
            Err(Failure::Refused(_)) => Value::Null,
            Err(failure) => return Err(failure),
        };
        Ok(Channel {
            id: id.into(),
            name: name_of(&channel),
            problem,
            warnings: who_reads(&channel, &home, &guild, &counts, by.account),
        })
    }

    /// Those that people can have. Not the one that everyone has, and not those of bots.
    pub async fn roles(&self, by: As<'_>) -> Answer<Vec<Choosable>> {
        let path = format!("guilds/{}/roles", digits(by.home)?);
        let all = self.get(by, &path).await?;
        let all = list(&all).filter(|role| role["id"] != by.home && !is_of_bot(role));
        let all = all.filter_map(|role| {
            Some(Choosable {
                id: role["id"].as_str()?.into(),
                name: name_of(role),
            })
        });
        let mut all: Vec<Choosable> = all.collect();
        all.sort_by_cached_key(|one| one.name.to_lowercase());
        Ok(all)
    }

    /// People whose name begins like this. Discord finds no others.
    pub async fn find_people(&self, by: As<'_>, name: &str) -> Answer<Vec<Choosable>> {
        if name.trim().is_empty() {
            return Ok(Vec::new());
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("query", name.trim())
            .append_pair("limit", &MOST_FOUND.to_string())
            .finish();
        let path = format!("guilds/{}/members/search?{query}", digits(by.home)?);
        let found = self.get(by, &path).await?;
        let found = list(&found).filter_map(|member| {
            let person = member_of(member);
            Some(Choosable {
                id: member["user"]["id"].as_str()?.into(),
                name: person.can_use_bots().then_some(person.name)?,
            })
        });
        let mut found: Vec<Choosable> = found.collect();
        found.sort_by_cached_key(|one| one.name.to_lowercase());
        Ok(found)
    }

    /// Whether someone can see a channel of the server and write there or in its threads, right now. Either is enough to
    /// ask a bot for something.
    pub async fn may_write(&self, by: As<'_>, who: &str, channel: &str) -> Answer<bool> {
        let Some(roles) = self.roles_of(by, who).await? else {
            return Ok(false);
        };
        let path = format!("channels/{}", digits(channel)?);
        let channel = match self.get(by, &path).await {
            Ok(channel) => channel,
            Err(Failure::Refused(_)) => return Ok(false),
            Err(failure) => return Err(failure),
        };
        let (home, _) = self.home(by).await?;
        // Without seeing it, they have no rights there at all.
        let writes = rights::SEND | rights::SEND_IN_THREADS;
        Ok(channel["guild_id"] == by.home && home.rights_in(&channel, who, &roles) & writes != 0)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const BOT: &str = "9";

    fn reads(rules: Value, kind: u64, features: Value) -> Vec<String> {
        let role = |id: &str, name: &str, may: u64| json!({ "id": id, "name": name, "permissions": may.to_string() });
        let mut own = role("5", "Fern", 0);
        own["tags"] = json!({ "bot_id": BOT });
        let mut other = role("6", "Music", rights::ADMINISTRATOR);
        other["tags"] = json!({ "bot_id": "8" });
        let guild = json!({
            "id": "1", "owner_id": "90", "approximate_member_count": 1_200, "features": features,
            "roles": [
                role("1", "@everyone", rights::VIEW), role("2", "Team", 0), role("3", "Support", 0),
                role("4", "Bosses", rights::ADMINISTRATOR), own, other,
            ],
        });
        let channel = json!({ "type": kind, "permission_overwrites": rules });
        let home = Home::of(&guild).unwrap();
        who_reads(&channel, &home, &guild, &json!({ "2": 12 }), BOT)
    }

    fn rule(id: &str, kind: u8, allow: u64, deny: u64) -> Value {
        json!({ "id": id, "type": kind, "allow": allow.to_string(), "deny": deny.to_string() })
    }

    #[test]
    fn the_owner_reads_who_can_read_a_channel() {
        let everyone = "Everyone in the server can read this channel, about 1,200 people.";
        assert_eq!(reads(json!([]), 0, json!([])), [everyone]);
        let listed = format!("{everyone} Anyone can join this server.");
        assert_eq!(reads(json!([]), 15, json!(["DISCOVERABLE"])), [listed]);
        assert_eq!(reads(json!([]), 5, json!([])).len(), 2);
        let view = rights::VIEW;
        let closed = json!([
            rule("1", 0, 0, view),
            rule("2", 0, view, 0),
            rule("3", 0, view, 0),
            rule("5", 0, view, 0),
            rule("50", 1, view, 0),
            rule(BOT, 1, view, 0),
        ]);
        assert_eq!(
            reads(closed, 0, json!([])),
            [
                "These roles can read it: Team (12), Support.",
                "Other bots can read it too: Music.",
                "1 person can read it by name.",
                "Administrators of the server can always read it.",
            ]
        );
        let nobody = json!([rule("1", 0, 0, view)]);
        assert_eq!(reads(nobody, 0, json!([])).len(), 2);
        assert_eq!(
            (amount(7), amount(1_234_567)),
            ("7".into(), "1,234,567".into())
        );
    }
}

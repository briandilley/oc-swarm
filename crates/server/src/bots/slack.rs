//! Slack, as a service for bots. Each bot has an app of its own there.

mod client;
mod socket;
mod text;

use std::{collections::HashMap, sync::Arc};

use reqwest::Response;
use serde_json::{Value, json};
use uuid::Uuid;

pub use client::Slack;
use client::{As, Channel as Found};

use super::{
    Ears,
    service::{
        Answer, Channel, Choosable, Click, Content, Failure, Limits, Login, Myself, Part, Person,
        Place, Refusal, Said, SecretField, Secrets, Service, Soon, Unfit,
    },
};
use crate::vault::Secret;

/// What the two tokens are called where they are saved.
const APP: &str = "app";
const BOT: &str = "bot";

const LARGEST_FILES: i64 = 20 << 20;
/// How many people someone sees who looks for one.
const MOST_FOUND: usize = 50;
/// More than this aren't asked one by one whether they are guests.
const MOST_LOOKED_AT: usize = 5_000;

fn token(login: &Login) -> Answer<&Secret> {
    login.secrets.get(BOT)
}

fn by(login: &Login) -> Answer<As<'_>> {
    Ok(As {
        home: &login.home,
        token: token(login)?,
    })
}

/// For the owner of a bot.
fn explain(failure: &Failure) -> String {
    let why = match failure {
        Failure::Unclear | Failure::Away => {
            return "The server can't reach Slack. Try again later, and check that it may connect to \
                    slack.com and its subdomains."
                .into();
        }
        Failure::Token(_) => {
            return "Slack doesn't accept this token, or not any more. Copy it again.".into();
        }
        Failure::Refused(why) => why.as_str(),
    };
    match why {
        "missing_scope" | "not_allowed_token_type" | "no_permission" => {
            "This token may not do what the bot needs. Create the app from the text on this page, and \
             install it again."
                .into()
        }
        "channel_not_found" | "not_in_channel" => NOT_THERE.into(),
        _ => format!("Slack refused this. It said: {why}"),
    }
}

const NOT_THERE: &str = "The bot isn't in this channel. Invite it there first.";

fn shown(one: Found) -> Channel {
    let problem = if one.is_archived {
        Some("This channel is archived.")
    } else if !one.is_member {
        Some(NOT_THERE)
    } else {
        None
    };
    let mut warnings = Vec::new();
    if !one.is_private {
        warnings.push("Anyone in the workspace can read this channel, and join it.".to_owned());
    }
    if one.is_shared() {
        warnings.push("People from other workspaces are in this channel.".into());
    }
    Channel {
        id: one.id,
        name: one.name,
        problem,
        warnings,
    }
}

impl Service for Slack {
    fn name(&self) -> &'static str {
        "Slack"
    }

    fn secrets(&self) -> &'static [SecretField] {
        &[
            SecretField {
                name: APP,
                label: "App-level token",
                begins: "xapp-",
            },
            SecretField {
                name: BOT,
                label: "Bot token",
                begins: "xoxb-",
            },
        ]
    }

    /// The app's manifest. The bot only hears channels that it is invited to.
    fn setup(&self, name: &str) -> Value {
        // Slack takes only these there.
        let own: String = name.to_lowercase();
        let own = own.replace(|one: char| !one.is_ascii_alphanumeric(), "-");
        let own = Some(own.trim_matches('-')).filter(|own| !own.is_empty());
        json!({
            "display_information": {
                "name": name.chars().take(35).collect::<String>(),
                "description": "Gives work to an agent of your OpenCode Swarm",
            },
            "features": {
                "app_home": { "messages_tab_enabled": true, "messages_tab_read_only_enabled": false },
                "bot_user": { "display_name": own.unwrap_or("swarm"), "always_online": true },
            },
            "oauth_config": { "scopes": { "bot": [
                "channels:history", "channels:read", "chat:write", "groups:history", "groups:read",
                "files:read", "im:history", "users:read",
            ] } },
            "settings": {
                "event_subscriptions": { "bot_events": [
                    "message.channels", "message.groups", "message.im",
                ] },
                "interactivity": { "is_enabled": true },
                "org_deploy_enabled": false,
                "socket_mode_enabled": true,
                "token_rotation_enabled": false,
            },
        })
    }

    fn limits(&self) -> Limits {
        Limits {
            bytes: LARGEST_FILES,
            // It takes 3,000 there.
            shown: 2_900,
            needed: |text| text.chars().count(),
        }
    }

    fn check<'a>(&'a self, secrets: &'a Secrets) -> Soon<'a, Result<Myself, Unfit>> {
        Box::pin(async {
            let opened = async { self.open(secrets.get(APP)?).await };
            if let Err(failure) = opened.await {
                return Err(format!("App-level token: {}", explain(&failure)).into());
            }
            let myself = async { self.myself(secrets.get(BOT)?).await };
            let myself = myself.await;
            let myself = myself.map_err(|why| format!("Bot token: {}", explain(&why)))?;
            if myself.bot_id.is_none() {
                let why =
                    "This is the token of a person. The bot needs the one that begins with xoxb-.";
                return Err(why.to_owned().into());
            }
            Ok(Myself {
                identity: format!("{} {}", myself.team_id, myself.user_id),
                account: myself.user_id,
                home: myself.team_id,
                home_name: myself.team,
            })
        })
    }

    fn explain(&self, failure: &Failure) -> String {
        explain(failure)
    }

    fn refusal(&self, login: &Login) -> Option<Refusal> {
        let mut refusal = Slack::refusal(self, token(login).ok()?)?;
        refusal.why = format!("Bot token: {}", explain(&Failure::Token(refusal.why)));
        Some(refusal)
    }

    fn listen<'a>(&'a self, login: Arc<Login>, ears: Ears) -> Soon<'a, ()> {
        Box::pin(async move { self.listen_as(&login, &ears).await })
    }

    fn thread<'a>(&'a self, login: &'a Login, place: &'a Place) -> Soon<'a, Answer<Vec<Said>>> {
        Box::pin(async { Slack::thread(self, token(login)?, &place.channel, &place.thread).await })
    }

    /// Slack can't tell whether it has a message already, so nothing here uses the key.
    fn post<'a>(
        &'a self,
        login: &'a Login,
        place: &'a Place,
        content: &'a Content,
        _: Uuid,
    ) -> Soon<'a, Answer<String>> {
        Box::pin(async {
            let (text, blocks) = text::message(content);
            let (channel, thread) = (&place.channel, &place.thread);
            Slack::post(self, token(login)?, channel, thread, &text, &blocks).await
        })
    }

    fn change<'a>(
        &'a self,
        login: &'a Login,
        place: &'a Place,
        message: &'a str,
        content: &'a Content,
    ) -> Soon<'a, Answer<()>> {
        Box::pin(async move {
            let (text, blocks) = text::message(content);
            Slack::change(self, token(login)?, &place.channel, message, &text, &blocks).await
        })
    }

    fn tell<'a>(
        &'a self,
        login: &'a Login,
        click: &'a Click,
        text: &'a str,
    ) -> Soon<'a, Answer<()>> {
        Box::pin(async move {
            let (channel, thread) = (&click.channel, &click.thread);
            self.whisper(token(login)?, channel, thread, &click.by, text)
                .await
        })
    }

    fn person<'a>(&'a self, login: &'a Login, id: &'a str) -> Soon<'a, Answer<Option<Person>>> {
        Box::pin(async move { Slack::person(self, by(login)?, id).await })
    }

    fn is_in<'a>(
        &'a self,
        login: &'a Login,
        id: &'a str,
        channel: &'a str,
    ) -> Soon<'a, Answer<bool>> {
        Box::pin(async move {
            let (members, _) = self.members(token(login)?, channel).await?;
            Ok(members.iter().any(|one| one == id))
        })
    }

    fn people<'a>(
        &'a self,
        login: &'a Login,
        ids: &'a [String],
    ) -> Soon<'a, Answer<HashMap<String, Person>>> {
        Box::pin(async {
            // Bots that only have an ID as such aren't among people.
            let ids = ids.iter().filter(|id| id.starts_with(['U', 'W']));
            Slack::people(self, by(login)?, &ids.cloned().collect::<Vec<_>>()).await
        })
    }

    fn find_people<'a>(
        &'a self,
        login: &'a Login,
        name: &'a str,
    ) -> Soon<'a, Answer<Vec<Choosable>>> {
        Box::pin(async move {
            let name = name.trim().to_lowercase();
            let all = self.everyone(by(login)?).await?.into_iter();
            let found = all.filter(|(_, one)| one.to_lowercase().contains(&name));
            let found = found.map(|(id, name)| Choosable { id, name });
            Ok(found.take(MOST_FOUND).collect())
        })
    }

    fn channels<'a>(&'a self, login: &'a Login) -> Soon<'a, Answer<Vec<Channel>>> {
        Box::pin(async {
            let all = Slack::channels(self, token(login)?).await?;
            let mut all: Vec<_> = all.into_iter().map(shown).collect();
            all.sort_by(|one, other| one.name.cmp(&other.name));
            Ok(all)
        })
    }

    fn channel<'a>(&'a self, login: &'a Login, id: &'a str) -> Soon<'a, Answer<Channel>> {
        Box::pin(async move {
            let mut channel = shown(Slack::channel(self, token(login)?, id).await?);
            if channel.problem.is_some() {
                return Ok(channel);
            }
            let (members, is_all) = self.members(token(login)?, id).await?;
            if !is_all || members.len() > MOST_LOOKED_AT {
                let many = "This channel has too many people to look for guests.";
                channel.warnings.push(many.into());
                return Ok(channel);
            }
            let people = Slack::people(self, by(login)?, &members).await?;
            // Those of other workspaces are often bots too, and read nothing by themselves.
            let guests = people.values().filter(|one| one.is_guest && !one.is_bot);
            let guests = match guests.count() {
                0 => return Ok(channel),
                1 => "1 guest".to_owned(),
                many => format!("{many} guests"),
            };
            channel.warnings.push(format!(
                "This channel has {guests}, who can read what the bot writes."
            ));
            Ok(channel)
        })
    }

    fn file<'a>(&'a self, login: &'a Login, address: &'a str) -> Soon<'a, Answer<Response>> {
        Box::pin(async move { Slack::file(self, token(login)?, address).await })
    }

    fn link<'a>(&'a self, login: &'a Login, place: &'a Place) -> Soon<'a, Answer<String>> {
        Box::pin(async { Slack::link(self, token(login)?, &place.channel, &place.thread).await })
    }

    fn named(&self, text: &str) -> Vec<String> {
        text::mentioned(text)
    }

    fn in_words(&self, login: &Login, text: &str, people: &HashMap<String, Person>) -> String {
        text::in_words(text, people, &login.account)
    }

    fn parts(&self, answer: &str) -> Vec<Part> {
        text::parts(answer)
    }
}

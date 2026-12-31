//! Discord, as a service for bots. Each bot has an app of its own there, and is in one server.
//!
//! Discord's IDs are numbers of different lengths. What is saved of messages and threads has zeros in front, so that
//! it sorts by time also as text. A direct message has no threads, so its channel gets a sign in front that says that.

mod client;
mod form;
mod gateway;
mod rights;
mod server;
mod talk;
mod text;

use std::{collections::HashMap, sync::Arc};

use reqwest::Response;
use serde_json::{Value, json};
use uuid::Uuid;

use client::As;
pub use client::Discord;

use super::{
    Ears,
    service::{
        Answer, Channel, Choosable, Click, Content, Failure, Limits, Login, Myself, Part, Person,
        Place, Refusal, Said, SecretField, Secrets, Service, Soon, Unfit,
    },
};
use crate::vault::Secret;

/// What the token is called where it is saved.
const BOT: &str = "bot";
/// Discord takes 2,000 characters in a message. Some are for the words around it.
const LONGEST_SHOWN: usize = 1_500;
const LARGEST_FILES: i64 = 20 << 20;
const PORTAL: &str = "https://discord.com/developers/applications";
/// Whether an app may read what people write. There are two, because it depends on how many use it.
const READS_MESSAGES: u64 = 1 << 18 | 1 << 19;

const NO_INTENT: &str = "The bot may not read messages yet. Open its app in Discord's Developer Portal, turn on \
                         \"Message Content Intent\" under \"Bot\", and save.";

/// How the channel of a direct message is saved.
fn direct(channel: &str) -> String {
    format!("@{channel}")
}

fn by(login: &Login) -> Answer<As<'_>> {
    Ok(As {
        token: login.secrets.get(BOT)?,
        account: &login.account,
        home: &login.home,
    })
}

/// For the owner of a bot.
fn explain(failure: &Failure) -> String {
    match failure {
        Failure::Unclear | Failure::Away => {
            "The server can't reach Discord. Try again later, and check that it may connect to discord.com, \
             cdn.discordapp.com and the subdomains of discord.gg."
                .into()
        }
        Failure::Token(_) => {
            "Discord doesn't accept this token, or not any more. Press \"Reset Token\" in Discord's Developer \
             Portal, and enter the new one."
                .into()
        }
        Failure::Refused(why) => match why.as_str() {
            "50001" | "50013" => {
                "The bot may not do this in Discord. Look what its role may do there.".into()
            }
            _ => format!("Discord refused this. It said: {why}"),
        },
    }
}

/// What a token is good for.
struct Found {
    account: String,
    home: String,
    home_name: String,
    /// What the owner should know, although the bot can work.
    hint: Option<Unfit>,
}

/// Where someone adds the bot to a server, with all that it needs.
fn invitation(app: &str) -> String {
    let needed = rights::NEEDED.iter().fold(0, |all, (bit, _)| all | bit);
    format!("https://discord.com/oauth2/authorize?client_id={app}&scope=bot&permissions={needed}")
}

impl Discord {
    /// Looks at the app that a token is of. `before` is the bot, if it worked already. Then others can't stop it by
    /// adding it to their servers.
    async fn look(&self, token: &Secret, before: Option<As<'_>>) -> Answer<Result<Found, Unfit>> {
        let by = before.unwrap_or(As {
            token,
            account: "new",
            home: "",
        });
        let myself = self.get(by, "users/@me").await?;
        let app = self.get(by, "applications/@me").await?;
        let (Some(account), Some(id)) = (myself["id"].as_str(), app["id"].as_str()) else {
            return Err(Failure::Unclear);
        };
        let unfit = |why: &str, page: &str| {
            Ok(Err(Unfit {
                why: why.into(),
                link: Some(format!("{PORTAL}/{id}/{page}")),
            }))
        };
        let flags = app["flags_new"]
            .as_str()
            .and_then(|flags| flags.parse().ok());
        let flags: u64 = flags.or(app["flags"].as_u64()).unwrap_or_default();
        if flags & READS_MESSAGES == 0 {
            return unfit(NO_INTENT, "bot");
        }
        let elsewhere = app["interactions_endpoint_url"].as_str();
        if elsewhere.is_some_and(|address| !address.is_empty()) {
            let why = "This app has an \"Interactions Endpoint URL\", so no button would reach the bot. Remove \
                       it under \"General Information\" in Discord's Developer Portal, and save.";
            return unfit(why, "information");
        }
        let homes = self.get(by, "users/@me/guilds").await?;
        let homes = homes.as_array().ok_or(Failure::Unclear)?;
        let invites = |why: String| {
            Ok(Err(Unfit {
                why,
                link: Some(invitation(id)),
            }))
        };
        let (home, others) = match (before, homes.as_slice()) {
            (None, []) => return invites("The bot is in no server yet.".into()),
            (None, [home]) => (home, 0),
            (None, all) => {
                let names = all.iter().take(5).filter_map(|one| one["name"].as_str());
                let names: Vec<_> = names.map(client::in_one_line).collect();
                return Ok(Err(format!(
                    "The bot is in several servers ({}), but it can only work in one. Remove it from the others.",
                    names.join(", ")
                )
                .into()));
            }
            (Some(before), all) => match all.iter().find(|one| one["id"] == before.home) {
                Some(home) => (home, all.len() - 1),
                None => {
                    let why = "The bot isn't in its server any more. Add it there again.";
                    return invites(why.into());
                }
            },
        };
        let missing = rights::missing(rights::bits(&home["permissions"]));
        let missing = missing.map(|names| Unfit {
            why: format!(
                "The bot may not do everything in this server that it needs. Allow this for its role there: \
                 {names}."
            ),
            link: Some(invitation(id)),
        });
        let hint = match missing {
            Some(unfit) if before.is_none() => return Ok(Err(unfit)),
            Some(unfit) => Some(unfit),
            None if app["bot_public"] == true => {
                let more = if others > 0 {
                    "It is in other servers too, but only listens in this one. "
                } else {
                    ""
                };
                Some(Unfit {
                    why: format!(
                        "Anyone can add this bot to their own server. {more}Turn off \"Public Bot\" under \"Bot\" \
                         in Discord's Developer Portal."
                    ),
                    link: Some(format!("{PORTAL}/{id}/bot")),
                })
            }
            None if others > 0 => {
                let why = "The bot is in other servers too, but it only listens in this one. Remove it from the \
                           others.";
                Some(String::from(why).into())
            }
            None => None,
        };
        Ok(Ok(Found {
            account: account.into(),
            home: home["id"].as_str().ok_or(Failure::Unclear)?.into(),
            home_name: client::in_one_line(home["name"].as_str().unwrap_or("Discord")),
            hint,
        }))
    }
}

impl Service for Discord {
    fn name(&self) -> &'static str {
        "Discord"
    }

    fn secrets(&self) -> &'static [SecretField] {
        &[SecretField {
            name: BOT,
            label: "Bot token",
            begins: "",
        }]
    }

    fn setup(&self, name: &str) -> Value {
        json!({ "portal": PORTAL, "name": name.chars().take(32).collect::<String>() })
    }

    fn limits(&self) -> Limits {
        Limits {
            bytes: LARGEST_FILES,
            shown: LONGEST_SHOWN,
            needed: |text| text.chars().count(),
        }
    }

    fn has_roles(&self) -> bool {
        true
    }

    fn has_direct_threads(&self) -> bool {
        false
    }

    fn check<'a>(&'a self, secrets: &'a Secrets) -> Soon<'a, Result<Myself, Unfit>> {
        Box::pin(async {
            let found = async {
                let token = secrets.get(BOT)?;
                // Someone just entered it, so it gets another try.
                self.refusals.note(token, None);
                self.look(token, None).await
            };
            let found = found.await.map_err(|failure| explain(&failure))??;
            Ok(Myself {
                identity: format!("{} {}", found.home, found.account),
                account: found.account,
                home: found.home,
                home_name: found.home_name,
            })
        })
    }

    fn explain(&self, failure: &Failure) -> String {
        explain(failure)
    }

    fn refusal(&self, login: &Login) -> Option<Refusal> {
        let mut refusal = Discord::refusal(self, by(login).ok()?.token)?;
        refusal.why = explain(&Failure::Token(refusal.why));
        Some(refusal)
    }

    fn listen<'a>(&'a self, login: Arc<Login>, ears: Ears) -> Soon<'a, ()> {
        Box::pin(async move { self.listen_as(&login, &ears).await })
    }

    fn open_thread<'a>(
        &'a self,
        login: &'a Login,
        place: &'a Place,
        name: &'a str,
    ) -> Soon<'a, Answer<()>> {
        Box::pin(async move { Discord::open_thread(self, by(login)?, place, name).await })
    }

    fn thread<'a>(&'a self, login: &'a Login, place: &'a Place) -> Soon<'a, Answer<Vec<Said>>> {
        Box::pin(async { Discord::thread(self, by(login)?, place).await })
    }

    fn post<'a>(
        &'a self,
        login: &'a Login,
        place: &'a Place,
        content: &'a Content,
        key: Uuid,
    ) -> Soon<'a, Answer<String>> {
        Box::pin(async move { Discord::post(self, by(login)?, place, content, key).await })
    }

    fn change<'a>(
        &'a self,
        login: &'a Login,
        place: &'a Place,
        message: &'a str,
        content: &'a Content,
    ) -> Soon<'a, Answer<()>> {
        Box::pin(async move { Discord::change(self, by(login)?, place, message, content).await })
    }

    fn tell<'a>(&'a self, _: &'a Login, click: &'a Click, text: &'a str) -> Soon<'a, Answer<()>> {
        Box::pin(async move {
            // It works for a quarter of an hour.
            let token = click.token.as_deref();
            let token = token.ok_or_else(|| Failure::Refused("no click".into()))?;
            let path = format!("webhooks/{token}");
            self.ask_openly(&path, &form::whisper(text)).await?;
            Ok(())
        })
    }

    fn person<'a>(&'a self, login: &'a Login, id: &'a str) -> Soon<'a, Answer<Option<Person>>> {
        Box::pin(async move { Discord::person(self, by(login)?, id).await })
    }

    fn is_in<'a>(
        &'a self,
        login: &'a Login,
        id: &'a str,
        channel: &'a str,
    ) -> Soon<'a, Answer<bool>> {
        Box::pin(async move { self.may_write(by(login)?, id, channel).await })
    }

    fn people<'a>(
        &'a self,
        login: &'a Login,
        ids: &'a [String],
    ) -> Soon<'a, Answer<HashMap<String, Person>>> {
        Box::pin(async { Discord::people(self, by(login)?, ids).await })
    }

    fn find_people<'a>(
        &'a self,
        login: &'a Login,
        name: &'a str,
    ) -> Soon<'a, Answer<Vec<Choosable>>> {
        Box::pin(async move { Discord::find_people(self, by(login)?, name).await })
    }

    fn channels<'a>(&'a self, login: &'a Login) -> Soon<'a, Answer<Vec<Channel>>> {
        Box::pin(async { Discord::channels(self, by(login)?).await })
    }

    fn channel<'a>(&'a self, login: &'a Login, id: &'a str) -> Soon<'a, Answer<Channel>> {
        Box::pin(async move { Discord::channel(self, by(login)?, id).await })
    }

    fn roles<'a>(&'a self, login: &'a Login) -> Soon<'a, Answer<Vec<Choosable>>> {
        Box::pin(async { Discord::roles(self, by(login)?).await })
    }

    fn file<'a>(&'a self, login: &'a Login, address: &'a str) -> Soon<'a, Answer<Response>> {
        Box::pin(async move { Discord::file(self, by(login)?, address).await })
    }

    fn link<'a>(&'a self, login: &'a Login, place: &'a Place) -> Soon<'a, Answer<String>> {
        Box::pin(async { talk::link(by(login)?, place) })
    }

    fn named(&self, text: &str) -> Vec<String> {
        text::mentioned(text)
    }

    fn in_words(&self, login: &Login, text: &str, people: &HashMap<String, Person>) -> String {
        text::in_words(text, people, &login.account)
    }

    fn parts(&self, answer: &str) -> Vec<Part> {
        form::parts(answer)
    }
}

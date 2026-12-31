//! The server that a bot is in, with its channels and roles, and who can do what there.

use serde_json::Value;

use super::{
    client::{As, Discord, digits, why},
    rights::{self, Home},
};
use crate::bots::service::{Answer, Failure};

impl Discord {
    async fn home(&self, by: As<'_>) -> Answer<(Home, Value)> {
        let path = format!("guilds/{}?with_counts=true", digits(by.home)?);
        let guild = self.get(by, &path).await?;
        let home = Home::of(&guild).ok_or(Failure::Unclear)?;
        Ok((home, guild))
    }

    /// The roles of someone, if they are in the server.
    async fn roles_of(&self, by: As<'_>, who: &str) -> Answer<Option<Vec<String>>> {
        let path = format!("guilds/{}/members/{}", digits(by.home)?, digits(who)?);
        let member = match self.get(by, &path).await {
            Ok(member) => member,
            Err(Failure::Refused(why)) if why == why::UNKNOWN_MEMBER => return Ok(None),
            Err(failure) => return Err(failure),
        };
        let roles = member["roles"].as_array().into_iter().flatten();
        let roles = roles.filter_map(Value::as_str).map(str::to_owned);
        Ok(Some(roles.collect()))
    }

    /// Whether someone can see a channel of the server and write in its threads, right now.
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
        let needs = rights::VIEW | rights::SEND_IN_THREADS;
        Ok(
            channel["guild_id"] == by.home
                && home.rights_in(&channel, who, &roles) & needs == needs,
        )
    }
}

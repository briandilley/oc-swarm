//! The app at GitHub that a bot works with. Its owner makes it there, or the owner of an organization does with a
//! link. The bot's owner then shows who they are at GitHub, because the bot may never do more than they may.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use url::Url;
use uuid::Uuid;

use super::{Bots, Mine, lock};
use crate::{
    audit::{Action, Entry},
    git::Trouble,
    github::{
        Credentials, Form,
        bot::{ALLOWED, BotApp, BotKey, NewBotApp, is_plain},
    },
    hosts::Saved,
    identity::SignedIn,
    sandboxes::Denied,
    token::Token,
    vault::Secret,
};

const CREATED: &str = "bots/created";
/// Where the owner of an organization is once they are done.
const DONE: &str = "bot-app/done";
const NAME_AS_IN_ADDRESS: &str =
    "Enter the organization as in its address at GitHub, such as greenhouse-team.";
const HAS_ONE: &str = "The bot has an app at GitHub already.";
/// Nobody can guess a link, but looking for one needs the database.
const MOST_WRONG: u32 = 60;
const WRONG_COUNTS_FOR: Duration = Duration::from_secs(60);

/// The app, as the bot's owner sees it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct App {
    name: String,
    owner: String,
    is_organization: bool,
    /// Missing after the encryption key was replaced.
    has_key: bool,
    /// Who the bot's owner is at GitHub, once they have shown it.
    person: Option<String>,
    choose_at: String,
    delete_at: String,
}

#[derive(sqlx::FromRow)]
pub(super) struct AppRow {
    pub app: String,
    pub client_id: String,
    private_key: Option<Vec<u8>>,
    client_secret: Option<Vec<u8>>,
    owner: String,
    is_organization: bool,
    pub person: Option<i64>,
    person_name: Option<String>,
    pub author_id: Option<i64>,
}

/// A link for the owner of an organization.
#[derive(serde::Serialize)]
pub struct Link {
    address: String,
}

/// What they see there. Nothing about this swarm or its people.
#[derive(sqlx::FromRow, serde::Serialize)]
pub struct AskedApp {
    bot: String,
    organization: String,
}

/// Wrong links that someone without a sign-in tried, since when.
#[derive(Default)]
pub(super) struct Wrong(Mutex<Option<(Instant, u32)>>);

impl Wrong {
    fn are_too_many(&self) -> bool {
        let mut wrong = lock(&self.0);
        *wrong = wrong.filter(|(since, _)| since.elapsed() < WRONG_COUNTS_FOR);
        wrong.is_some_and(|(_, count)| count >= MOST_WRONG)
    }

    fn add(&self) {
        let mut wrong = lock(&self.0);
        let (since, count) = wrong.unwrap_or((Instant::now(), 0));
        *wrong = Some((since, count + 1));
    }
}

/// Why nobody gets to see what a link is for.
pub enum NoLink {
    Wrong,
    TooMany,
}

/// Who came back with a new app.
enum Maker {
    /// At this address of our server.
    Owner(Box<Mine>, Url),
    /// With a link for this organization.
    Linked(String),
}

fn key_of(client_id: &str) -> String {
    format!("GitHub key of a bot's app {client_id}")
}

fn secret_of(client_id: &str) -> String {
    format!("GitHub client secret of a bot's app {client_id}")
}

fn step_of(bot: Uuid, sign_in: Uuid) -> String {
    format!("GitHub sign-in {sign_in} for the bot {bot}")
}

impl Bots {
    /// The form with which someone makes the app of their bot. `origin` is where they have our page open.
    pub async fn begin_github(
        &self,
        mine: &Mine,
        origin: Option<&str>,
        organization: Option<&str>,
    ) -> anyhow::Result<Result<Form, Denied>> {
        if self.app_row(mine.bot()).await?.is_some() {
            return Ok(Denied::unavailable(HAS_ONE));
        }
        if organization.is_some_and(|name| !is_plain(name)) {
            return Ok(Denied::unavailable(NAME_AS_IN_ADDRESS));
        }
        let server = match self.git.opened_at(origin) {
            Ok(server) => server,
            Err(denied) => return Ok(Err(denied)),
        };
        let state = Token::new();
        self.expect(mine, &state, server, None).await?;
        let form = self.git.github().new_bot_app(&NewBotApp {
            name: &mine.name,
            servers: self.git.addresses(),
            created: server.join(CREATED)?,
            installed: server.join(&format!("bots/{}", mine.bot()))?,
            state: &state,
            organization,
        });
        Ok(Ok(form?))
    }

    /// Remembers that the owner of a bot goes to GitHub. Only the browser where they do that can come back with
    /// the result, to the same address of this server, once and within an hour. With a verifier, they show who
    /// they are.
    async fn expect(
        &self,
        mine: &Mine,
        state: &Token,
        server: &Url,
        verifier: Option<&Token>,
    ) -> anyhow::Result<()> {
        let verifier = verifier.map(|verifier| {
            let secret = Secret::new(verifier.reveal());
            let step = step_of(mine.bot(), mine.by.id);
            self.vault.encrypt(&secret, &step)
        });
        sqlx::query("DELETE FROM bot_app_steps WHERE expires_at < now()")
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO bot_app_steps (state_hash, bot, sign_in_id, server, verifier, expires_at)
             VALUES ($1, $2, $3, $4, $5, now() + interval '1 hour')",
        )
        .bind(state.hash())
        .bind(mine.bot())
        .bind(mine.by.id)
        .bind(server.as_str())
        .bind(verifier.transpose()?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A link with which the owner of an organization makes the app there, without an account here. It works for an
    /// hour, once, and ends the one before.
    pub async fn link_github(
        &self,
        mine: &Mine,
        origin: Option<&str>,
        organization: &str,
    ) -> anyhow::Result<Result<Link, Denied>> {
        if self.app_row(mine.bot()).await?.is_some() {
            return Ok(Denied::unavailable(HAS_ONE));
        }
        if !is_plain(organization) {
            return Ok(Denied::unavailable(NAME_AS_IN_ADDRESS));
        }
        let server = match self.git.opened_at(origin) {
            Ok(server) => server,
            Err(denied) => return Ok(Err(denied)),
        };
        let link = Token::new();
        sqlx::query(
            "INSERT INTO bot_app_steps (state_hash, bot, organization, expires_at)
             VALUES ($1, $2, $3, now() + interval '1 hour')
             ON CONFLICT (bot) WHERE sign_in_id IS NULL DO UPDATE SET
                 state_hash = excluded.state_hash, organization = excluded.organization,
                 expires_at = excluded.expires_at",
        )
        .bind(link.hash())
        .bind(mine.bot())
        .bind(organization)
        .execute(&self.pool)
        .await?;
        let address = server.join(&format!("bot-app/{}", link.reveal()))?;
        Ok(Ok(Link {
            address: address.into(),
        }))
    }

    /// What a link is for. Whoever has it needs no account here.
    pub async fn asked_app(&self, link: &Token) -> sqlx::Result<Result<AskedApp, NoLink>> {
        if self.wrong_links.are_too_many() {
            return Ok(Err(NoLink::TooMany));
        }
        let found = sqlx::query_as(
            "SELECT name AS bot, organization FROM bot_app_steps JOIN bots b ON b.id = bot
             WHERE state_hash = $1 AND sign_in_id IS NULL AND expires_at > now()
                 AND owner_id IS NOT NULL",
        )
        .bind(link.hash())
        .fetch_optional(&self.pool)
        .await?;
        if found.is_none() {
            self.wrong_links.add();
        }
        Ok(found.ok_or(NoLink::Wrong))
    }

    /// The form that makes the app with a link. The link stays until someone comes back with the app.
    pub async fn begin_with_link(
        &self,
        link: &Token,
        origin: Option<&str>,
    ) -> anyhow::Result<Result<Result<Form, Denied>, NoLink>> {
        let asked = match self.asked_app(link).await? {
            Ok(asked) => asked,
            Err(why) => return Ok(Err(why)),
        };
        let server = match self.git.opened_at(origin) {
            Ok(server) => server,
            Err(denied) => return Ok(Ok(Err(denied))),
        };
        let form = self.git.github().new_bot_app(&NewBotApp {
            name: &asked.bot,
            servers: self.git.addresses(),
            created: server.join(CREATED)?,
            installed: server.join(DONE)?,
            state: link,
            organization: Some(&asked.organization),
        });
        Ok(Ok(Ok(form?)))
    }

    /// Someone comes back with the new app. Returns their bot if they are its owner, and where they go next. Goes
    /// on if the browser leaves, because the code works only once.
    pub async fn created_github(
        &self,
        by: Option<SignedIn>,
        state: Token,
        code: String,
    ) -> anyhow::Result<(Option<Uuid>, Result<Url, Trouble>)> {
        let this = self.clone();
        let work = async move { this.finish_app(by, &state, &code).await };
        tokio::spawn(work).await?
    }

    async fn finish_app(
        &self,
        by: Option<SignedIn>,
        state: &Token,
        code: &str,
    ) -> anyhow::Result<(Option<Uuid>, Result<Url, Trouble>)> {
        let expired = (None, Err(Trouble::Expired));
        if by.is_none() && self.wrong_links.are_too_many() {
            return Ok(expired);
        }
        let step: Option<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            "DELETE FROM bot_app_steps
             WHERE state_hash = $1 AND expires_at > now() AND verifier IS NULL
                 AND (sign_in_id IS NULL OR sign_in_id = $2)
             RETURNING bot, organization, server",
        )
        .bind(state.hash())
        .bind(by.as_ref().map(|by| by.id))
        .fetch_optional(&self.pool)
        .await?;
        let (bot, maker) = match (step, by) {
            (Some((bot, Some(organization), _)), _) => (bot, Maker::Linked(organization)),
            (Some((bot, _, Some(server))), Some(by)) => match self.mine(by, bot).await? {
                Some(mine) => (bot, Maker::Owner(Box::new(mine), Url::parse(&server)?)),
                None => return Ok(expired),
            },
            _ => {
                self.wrong_links.add();
                return Ok(expired);
            }
        };
        let shown = matches!(maker, Maker::Owner(..)).then_some(bot);
        let github = self.git.github();
        let app = match github.created_bot(code).await {
            Ok(app) => app,
            Err(failure) => return Ok((shown, Err(failure.into()))),
        };
        if let Maker::Linked(organization) = &maker
            && !(app.is_organization && app.owner.eq_ignore_ascii_case(organization))
        {
            return Ok((None, Err(Trouble::Elsewhere)));
        }
        if !self.keep_app(bot, &maker, &app).await? {
            return Ok((shown, Err(Trouble::AlreadyConnected)));
        }
        Ok((
            shown,
            Ok(match &maker {
                Maker::Owner(mine, server) => self.show_who(mine, server, &app.client_id).await?,
                // The bot's owner does that later, on the bot's page.
                Maker::Linked(_) => github.choose(&app.slug)?,
            }),
        ))
    }

    /// Returns whether the bot had none yet.
    async fn keep_app(&self, bot: Uuid, maker: &Maker, app: &BotApp) -> anyhow::Result<bool> {
        let key = self.vault.encrypt(&app.key, &key_of(&app.client_id))?;
        let secret = secret_of(&app.client_id);
        let secret = self.vault.encrypt(&app.client_secret, &secret)?;
        let mut change = self.pool.begin().await?;
        let owner: Option<(String, String)> = sqlx::query_as(
            "SELECT username, name FROM bots b JOIN users u ON u.id = owner_id
             WHERE b.id = $1 FOR NO KEY UPDATE OF b",
        )
        .bind(bot)
        .fetch_optional(&mut *change)
        .await?;
        let Some((owner, name)) = owner else {
            return Ok(false);
        };
        let added = sqlx::query(
            "INSERT INTO bot_apps (app, client_id, private_key, client_secret, owner,
                 is_organization, bot)
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
        )
        .bind(&app.slug)
        .bind(&app.client_id)
        .bind(key)
        .bind(secret)
        .bind(&app.owner)
        .bind(app.is_organization)
        .bind(bot)
        .execute(&mut *change)
        .await?;
        if added.rows_affected() == 0 {
            return Ok(false);
        }
        // Whoever has a link for it could only come too late.
        sqlx::query("DELETE FROM bot_app_steps WHERE bot = $1")
            .bind(bot)
            .execute(&mut *change)
            .await?;
        let how = match maker {
            Maker::Owner(..) => "",
            Maker::Linked(_) => ", with a link",
        };
        Entry::new(Action::BotChanged)
            .by(&owner)
            .about(&name)
            .detail(&format!("Connected GitHub{how}"))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(true)
    }

    /// Where the owner of a bot shows who they are at GitHub.
    async fn show_who(&self, mine: &Mine, server: &Url, client_id: &str) -> anyhow::Result<Url> {
        let (state, verifier) = (Token::new(), Token::new());
        self.expect(mine, &state, server, Some(&verifier)).await?;
        let back = server.join(ALLOWED)?;
        self.git.github().allow(&back, client_id, &state, &verifier)
    }

    /// The same from the bot's page, for example after someone else made the app.
    pub async fn confirm_github(
        &self,
        mine: &Mine,
        origin: Option<&str>,
    ) -> anyhow::Result<Result<Url, Denied>> {
        let server = match self.git.opened_at(origin) {
            Ok(server) => server,
            Err(denied) => return Ok(Err(denied)),
        };
        Ok(match self.app_row(mine.bot()).await? {
            Some(row) if row.client_secret.is_some() => {
                Ok(self.show_who(mine, server, &row.client_id).await?)
            }
            _ => Denied::unavailable("Connect GitHub first."),
        })
    }

    /// They come back. The server reads who they are, and ends that login. Returns their bot, and
    /// where they go next, if they still have to choose repositories.
    pub async fn confirmed_github(
        &self,
        by: SignedIn,
        state: Token,
        code: String,
    ) -> anyhow::Result<(Option<Uuid>, Result<Option<Url>, Trouble>)> {
        let this = self.clone();
        let work = async move {
            let step: Option<(Uuid, String, Vec<u8>)> = sqlx::query_as(
                "DELETE FROM bot_app_steps
                 WHERE state_hash = $1 AND sign_in_id = $2 AND expires_at > now()
                     AND verifier IS NOT NULL
                 RETURNING bot, server, verifier",
            )
            .bind(state.hash())
            .bind(by.id)
            .fetch_optional(&this.pool)
            .await?;
            let Some((bot, server, verifier)) = step else {
                return Ok((None, Err(Trouble::Expired)));
            };
            let verifier = this.vault.decrypt(&verifier, &step_of(bot, by.id))?;
            let Some(mine) = this.mine(by, bot).await? else {
                return Ok((None, Err(Trouble::Expired)));
            };
            let back = Url::parse(&server)?.join(ALLOWED)?;
            let verifier = Token::received(verifier.reveal());
            Ok((
                Some(bot),
                this.note_who(&mine, &back, &code, &verifier).await?,
            ))
        };
        tokio::spawn(work).await?
    }

    async fn note_who(
        &self,
        mine: &Mine,
        back: &Url,
        code: &str,
        verifier: &Token,
    ) -> anyhow::Result<Result<Option<Url>, Trouble>> {
        let bot = mine.bot();
        let Some(row) = self.app_row(bot).await? else {
            return Ok(Err(Trouble::Expired));
        };
        let Some(secret) = &row.client_secret else {
            return Ok(Err(Trouble::Expired));
        };
        let app = Credentials {
            secret: self.vault.decrypt(secret, &secret_of(&row.client_id))?,
            id: row.client_id.clone(),
        };
        let github = self.git.github();
        let login = match github.sign_in(back, &app, code, verifier).await {
            Ok(login) => login,
            Err(failure) => return Ok(Err(failure.into())),
        };
        let account = github.account(&login.access).await;
        // Nobody needs it for more. If this fails, it ends by itself after some hours, because nothing here keeps it.
        let _ = github.end(&app, &login.access).await;
        let account = match account {
            Ok(account) => account,
            Err(failure) => return Ok(Err(failure.into())),
        };
        let mut change = self.pool.begin().await?;
        let noted = sqlx::query(
            "UPDATE bot_apps SET person = $3, person_name = $4 WHERE bot = $1 AND client_id = $2",
        )
        .bind(bot)
        .bind(&app.id)
        .bind(account.id)
        .bind(&account.login)
        .execute(&mut *change)
        .await?;
        if noted.rows_affected() == 0 {
            return Ok(Err(Trouble::Expired));
        }
        self.changed_by(mine, "Showed who its owner is at GitHub")
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.forget_logins(bot);
        let key = self.key_in(&row)?;
        let is_installed = match &key {
            Some(key) => github.bot_login(key, None).await.is_ok(),
            None => true,
        };
        Ok(Ok(match is_installed {
            true => None,
            false => Some(github.choose(&row.app)?),
        }))
    }

    /// Forgets the app and its key. Only its owner can delete it at GitHub.
    pub async fn disconnect_github(&self, mine: &Mine) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let gone = sqlx::query("DELETE FROM bot_apps WHERE bot = $1")
            .bind(mine.bot())
            .execute(&mut *change)
            .await?;
        if gone.rows_affected() == 0 {
            return Ok(Saved::Missing);
        }
        // Another app may reach others.
        sqlx::query("DELETE FROM bot_repositories WHERE bot = $1")
            .bind(mine.bot())
            .execute(&mut *change)
            .await?;
        self.changed_by(mine, "Disconnected GitHub")
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.forget_logins(mine.bot());
        self.hosts().say_changed();
        Ok(Saved::Done)
    }

    pub(super) async fn show_github(&self, bot: Uuid) -> anyhow::Result<Option<App>> {
        let Some(row) = self.app_row(bot).await? else {
            return Ok(None);
        };
        let github = self.git.github();
        let organization = row.is_organization.then_some(&*row.owner);
        Ok(Some(App {
            choose_at: github.choose(&row.app)?.into(),
            delete_at: github.delete_bot(&row.app, organization)?.into(),
            has_key: row.private_key.is_some(),
            name: row.app,
            owner: row.owner,
            is_organization: row.is_organization,
            person: row.person_name,
        }))
    }

    pub(super) async fn app_row(&self, bot: Uuid) -> sqlx::Result<Option<AppRow>> {
        sqlx::query_as(
            "SELECT app, client_id, private_key, client_secret, owner, is_organization, person,
                 person_name, author_id
             FROM bot_apps WHERE bot = $1",
        )
        .bind(bot)
        .fetch_optional(&self.pool)
        .await
    }

    /// What the bot asks GitHub with, if it was not lost.
    pub(super) fn key_in(&self, row: &AppRow) -> anyhow::Result<Option<BotKey>> {
        let Some(key) = &row.private_key else {
            return Ok(None);
        };
        Ok(Some(BotKey {
            key: self.vault.decrypt(key, &key_of(&row.client_id))?,
            client_id: row.client_id.clone(),
        }))
    }
}

impl AppRow {
    /// Whether the bot can work with repositories.
    pub fn is_ready(&self) -> bool {
        self.private_key.is_some() && self.person.is_some()
    }
}

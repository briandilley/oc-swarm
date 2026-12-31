//! What the server asks GitHub for a bot. Nobody signs in as that, so it works with the private key of the
//! bot's own app. Each login is only for what one request needs, and never leaves the server.

use std::time::Duration;

use base64::prelude::BASE64_STANDARD;
use futures_util::{StreamExt, TryStreamExt, stream};
use http_body_util::StreamBody;
use hyper::body::Frame;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Map;
use time::OffsetDateTime;

use super::*;
use crate::bots::code::Sending;

/// GitHub allows 10 minutes, by its own clock.
const SIGNED_FOR: i64 = 8 * 60;
const CLOCK_MAY_BE_OFF: i64 = 60;
/// How long a clone or a push may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MOST_REPOSITORY_PAGES: usize = 20;
/// Of the private ones, GitHub has to say for each whether the owner of the bot can read it.
const MOST_LOOKED_AT: usize = 300;
const LOOKS_AT_ONCE: usize = 10;
/// GitHub takes 34 characters, and a number comes after this.
const LONGEST_APP: usize = 27;
/// GitHub takes 10.
const MOST_WAYS_BACK: usize = 10;
/// Where people come back to who showed who they are.
pub const ALLOWED: &str = "bots/allowed";

/// The app of a bot, as GitHub made it.
pub struct BotApp {
    pub slug: String,
    pub client_id: String,
    pub client_secret: Secret,
    /// In the form that `jsonwebtoken` takes.
    pub key: Secret,
    pub owner: String,
    pub is_organization: bool,
}

/// How someone makes the app of a bot.
pub struct NewBotApp<'a> {
    /// What the bot is called.
    pub name: &'a str,
    /// All addresses of this server. Its owner can show who they are at each.
    pub servers: &'a [Url],
    /// Where they come back to with the app.
    pub created: Url,
    /// Where they are once they have chosen repositories.
    pub installed: Url,
    pub state: &'a Token,
    /// Without one, it is made in their own account.
    pub organization: Option<&'a str>,
}

/// What a bot asks with.
pub struct BotKey {
    pub client_id: String,
    pub key: Secret,
}

#[derive(Clone, Serialize)]
pub struct BotRepository {
    pub id: i64,
    pub name: String,
    pub private: bool,
    /// The branch that pull requests are for.
    #[serde(skip)]
    pub base: String,
    #[serde(skip)]
    pub archived: bool,
    /// How pull requests can be merged there, in GitHub's own order.
    #[serde(skip)]
    merges_with: Vec<&'static str>,
}

impl BotRepository {
    fn read(value: &Value) -> Option<Self> {
        let name = value["full_name"].as_str()?;
        // It becomes a part of addresses, and of what agents read.
        let (owner, own) = name.split_once('/')?;
        let is_name = is_plain(own.strip_prefix('.').unwrap_or(own)) && own != ".git";
        (is_plain(owner) && is_name).then_some(())?;
        Some(Self {
            id: value["id"].as_i64()?,
            name: name.into(),
            private: value["private"].as_bool().unwrap_or(true),
            base: value["default_branch"].as_str().unwrap_or("main").into(),
            archived: value["archived"] == true,
            // Without the right to merge, GitHub doesn't say what is allowed.
            merges_with: [
                // First, because the others keep the messages of all commits, which nobody was shown.
                ("squash", "allow_squash_merge"),
                ("merge", "allow_merge_commit"),
                ("rebase", "allow_rebase_merge"),
            ]
            .into_iter()
            .filter(|(_, allowed)| value[allowed] != false)
            .map(|(way, _)| way)
            .collect(),
        })
    }
}

/// Whether a name of GitHub's can only be a name.
pub fn is_plain(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    !name.is_empty() && !name.starts_with('.') && name.bytes().all(plain)
}

/// What someone may do in a repository, as GitHub says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Right {
    Nothing,
    Read,
    Write,
}

/// What a login may do in the one repository that it is for.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum May {
    Read,
    Push,
    PullRequests,
    /// Only the server itself has such a login.
    Merge,
}

impl May {
    /// What the owner of a bot has to be allowed themselves, or the bot isn't either.
    pub fn needs(self) -> Right {
        match self {
            Self::Read => Right::Read,
            Self::Push | Self::PullRequests | Self::Merge => Right::Write,
        }
    }

    fn permissions(self) -> Value {
        match self {
            Self::Read => json!({ "contents": "read" }),
            Self::Push => json!({ "contents": "write" }),
            Self::PullRequests => json!({ "contents": "read", "pull_requests": "write" }),
            Self::Merge => json!({
                "metadata": "read", "contents": "write", "pull_requests": "write"
            }),
        }
    }
}

pub struct PullRequest {
    pub number: i64,
    pub address: String,
    /// Whether it was there already.
    pub before: bool,
}

/// Why there is no pull request.
pub enum NoPullRequest {
    /// GitHub said why, in words for the agent.
    Refused(String),
    Unclear,
}

impl From<Failure> for NoPullRequest {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Refused => {
                Self::Refused("GitHub doesn't let the bot into this repository any more.".into())
            }
            Failure::Unclear => Self::Unclear,
        }
    }
}

/// A pull request on its way to be merged.
pub struct Mergeable {
    pub is_merged: bool,
    /// As whoever changed it last wrote it.
    pub title: String,
    /// The branch that it goes into.
    pub base: String,
    was_draft: bool,
    /// GitHub's other ID, which is needed to end a draft.
    node: String,
    /// The commit that is looked at here. Only this one gets merged.
    pub commit: String,
    way: &'static str,
    /// Whether GitHub still has to look at it, and refuses until it has.
    is_new: bool,
}

impl Mergeable {
    /// Whether the messages of its commits get into the main branch too. An agent wrote those, and they can close
    /// issues or name people.
    pub fn keeps_messages(&self) -> bool {
        self.way != "squash"
    }
}

/// What a refusal is about. The hint is for the most common reason.
const PROPOSING: &str = "the pull request (has the branch been pushed, with at least one commit?)";

/// What a pull request is made from.
pub struct Proposal<'a> {
    pub repository: &'a str,
    pub branch: &'a str,
    pub base: &'a str,
    pub title: &'a str,
    pub text: &'a str,
}

impl GitHub {
    /// The form that makes the app of a bot. Only the account where it is made can install it.
    pub fn new_bot_app(&self, new: &NewBotApp<'_>) -> anyhow::Result<Form> {
        let mut number = [0; 3];
        getrandom::fill(&mut number)?;
        let [a, b, c] = number;
        let allowed = new.servers.iter().map(|server| server.join(ALLOWED));
        let allowed: Vec<Url> = allowed.take(MOST_WAYS_BACK).collect::<Result<_, _>>()?;
        let manifest = json!({
            "name": format!("{} {a:02x}{b:02x}{c:02x}", name_for_app(new.name)),
            "description": "Lets a bot of an OpenCode Swarm work with the repositories that its owner \
                            chooses.",
            "url": PROJECT,
            "redirect_url": new.created.as_str(),
            "callback_urls": allowed.iter().map(Url::as_str).collect::<Vec<_>>(),
            "setup_url": new.installed.as_str(),
            "public": false,
            "default_permissions": {
                "metadata": "read", "contents": "write", "pull_requests": "write"
            },
        });
        let mut address = self.web.join(&match new.organization {
            Some(name) => format!("organizations/{name}/settings/apps/new"),
            None => "settings/apps/new".into(),
        })?;
        address
            .query_pairs_mut()
            .append_pair("state", new.state.reveal());
        Ok(Form {
            address: address.into(),
            manifest: manifest.to_string(),
        })
    }

    /// Where someone deletes the app of a bot.
    pub fn delete_bot(&self, app: &str, organization: Option<&str>) -> anyhow::Result<Url> {
        Ok(match organization {
            Some(name) => self.web.join(&format!(
                "organizations/{name}/settings/apps/{app}/advanced"
            ))?,
            None => self.delete(app)?,
        })
    }

    pub async fn created_bot(&self, code: &str) -> Answer<BotApp> {
        #[derive(Deserialize)]
        struct Made {
            slug: String,
            client_id: String,
            client_secret: Secret,
            pem: Secret,
            owner: Owner,
        }
        #[derive(Deserialize)]
        struct Owner {
            login: String,
            #[serde(rename = "type")]
            kind: String,
        }
        // It becomes a part of the address.
        if code.is_empty() || !code.bytes().all(|one| one.is_ascii_alphanumeric()) {
            return Err(Failure::Refused);
        }
        let path = format!("app-manifests/{code}/conversions");
        let made: Made = read(self.api(Method::POST, &path)?).await?;
        if !is_plain(&made.slug) || !is_plain(&made.owner.login) {
            return Err(Failure::Unclear);
        }
        let lines = made.pem.reveal().lines();
        let key: String = lines.filter(|line| !line.starts_with("-----")).collect();
        let app = BotApp {
            slug: made.slug,
            client_id: made.client_id,
            client_secret: made.client_secret,
            key: Secret::new(key.trim()),
            is_organization: made.owner.kind == "Organization",
            owner: made.owner.login,
        };
        // Otherwise nothing would ever work with it.
        sign(&app.client_id, &app.key)?;
        Ok(app)
    }

    /// GitHub's ID of who the app's commits are from.
    pub async fn bot_author(&self, app: &str) -> Answer<i64> {
        #[derive(Deserialize)]
        struct User {
            id: i64,
        }
        // Everyone can ask this.
        let user: User = read(self.api(Method::GET, &format!("users/{app}%5Bbot%5D"))?).await?;
        Ok(user.id)
    }

    /// Makes a login that ends after an hour. Without a repository, it is for all that the app
    /// reaches, and only says what they are.
    pub async fn bot_login(&self, key: &BotKey, only: Option<(i64, May)>) -> Answer<Secret> {
        #[derive(Deserialize)]
        struct Installation {
            id: i64,
            suspended_at: Option<String>,
        }
        #[derive(Deserialize)]
        struct Given {
            token: Secret,
        }
        let signed = sign(&key.client_id, &key.key)?;
        let ask = self.api(Method::GET, "app/installations")?;
        let all: Vec<Installation> = read(ask.bearer_auth(signed.reveal())).await?;
        // Only its owner can install it, so there is one at most.
        let found = all.into_iter().find(|one| one.suspended_at.is_none());
        let id = found.ok_or(Failure::Refused)?.id;
        let mut ask = Map::new();
        let permissions = match only {
            Some((repository, may)) => {
                ask.insert("repository_ids".into(), json!([repository]));
                may.permissions()
            }
            None => json!({ "metadata": "read" }),
        };
        ask.insert("permissions".into(), permissions);
        let request = self.api(
            Method::POST,
            &format!("app/installations/{id}/access_tokens"),
        )?;
        let request = request
            .bearer_auth(signed.reveal())
            .header("content-type", "application/json")
            .body(Value::from(ask).to_string());
        let given: Given = read(request).await?;
        Ok(given.token)
    }

    /// What someone is called right now. Nothing if they have no account any more.
    async fn name_of(&self, login: &Secret, person: i64) -> Answer<Option<String>> {
        let path = format!("user/{person}");
        let (status, found) = self.ask_as(login, Method::GET, &path, None).await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let name = found["login"].as_str().filter(|name| is_plain(name));
        match name {
            Some(name) if status.is_success() && found["id"].as_i64() == Some(person) => {
                Ok(Some(name.into()))
            }
            _ => {
                tracing::warn!(%status, "GitHub doesn't say who the owner of a bot is");
                Err(Failure::Unclear)
            }
        }
    }

    /// What someone may do in a repository right now. GitHub counts their teams and the rules of an
    /// organization. Whatever isn't a clear answer is an error, and never a yes.
    async fn right_as(
        &self,
        login: &Secret,
        (person, name): (i64, &str),
        repository: &str,
    ) -> Answer<Right> {
        let path = format!("repos/{repository}/collaborators/{name}/permission");
        let (status, said) = self.ask_as(login, Method::GET, &path, None).await?;
        let right = match said["permission"].as_str() {
            _ if status == StatusCode::NOT_FOUND => return Ok(Right::Nothing),
            Some("none") if status.is_success() => return Ok(Right::Nothing),
            Some("read") if status.is_success() => Right::Read,
            Some("write" | "admin") if status.is_success() => Right::Write,
            _ => {
                tracing::warn!(%status, "GitHub doesn't say what the owner of a bot may do");
                return Err(Failure::Unclear);
            }
        };
        // Someone else may have taken that name just now.
        match said["user"]["id"].as_i64() == Some(person) {
            true => Ok(right),
            false => Err(Failure::Unclear),
        }
    }

    /// The same by GitHub's ID of them.
    pub async fn right_of(&self, login: &Secret, person: i64, repository: &str) -> Answer<Right> {
        match self.name_of(login, person).await? {
            Some(name) => self.right_as(login, (person, &name), repository).await,
            None => Ok(Right::Nothing),
        }
    }

    /// All repositories that the app reaches and this person can read, and how many more there may be.
    pub async fn bot_repositories(
        &self,
        key: &BotKey,
        person: i64,
    ) -> Answer<(Vec<BotRepository>, usize)> {
        let login = self.bot_login(key, None).await?;
        let Some(name) = self.name_of(&login, person).await? else {
            return Ok((Vec::new(), 0));
        };
        let (all, mut more) = self.all_repositories(&login).await?;
        let (private, public): (Vec<_>, Vec<_>) = all.into_iter().partition(|one| one.private);
        more += private.len().saturating_sub(MOST_LOOKED_AT);
        let (login, name) = (&login, &*name);
        let looks = private
            .into_iter()
            .take(MOST_LOOKED_AT)
            .map(|one| async move {
                let right = self.right_as(login, (person, name), &one.name).await?;
                Ok((right >= Right::Read).then_some(one))
            });
        let readable: Vec<Option<BotRepository>> = stream::iter(looks)
            .buffer_unordered(LOOKS_AT_ONCE)
            .try_collect()
            .await?;
        let mut all: Vec<_> = readable.into_iter().flatten().chain(public).collect();
        all.sort_by_key(|one| one.name.to_lowercase());
        Ok((all, more))
    }

    async fn all_repositories(&self, login: &Secret) -> Answer<(Vec<BotRepository>, usize)> {
        let (mut all, mut seen, mut total) = (Vec::new(), 0, 0);
        for page in 1..=MOST_REPOSITORY_PAGES {
            let path = format!("installation/repositories?per_page={PAGE}&page={page}");
            let ask = self.api(Method::GET, &path)?.bearer_auth(login.reveal());
            let found: Value = read(ask).await?;
            let listed = found["repositories"].as_array().ok_or(Failure::Unclear)?;
            total = found["total_count"].as_u64().unwrap_or_default();
            seen += listed.len();
            all.extend(listed.iter().filter_map(BotRepository::read));
            if listed.len() < PAGE {
                break;
            }
        }
        let more = usize::try_from(total)
            .unwrap_or(usize::MAX)
            .saturating_sub(seen);
        Ok((all, more))
    }

    /// How a repository is right now. It may have another name since someone chose it.
    pub async fn bot_repository(&self, login: &Secret, id: i64) -> Answer<BotRepository> {
        let ask = self.api(Method::GET, &format!("repositories/{id}"))?;
        let found: Value = read(ask.bearer_auth(login.reveal())).await?;
        BotRepository::read(&found).ok_or(Failure::Unclear)
    }

    /// Opens a pull request from a branch, as a draft where GitHub has those. If there is one
    /// already, changes that, so asking again after a lost answer makes no second one.
    pub async fn propose(
        &self,
        login: &Secret,
        proposal: &Proposal<'_>,
    ) -> Result<PullRequest, NoPullRequest> {
        let Proposal {
            repository,
            branch,
            base,
            title,
            text,
        } = *proposal;
        let pulls = format!("repos/{repository}/pulls");
        let owner = repository.split('/').next().unwrap_or_default();
        let head = format!("{owner}:{branch}");
        let head = utf8_percent_encode(&head, NON_ALPHANUMERIC);
        let path = format!("{pulls}?state=open&head={head}");
        let (status, found) = self.ask_as(login, Method::GET, &path, None).await?;
        if !status.is_success() {
            return Err(refused(status, &found, PROPOSING));
        }
        // An older GitHub or a proxy could ignore what was asked for.
        let is_ours = |one: &&Value| one["head"]["ref"] == branch;
        let mut listed = found.as_array().into_iter().flatten();
        if let Some(before) = listed.find(is_ours).and_then(|one| one["number"].as_i64()) {
            let change = json!({ "title": title, "body": text });
            let path = format!("{pulls}/{before}");
            let (status, found) = self
                .ask_as(login, Method::PATCH, &path, Some(change))
                .await?;
            return match status.is_success() {
                true => pull_request(repository, &found, true),
                false => Err(refused(status, &found, PROPOSING)),
            };
        }
        let mut new = json!({
            "title": title, "body": text, "head": branch, "base": base, "draft": true
        });
        let mut made = self
            .ask_as(login, Method::POST, &pulls, Some(new.clone()))
            .await?;
        // Private repositories on GitHub's free plans have none.
        let drafts = |found: &Value| found.to_string().to_lowercase().contains("draft");
        if made.0 == StatusCode::UNPROCESSABLE_ENTITY && drafts(&made.1) {
            new["draft"] = false.into();
            made = self.ask_as(login, Method::POST, &pulls, Some(new)).await?;
        }
        match made {
            (status, found) if status.is_success() => pull_request(repository, &found, false),
            (status, found) => Err(refused(status, &found, PROPOSING)),
        }
    }

    /// Looks at a pull request before it is merged. It has to be open, and from this branch.
    pub async fn look_before_merge(
        &self,
        login: &Secret,
        repository: &BotRepository,
        number: i64,
        branch: &str,
    ) -> Result<Mergeable, NoPullRequest> {
        let path = format!("repos/{}/pulls/{number}", repository.name);
        let (status, found) = self.ask_as(login, Method::GET, &path, None).await?;
        if !status.is_success() {
            return Err(refused(status, &found, "to show the pull request"));
        }
        let head = &found["head"];
        let is_ours = head["ref"] == branch && head["repo"]["id"].as_i64() == Some(repository.id);
        let is_merged = found["merged"] == true;
        let no = |why: &str| Err(NoPullRequest::Refused(why.into()));
        if !is_ours {
            return no("This pull request isn't from this thread's branch any more.");
        }
        if !is_merged && found["state"] != "open" {
            return no("Someone closed this pull request.");
        }
        if !is_merged && found["mergeable"] == false {
            return no(
                "It has conflicts with the main branch. The agent has to solve and push those first.",
            );
        }
        if !is_merged && found["base"]["ref"] != *repository.base {
            return no(
                "Someone pointed this pull request at another branch than the main one, so a person \
                 has to merge it at GitHub.",
            );
        }
        let way = match is_merged {
            true => "",
            false => self.way_to_merge(login, repository).await?,
        };
        let text = |value: &Value| value.as_str().map(str::to_owned);
        Ok(Mergeable {
            is_merged,
            title: text(&found["title"]).unwrap_or_default(),
            base: text(&found["base"]["ref"]).unwrap_or_default(),
            was_draft: found["draft"] == true,
            is_new: found["draft"] == true || found["mergeable"].is_null(),
            way,
            node: text(&found["node_id"]).ok_or(NoPullRequest::Unclear)?,
            commit: text(&head["sha"]).ok_or(NoPullRequest::Unclear)?,
        })
    }

    /// The first way to merge that the repository and the rules of its main branch allow.
    async fn way_to_merge(
        &self,
        login: &Secret,
        repository: &BotRepository,
    ) -> Result<&'static str, NoPullRequest> {
        let base = utf8_percent_encode(&repository.base, NON_ALPHANUMERIC);
        let path = format!(
            "repos/{}/rules/branches/{base}?per_page=100",
            repository.name
        );
        let (status, found) = self.ask_as(login, Method::GET, &path, None).await?;
        let rules = match status {
            status if status.is_success() => found.as_array().cloned().unwrap_or_default(),
            // Private repositories on GitHub's free plans have none.
            StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => Vec::new(),
            status => return Err(refused(status, &found, "to say what its rules are")),
        };
        if rules.iter().any(|one| one["type"] == "merge_queue") {
            return Err(NoPullRequest::Refused(
                "This repository merges with a queue, which the bot can't use. A person has to do \
                 it at GitHub."
                    .into(),
            ));
        }
        let allows = |way: &&&str| {
            rules.iter().all(|one| match one["type"].as_str() {
                Some("required_linear_history") => **way != "merge",
                Some("pull_request") => one["parameters"]["allowed_merge_methods"]
                    .as_array()
                    .is_none_or(|all| all.iter().any(|one| one == **way)),
                _ => true,
            })
        };
        let way = repository.merges_with.iter().find(allows);
        way.copied().ok_or_else(|| {
            NoPullRequest::Refused("The rules of this repository allow no way to merge.".into())
        })
    }

    /// Ends a draft, because those can't be merged. Only GitHub's other interface can do that.
    pub async fn end_draft(&self, login: &Secret, one: &Mergeable) -> Result<(), NoPullRequest> {
        if !one.was_draft {
            return Ok(());
        }
        let ask = json!({
            "query": "mutation($id: ID!) { markPullRequestReadyForReview(input: \
                      { pullRequestId: $id }) { pullRequest { isDraft } } }",
            "variables": { "id": one.node }
        });
        let asked = self.ask_as(login, Method::POST, "graphql", Some(ask));
        let (status, said) = asked.await?;
        // It also says 200 when it refuses.
        let ready = &said["data"]["markPullRequestReadyForReview"]["pullRequest"];
        match status.is_success() && ready["isDraft"] == false {
            true => Ok(()),
            false => Err(refused(status, &said, "to end the draft")),
        }
    }

    /// Merges what was looked at, in the way that is allowed. GitHub's rules for the
    /// branch count, so it may refuse. Otherwise says whether it is merged, or not ready yet.
    pub async fn merge(
        &self,
        login: &Secret,
        repository: &BotRepository,
        number: i64,
        one: &Mergeable,
        is_last: bool,
    ) -> Result<bool, NoPullRequest> {
        let path = format!("repos/{}/pulls/{number}/merge", repository.name);
        // Otherwise GitHub takes the words itself, and some of those can change without anyone in the
        // thread seeing them. They can close issues or keep checks from running.
        let ask = json!({
            "sha": one.commit, "merge_method": one.way,
            "commit_title": format!("{} (#{number})", one.title),
            "commit_message": "Someone allowed this merge.",
        });
        let asked = self.ask_as(login, Method::PUT, &path, Some(ask));
        let (status, said) = asked.await?;
        if status.is_success() && said["merged"] == true {
            return Ok(true);
        }
        if status == StatusCode::METHOD_NOT_ALLOWED && one.is_new && !is_last {
            return Ok(false);
        }
        Err(refused(status, &said, "to merge it"))
    }

    async fn ask_as(
        &self,
        login: &Secret,
        method: Method,
        path: &str,
        ask: Option<Value>,
    ) -> Answer<(StatusCode, Value)> {
        let mut request = self.api(method, path)?.bearer_auth(login.reveal());
        if let Some(ask) = ask {
            request = request
                .header("content-type", "application/json")
                .body(ask.to_string());
        }
        let mut answer = request.send().await.map_err(unclear)?;
        if answer.status() == StatusCode::FORBIDDEN && super::is_limited(&answer) {
            return Err(Failure::Unclear);
        }
        let mut body = Vec::new();
        while let Some(part) = answer.chunk().await.map_err(unclear)? {
            body.extend(part);
            if body.len() > LONGEST_ANSWER {
                return Err(Failure::Unclear);
            }
        }
        Ok((
            answer.status(),
            serde_json::from_slice(&body).unwrap_or_default(),
        ))
    }

    /// Passes on what `git` asks about one repository. `action` is the rest of the address. An error
    /// in the body ends the request, so GitHub never takes a part of it for all.
    pub async fn pass_git(
        &self,
        login: &Secret,
        repository: &str,
        action: &str,
        headers: Vec<(&'static str, String)>,
        body: Option<Sending>,
    ) -> Answer<Response> {
        let address = self.web.join(&format!("{repository}.git/{action}"));
        let address = address.map_err(|_| Failure::Unclear)?;
        let mut request = match body {
            Some(body) => {
                let parts = stream::unfold(Some(body), |body| async {
                    let mut body = body?;
                    let part = body.next().await?;
                    let more = part.is_ok().then_some(body);
                    Some((part, more))
                });
                let parts = parts.map(|part| part.map(Frame::data));
                let body = reqwest::Body::wrap(StreamBody::new(parts));
                self.client.post(address).body(body)
            }
            None => self.client.get(address),
        };
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let password = BASE64_STANDARD.encode(format!("{USERNAME}:{}", login.reveal()));
        let request = request
            .header("authorization", format!("Basic {password}"))
            .timeout(GIT_TIMEOUT);
        request.send().await.map_err(unclear)
    }
}

/// The name of a bot as GitHub takes it for an app.
fn name_for_app(name: &str) -> String {
    let allowed = |one: char| one.is_ascii_alphanumeric() || one == ' ' || one == '-';
    let plain: String = name.chars().filter(|one| allowed(*one)).collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    let plain = words.join(" ");
    // GitHub keeps names for itself that begin like this.
    let small = plain.to_ascii_lowercase();
    let is_taken = ["git", "gist"].iter().any(|start| small.starts_with(start));
    let plain = match plain.is_empty() || is_taken {
        true => format!("Bot {plain}").trim_end().into(),
        false => plain,
    };
    plain[..plain.len().min(LONGEST_APP)].trim_end().into()
}

/// Shows GitHub that this is the app.
fn sign(client_id: &str, key: &Secret) -> Answer<Secret> {
    let key = BASE64_STANDARD.decode(key.reveal());
    let key = EncodingKey::from_rsa_der(&key.map_err(|_| Failure::Unclear)?);
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let claims = json!({
        "iat": now - CLOCK_MAY_BE_OFF, "exp": now + SIGNED_FOR, "iss": client_id
    });
    let signed = encode(&Header::new(Algorithm::RS256), &claims, &key);
    let signed = signed.map_err(|_| {
        tracing::error!("GitHub gave a key that can't sign anything");
        Failure::Unclear
    })?;
    Ok(Secret::new(&signed))
}

fn pull_request(
    repository: &str,
    found: &Value,
    before: bool,
) -> Result<PullRequest, NoPullRequest> {
    let number = found["number"].as_i64().ok_or(NoPullRequest::Unclear)?;
    Ok(PullRequest {
        number,
        address: address_of(repository, number),
        before,
    })
}

pub fn address_of(repository: &str, number: i64) -> String {
    format!("https://{HOST}/{repository}/pull/{number}")
}

/// `what` is what GitHub should have done.
fn refused(status: StatusCode, said: &Value, what: &str) -> NoPullRequest {
    if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        tracing::warn!(%status, "GitHub has a problem");
        return NoPullRequest::Unclear;
    }
    let errors = said["errors"].as_array().into_iter().flatten();
    let errors = errors.filter_map(|one| one["message"].as_str().or(one.as_str()));
    let words: Vec<&str> = said["message"].as_str().into_iter().chain(errors).collect();
    let words: String = words.join(". ").chars().take(500).collect();
    NoPullRequest::Refused(format!("GitHub refused {what}. It said: {words}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_gets_a_name_that_github_takes() {
        for (name, expected) in [
            ("Fern", "Fern"),
            ("Fern  (shop) – bot", "Fern shop bot"),
            ("Кузя", "Bot"),
            ("GitHub helper", "Bot GitHub helper"),
            (
                "A bot with a name that is far too long",
                "A bot with a name that is f",
            ),
        ] {
            assert_eq!(name_for_app(name), expected);
        }
    }
}

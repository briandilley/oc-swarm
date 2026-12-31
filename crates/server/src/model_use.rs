//! Passes someone's request on to a shared model, and the answer back. The person never learns
//! where the model server is, or its key.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::body::Bytes;
use reqwest::{Response, StatusCode, header};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::spawn_blocking,
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

use crate::{
    identity::Identity,
    lasting::lost,
    live,
    model_request::{self, Refusal},
    model_server::{At, Protocol},
    models::Models,
    turns::{Asker, InLine, Limits, Most, Place, Spot},
};

/// How often someone who waits hears that. Proxies end connections that stay quiet.
const STILL_WAITING: Duration = Duration::from_secs(15);
/// Someone who takes nothing of an answer for this long loses their place.
const TAKES_NOTHING: Duration = Duration::from_secs(60);
/// A model server that says nothing for this long has a problem. Loading a large model, or reading
/// a long conversation without a graphics card, takes minutes.
const SAYS_NOTHING: Duration = Duration::from_secs(15 * 60);
/// The largest request, with a long conversation and its pictures.
pub const LARGEST: usize = 32 * 1024 * 1024;
const MOST_OF_ONE: usize = 3 * LARGEST;
const MOST_OF_ALL: usize = 8 * LARGEST;
const LONGEST_PROBLEM: usize = 64 * 1024;
pub const NOT_CHOSEN: &str = "No session here uses this shared model any more.";
pub const NOT_RUNNING: &str = "This sandbox isn't running any more.";
const TOO_MANY: &str = "Too many of your requests are waiting for this model already. Wait until \
    some are done.";

/// Who asks a model, and for how long they may.
pub struct By {
    pub person: Uuid,
    pub through: Through,
}

pub enum Through {
    /// With its sign-in.
    Device(Identity, Uuid),
    /// The person's own.
    Sandbox { id: Uuid, host: Uuid },
    /// The person's agent daemon there, for a session that has this model. Older ones don't say
    /// for which.
    Agent {
        id: Uuid,
        host: Uuid,
        session: Option<Uuid>,
    },
}

/// What someone asks a model.
pub struct Request {
    pub protocol: Protocol,
    pub body: Text,
    /// In OpenCode, with whether it's only about its title.
    pub session: Option<String>,
    pub title: bool,
}

/// The text of a request, along with the room that it takes.
pub struct Text {
    pub text: String,
    pub room: Vec<OwnedSemaphorePermit>,
}

impl AsRef<[u8]> for Text {
    fn as_ref(&self) -> &[u8] {
        self.text.as_bytes()
    }
}

/// How much of all requests may be here at once, in bytes, until model servers have them.
#[derive(Clone)]
pub struct Room {
    all: Arc<Semaphore>,
    /// Only for those who have something here.
    people: Arc<Mutex<HashMap<Uuid, Weak<Semaphore>>>>,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            all: Arc::new(Semaphore::new(MOST_OF_ALL)),
            people: Arc::default(),
        }
    }
}

impl Room {
    /// Nothing if there isn't enough right now. Nobody can take all of it.
    pub fn take(&self, person: Uuid, bytes: usize) -> Option<Vec<OwnedSemaphorePermit>> {
        let theirs = {
            let mut people = self.people.lock().expect("nothing panics with this lock");
            people.retain(|_, one| one.strong_count() > 0);
            people
                .get(&person)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| {
                    let theirs = Arc::new(Semaphore::new(MOST_OF_ONE));
                    people.insert(person, Arc::downgrade(&theirs));
                    theirs
                })
        };
        let bytes = u32::try_from(bytes).ok()?;
        let take = |from: Arc<Semaphore>| from.try_acquire_many_owned(bytes).ok();
        Some(vec![take(theirs)?, take(self.all.clone())?])
    }
}

/// An answer, one part after the other.
pub enum Part {
    /// Has no place while the model server works.
    Waiting(InLine),
    /// Comes once, before the first part of the answer itself.
    Start {
        status: u16,
        kind: String,
    },
    Text(Bytes),
    /// Why there is no answer, or no more of it, in the words of its protocol.
    Why(Bytes),
    /// It ends here in the middle, and nobody should take it for a whole one.
    Broken,
    /// This was all of it. Without this, something is missing too.
    End,
}

/// Where the parts of an answer go.
struct Answer {
    to: mpsc::Sender<Part>,
    protocol: Protocol,
    /// Whether it began, and then whether it comes as a stream.
    began: Option<bool>,
    lost: Arc<AtomicBool>,
}

/// Where someone gets the parts of their answer.
pub struct Parts {
    from: mpsc::Receiver<Part>,
    lost: Arc<AtomicBool>,
}

impl Parts {
    pub async fn next(&mut self) -> Option<Part> {
        loop {
            match self.from.recv().await {
                // Once they lost the model, only the reason counts.
                Some(Part::Text(_)) if self.lost.load(Ordering::Acquire) => {}
                part => return part,
            }
        }
    }
}

/// Nobody takes the answer any more.
struct Left;

impl Answer {
    fn new(protocol: Protocol) -> (Self, Parts) {
        let (to, from) = mpsc::channel(1);
        let lost = Arc::new(AtomicBool::new(false));
        let answer = Self {
            to,
            protocol,
            began: None,
            lost: lost.clone(),
        };
        (answer, Parts { from, lost })
    }

    /// Ends it, because they may not use the model any more, or took nothing for too long.
    fn lose(&self) {
        self.lost.store(true, Ordering::Release);
    }

    async fn send(&self, part: Part) -> Result<(), Left> {
        let sent = timeout(TAKES_NOTHING, self.to.send(part)).await;
        sent.map_err(|_| Left)?.map_err(|_| Left)
    }

    async fn start(&mut self, status: u16, kind: &str) -> Result<(), Left> {
        let streams = ["text/event-stream", "application/x-ndjson"];
        let streams = streams.iter().any(|stream| kind.starts_with(stream));
        let kind = kind.to_owned();
        self.send(Part::Start { status, kind }).await?;
        // Only now, because this can end while it waits.
        self.began = Some(streams);
        Ok(())
    }

    /// Waits until the last part is on its way. Until then, access to the model still counts.
    async fn is_taken(&self) -> Result<(), Left> {
        match timeout(TAKES_NOTHING, self.to.reserve()).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(Left),
        }
    }

    /// Says why there is no answer, or no more of it.
    async fn refuse(&mut self, why: &Refusal) -> Result<(), Left> {
        match self.began {
            None => {
                let body = why.body(self.protocol);
                self.start(why.status, "application/json").await?;
                self.send(Part::Why(body.to_string().into())).await
            }
            // Model servers say it like this too when something happens in the middle.
            Some(true) => {
                let text = why.in_the_middle(self.protocol);
                self.send(Part::Why(text.into())).await
            }
            Some(false) => self.send(Part::Broken).await,
        }
    }
}

enum End {
    Left,
    Why(Refusal),
}

impl From<Left> for End {
    fn from(_: Left) -> Self {
        Self::Left
    }
}

impl From<Refusal> for End {
    fn from(why: Refusal) -> Self {
        Self::Why(why)
    }
}

/// What went wrong is in the log, and not for the person.
fn failed(error: impl Into<anyhow::Error>) -> End {
    let error = format!("{:#}", error.into());
    tracing::error!(error, "a request to a shared model failed");
    unknown().into()
}

fn unknown() -> Refusal {
    Refusal::new(
        503,
        "The server can't do that right now. Try again shortly.",
    )
}

fn no_answer() -> Refusal {
    Refusal::new(
        503,
        "The server of this model doesn't answer. Try again, or choose another model.",
    )
}

/// A model that this person may use right now.
#[derive(sqlx::FromRow)]
struct Chosen {
    id: Uuid,
    /// Whose turns and limits count. For a bot, those of its owner.
    whose: Uuid,
    server_id: Uuid,
    model: String,
    #[sqlx(try_from = "String")]
    protocol: Protocol,
    context: i32,
    of_server: i32,
    of_model: Option<i32>,
    at_once: Option<i32>,
    per_minute: Option<i32>,
}

impl Chosen {
    fn most(&self) -> Most {
        let count = |number: i32| usize::try_from(number).unwrap_or(1);
        Most {
            server: count(self.of_server),
            model: self.of_model.map(count),
            person: Limits {
                at_once: self.at_once.map(count),
                per_minute: self.per_minute.map(count),
            },
        }
    }
}

const CHOSEN: &str =
    "SELECT m.id, coalesce(b.owner_id, u.user_id) AS whose, server_id, m.model, protocol, context,
         s.most_requests AS of_server,
         m.most_requests AS of_model, at_once, per_minute
     FROM shared_models m JOIN model_users u ON u.model_id = m.id
         JOIN model_servers s ON s.id = server_id LEFT JOIN bots b ON b.id = u.user_id
         LEFT JOIN model_limits l
             ON l.model_id = m.id AND l.user_id = coalesce(b.owner_id, u.user_id)
     WHERE u.user_id = $1";

impl Models {
    /// Asks a model for someone. The answer ends when nobody takes it any more, or when they may
    /// not use the model any more.
    pub fn ask(&self, by: By, request: Request) -> Parts {
        let (mut answer, parts) = Answer::new(request.protocol);
        let models = self.clone();
        tokio::spawn(async move {
            let left = answer.to.clone();
            let work = async {
                let done = match models.pass(&by, request, &mut answer).await {
                    Ok(()) => Ok(()),
                    Err(End::Why(why)) => answer.refuse(&why).await,
                    Err(End::Left) => Err(Left),
                };
                match done {
                    Ok(()) => {
                        let _ = answer.send(Part::End).await;
                    }
                    Err(Left) => answer.lose(),
                }
            };
            tokio::select! {
                biased;
                () = left.closed() => {}
                () = work => {}
            }
        });
        parts
    }

    async fn pass(&self, by: &By, request: Request, answer: &mut Answer) -> Result<(), End> {
        let Request {
            protocol,
            body,
            session,
            title,
        } = request;
        // A large one takes a moment, in which nobody else should wait.
        let checked = spawn_blocking(move || (model_request::check(protocol, &body.text), body));
        let (checked, body) = checked.await.map_err(failed)?;
        let checked = checked?;
        let model = self
            .chosen(by.person, &checked.model)
            .await
            .map_err(failed)?;
        let model = model.ok_or_else(Refusal::unknown_model)?;
        if model.protocol != protocol {
            let text = format!("This model needs requests to {}.", model.protocol.path());
            return Err(Refusal::new(400, text).into());
        }
        // Before the model could hear of it. Below, this only ends what was allowed.
        if let Through::Agent { id, host, session } = by.through {
            let chosen = self.is_chosen(host, id, session, model.id).await;
            if !chosen.map_err(failed)? {
                return Err(Refusal::new(403, NOT_CHOSEN).into());
            }
        }
        checked.fits(protocol, model.context.unsigned_abs().into())?;
        let body = Text {
            text: checked.with_model(&body.text, &model.model),
            room: body.room,
        };
        // Its title says nothing about how far the agent is.
        let shown = match by.through {
            Through::Agent { session, .. } if !title => session.map(|id| self.live.request(id)),
            _ => None,
        };
        let asker = Asker {
            person: model.whose,
            model: model.id,
            session,
            title,
        };
        let place = self.turns.join(model.server_id, asker, model.most());
        let place = place.ok_or_else(|| Refusal::new(429, TOO_MANY))?;
        let work = async {
            // Without its place at the model, once that is done.
            let done = self.answer(&model, body, place, shown.as_ref(), answer);
            let done = done.await;
            if !matches!(done, Err(End::Left)) {
                answer.is_taken().await?;
            }
            done
        };
        let why = tokio::select! {
            biased;
            why = self.ended(&by.through, model.id) => why,
            why = self.lost(by.person, model.id) => why,
            done = work => return done,
        };
        answer.lose();
        Err(why.into())
    }

    /// People choose a model by its name, and OpenCode by its ID, which stays the same.
    async fn chosen(&self, person: Uuid, model: &str) -> sqlx::Result<Option<Chosen>> {
        let query = format!(
            "{CHOSEN} AND (m.id = $2 OR m.name = $3) ORDER BY m.id = $2 DESC NULLS LAST LIMIT 1"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(person)
            .bind(Uuid::parse_str(model).ok())
            .bind(model)
            .fetch_optional(&self.pool)
            .await
    }

    /// Returns once they can't ask this from there any more, and says why.
    async fn ended(&self, through: &Through, model: Uuid) -> Refusal {
        match through {
            Through::Device(identity, sign_in) => {
                identity.ended(*sign_in).await;
                Refusal::new(403, "You are signed out of the swarm.")
            }
            Through::Sandbox { id, host } => {
                let gone = lost(self.hosts.changes(), || async {
                    let owner = self.owner_in(*host, *id).await?;
                    Ok(owner.is_none().then_some(()))
                });
                match gone.await {
                    Some(()) => Refusal::new(403, NOT_RUNNING),
                    None => unknown(),
                }
            }
            Through::Agent { id, host, session } => {
                let gone = lost(self.hosts.changes(), || async {
                    let chosen = self.is_chosen(*host, *id, *session, model).await?;
                    Ok((!chosen).then_some(()))
                });
                match gone.await {
                    Some(()) => Refusal::new(403, NOT_CHOSEN),
                    None => unknown(),
                }
            }
        }
    }

    /// Whose models a sandbox may use right now. A host can only ask for its own sandboxes.
    pub async fn owner_in(&self, host: Uuid, sandbox: Uuid) -> sqlx::Result<Option<Uuid>> {
        // Its worker may not have heard yet that it has to stop.
        if self.hosts.are_closed().await? {
            return Ok(None);
        }
        sqlx::query_scalar(
            "SELECT owner_id FROM sandboxes s JOIN machines m ON m.id = machine_id
                 JOIN hosts h ON h.id = host_id
             WHERE s.id = $1 AND h.id = $2 AND NOT revoked AND wanted = 'running'
                 AND EXISTS (SELECT 1 FROM runners r
                     WHERE r.machine_id = m.id AND r.user_id = owner_id)
                 -- Otherwise everyone in its channels could use them for anything.
                 AND NOT EXISTS (SELECT 1 FROM users u WHERE u.id = owner_id AND bot)",
        )
        .bind(sandbox)
        .bind(host)
        .fetch_optional(&self.pool)
        .await
    }

    /// Returns once the person may not use a model any more, however that happens. Until then, the
    /// line keeps up with how many requests may run at once.
    async fn lost(&self, person: Uuid, model: Uuid) -> Refusal {
        let query = format!("{CHOSEN} AND m.id = $2");
        let lost = lost(self.hosts.changes(), || async {
            let found: Option<Chosen> = sqlx::query_as(sqlx::AssertSqlSafe(&*query))
                .bind(person)
                .bind(model)
                .fetch_optional(&self.pool)
                .await?;
            let Some(found) = found else {
                return Ok(Some(()));
            };
            let most = found.most();
            self.turns
                .set_most(found.server_id, found.whose, model, most);
            Ok(None)
        });
        match lost.await {
            Some(()) => Refusal::new(
                403,
                "You can't use this shared model any more. Choose another model.",
            ),
            None => unknown(),
        }
    }

    async fn answer(
        &self,
        model: &Chosen,
        body: Text,
        mut place: Place,
        shown: Option<&live::Request>,
        answer: &mut Answer,
    ) -> Result<(), End> {
        let show = |at| {
            if let Some(shown) = shown {
                shown.is_at(at);
            }
        };
        loop {
            match place.spot() {
                Spot::Turn => break show(InLine::default()),
                Spot::Gone => return Err(End::Left),
                Spot::Waiting(at) => {
                    show(at);
                    answer.send(Part::Waiting(at)).await?;
                }
            }
            let _ = timeout(STILL_WAITING, place.changed()).await;
        }
        tokio::select! {
            () = place.overdue() => {
                Err(Refusal::new(503, "Others are waiting, and this title took too long.").into())
            }
            done = self.answer_now(model, body, answer) => done,
        }
    }

    async fn answer_now(&self, model: &Chosen, body: Text, answer: &mut Answer) -> Result<(), End> {
        // It may have moved while this request was waiting.
        let place = self.place_of(model.server_id).await.map_err(failed)?;
        let place = place.ok_or_else(Refusal::unknown_model)?;
        let body = Bytes::from_owner(body);
        let sent = self.servers.pass(&place, model.protocol, body);
        tokio::pin!(sent);
        let since = Instant::now();
        let mut given = loop {
            tokio::select! {
                given = &mut sent => {
                    break given.map_err(failed)?.ok_or_else(no_answer)?;
                }
                () = sleep(STILL_WAITING) => {
                    if since.elapsed() > SAYS_NOTHING {
                        return Err(no_answer().into());
                    }
                    answer.send(Part::Waiting(InLine::default())).await?;
                }
            }
        };
        let status = given.status();
        let kind = given.headers().get(header::CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        let kind = kind.to_owned();
        if !status.is_success() {
            return self.pass_problem(&place, given, &kind, answer).await;
        }
        answer.start(status.as_u16(), &kind).await?;
        loop {
            match timeout(SAYS_NOTHING, given.chunk()).await {
                Ok(Ok(Some(part))) => answer.send(Part::Text(part)).await?,
                Ok(Ok(None)) => return Ok(()),
                Ok(Err(_)) | Err(_) => {
                    let text = "The server of this model stopped in the middle of its answer. \
                        Try again.";
                    return Err(Refusal::new(503, text).into());
                }
            }
        }
    }

    /// Some problems are the person's, such as a prompt that is too long. The others are for
    /// whoever added the model server, who sees them on its page.
    async fn pass_problem(
        &self,
        place: &At,
        given: Response,
        kind: &str,
        answer: &mut Answer,
    ) -> Result<(), End> {
        let status = given.status();
        let theirs = match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => false,
            status => status.is_client_error() || status.is_server_error(),
        };
        if !theirs || !kind.starts_with("application/json") {
            let text = format!(
                "The server of this model can't answer right now (error {}). Tell whoever shares \
                 it, or choose another model.",
                status.as_u16()
            );
            return Err(Refusal::new(503, text).into());
        }
        let text = timeout(TAKES_NOTHING, read_start(given)).await;
        let text = text.map_err(|_| no_answer())?;
        answer.start(status.as_u16(), kind).await?;
        answer.send(Part::Text(place.hide(&text).into())).await?;
        Ok(())
    }
}

/// As far as anyone should read it.
async fn read_start(mut given: Response) -> String {
    let mut text = Vec::new();
    while let Ok(Some(part)) = given.chunk().await {
        text.extend(part);
        if text.len() > LONGEST_PROBLEM {
            text.truncate(LONGEST_PROBLEM);
            break;
        }
    }
    String::from_utf8_lossy(&text).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `pass` calls `lose` for each way to lose a model.
    #[tokio::test]
    async fn an_answer_ends_with_the_reason_once_its_model_is_lost() {
        for lost in [true, false] {
            let (mut answer, mut parts) = Answer::new(Protocol::ChatCompletions);
            let says = async {
                answer.start(200, "text/event-stream").await?;
                answer.send(Part::Text("one".into())).await?;
                // Waits until someone takes it.
                answer.send(Part::Text("two".into())).await?;
                if lost {
                    answer.lose();
                }
                answer.refuse(&Refusal::new(403, NOT_CHOSEN)).await?;
                answer.send(Part::End).await
            };
            let hears = async {
                assert!(matches!(parts.next().await, Some(Part::Start { .. })));
                let first = parts.next().await;
                assert!(matches!(first, Some(Part::Text(text)) if text == "one"));
                sleep(Duration::from_millis(20)).await;
                if !lost {
                    // Such as when the model server stops.
                    let next = parts.next().await;
                    assert!(matches!(next, Some(Part::Text(text)) if text == "two"));
                }
                let Some(Part::Why(why)) = parts.next().await else {
                    panic!("it goes on")
                };
                assert!(String::from_utf8_lossy(&why).contains(NOT_CHOSEN));
                assert!(matches!(parts.next().await, Some(Part::End)));
            };
            let (said, ()) = tokio::join!(says, hears);
            assert!(said.is_ok());
        }
    }

    #[tokio::test]
    async fn the_last_part_counts_until_someone_takes_it() {
        let (mut answer, mut parts) = Answer::new(Protocol::ChatCompletions);
        let start = answer.start(200, "text/event-stream").await;
        assert!(start.is_ok());
        let soon = Duration::from_millis(50);
        assert!(timeout(soon, answer.is_taken()).await.is_err());
        assert!(matches!(parts.next().await, Some(Part::Start { .. })));
        let taken = timeout(soon, answer.is_taken()).await;
        assert!(matches!(taken, Ok(Ok(()))));
        // Whoever comes back too late hears that it broke off.
        assert!(answer.send(Part::Text("late".into())).await.is_ok());
        answer.lose();
        drop(answer);
        assert!(parts.next().await.is_none());
    }

    #[test]
    fn nobody_takes_all_of_the_room() {
        let room = Room::default();
        let person = Uuid::from_u128;
        let first: Vec<_> = (0..3).map(|_| room.take(person(1), LARGEST)).collect();
        assert!(first.iter().all(Option::is_some));
        assert!(room.take(person(1), 1).is_none());
        let second: Vec<_> = (0..3).map(|_| room.take(person(2), LARGEST)).collect();
        let third: Vec<_> = (0..3).map(|_| room.take(person(3), LARGEST)).collect();
        assert_eq!(third.iter().flatten().count(), 2);
        drop(first);
        assert!(room.take(person(1), LARGEST).is_some());
        drop((second, third));
        assert_eq!(room.all.available_permits(), MOST_OF_ALL);
    }
}

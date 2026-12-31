//! Where programs in sandboxes use shared models, with the plain protocol of each. For the bot in Slack,
//! `git` uses the same address. They need no
//! key: the worker says which sandbox asks, and its owner's models are the ones that count.

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, any, get, post},
};
use futures_util::StreamExt;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use serde_json::{Value, json};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use swarm_protocol::streams::Stream;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    task::JoinSet,
    time::{Sleep, sleep},
};
use url::Url;
use uuid::Uuid;

use super::{
    Problem, clones,
    model_requests::{body, receive},
};
use crate::{
    git::GitConnections,
    model_request::Refusal,
    model_server::{MARK, Protocol},
    model_use::{self, By, NOT_RUNNING, Part, Parts, Through},
    models::{Models, UsableModel},
    sandboxes::Sandboxes,
    slack::SlackBot,
};

/// How long a program may take to say what it wants.
const SAYS_NOTHING: Duration = Duration::from_secs(30);
/// How long nothing of an answer may move on its way to a program. Even a slow one takes more than what waits
/// in between, and one that takes nothing shouldn't keep its place.
const TAKES_NOTHING: Duration = Duration::from_secs(5 * 60);
/// How often the database hears that a model works for a sandbox, so that it stays awake.
const NOTE_EVERY: Duration = Duration::from_secs(10);
const PATHS: &str = "There are only shared models at this address, with requests to \
    /v1/chat/completions, /v1/messages, /v1/responses and /api/chat. The lists are at /v1/models \
    and /api/tags.";
const OTHER_SITE: &str = "This request came from a web page of another site.";
const OTHER_NAME: &str =
    "Shared models have no other name in here than localhost, 127.0.0.1 or [::1].";

#[derive(Clone)]
pub struct From {
    pub models: Models,
    pub sandboxes: Sandboxes,
    pub slack: SlackBot,
    pub sandbox: Uuid,
    pub host: Uuid,
}

/// Answers one request that a program in a sandbox sent through its worker.
pub async fn serve(from: From, connections: GitConnections, stream: Stream, says_what_moves: bool) {
    let sandbox = from.sandbox;
    let lists = Router::new()
        .route("/v1/models", get(list))
        .route("/api/tags", get(list_for_ollama))
        .route("/git/{owner}/{name}/{*action}", any(git));
    let router = Protocol::ALL.into_iter().fold(lists, |router, protocol| {
        router.route(protocol.path(), asks(protocol))
    });
    let nothing = async || refusal(&Refusal::new(404, PATHS), Protocol::Messages);
    let router = router
        .fallback(nothing)
        .method_not_allowed_fallback(nothing)
        .with_state(from)
        .merge(clones::router(connections, sandbox))
        .layer(middleware::from_fn(guard));
    answer_one(router, stream, says_what_moves).await;
}

/// Answers a single request that came through a worker. Older ones don't say often enough what moves, so there a
/// slow program would look like one that takes nothing.
pub async fn answer_one(router: Router, stream: Stream, says_what_moves: bool) {
    answer_within(router, stream, says_what_moves.then_some(TAKES_NOTHING)).await;
}

async fn answer_within(router: Router, stream: Stream, longest: Option<Duration>) {
    let stream = Moving {
        inner: stream,
        longest,
        stuck: None,
    };
    // Only one, so that each is checked anew and nothing stays open afterwards. This also ends once
    // the program or the sandbox is gone, and the request to the model with it.
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(SAYS_NOTHING)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
        .await;
}

/// Fails once nothing that is written has moved for too long.
struct Moving<T> {
    inner: T,
    longest: Option<Duration>,
    /// Since the last byte that moved.
    stuck: Option<Pin<Box<Sleep>>>,
}

impl<T: AsyncRead + Unpin> AsyncRead for Moving<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buffer)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Moving<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.inner).poll_write(cx, bytes);
        if written.is_ready() {
            self.stuck = None;
        } else if let Some(longest) = self.longest {
            let stuck = self.stuck.get_or_insert_with(|| Box::pin(sleep(longest)));
            if stuck.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A browser in the sandbox may show pages of anyone, and they could ask here too.
async fn guard(request: Request, next: Next) -> Response {
    if request.headers().contains_key(MARK) {
        return Problem::IS_THE_SWARM.into_response();
    }
    match from_elsewhere(request.headers()) {
        Some(why) => refusal(&Refusal::new(403, why), Protocol::Messages),
        None => next.run(request).await,
    }
}

/// Why this comes from a web page, if so.
fn from_elsewhere(headers: &HeaderMap) -> Option<&'static str> {
    let is_here = |host: &str| {
        let names = ["localhost", "127.0.0.1", "[::1]"];
        names.iter().any(|name| name.eq_ignore_ascii_case(host))
    };
    let from_here = |origin: &str| Some(is_here(Url::parse(origin).ok()?.host_str()?));
    let to_here = |host: &str| Some(is_here(host.parse::<Authority>().ok()?.host()));
    let all = |name, is: &dyn Fn(&str) -> Option<bool>| {
        let mut all = headers.get_all(name).iter();
        all.all(|value| value.to_str().ok().and_then(is) == Some(true))
    };
    if !all(header::ORIGIN, &from_here) {
        return Some(OTHER_SITE);
    }
    // A site can also give its own name this address. For the browser, its page then asks its own
    // site, and only this header still has the name.
    (!all(header::HOST, &to_here)).then_some(OTHER_NAME)
}

/// For repositories that a thread in Slack has opened.
async fn git(
    State(from): State<From>,
    Path((owner, name, action)): Path<(String, String, String)>,
    request: Request,
) -> Response {
    let repository = format!("{owner}/{name}");
    let answer = from
        .slack
        .answer_git(from.host, from.sandbox, &repository, &action, request);
    answer.await
}

fn asks(protocol: Protocol) -> MethodRouter<From> {
    post(move |State(from): State<From>, request| async move {
        let answer = from.ask(protocol, request).await;
        answer.unwrap_or_else(|why| refusal(&why, protocol))
    })
}

impl From {
    async fn owner(&self) -> Result<Uuid, Refusal> {
        let owner = self.models.owner_in(self.host, self.sandbox).await;
        let owner = owner.map_err(|error| told(&error.into()))?;
        owner.ok_or_else(|| Refusal::new(403, NOT_RUNNING))
    }

    async fn usable(&self) -> Result<Vec<UsableModel>, Refusal> {
        let usable = self.models.usable(self.owner().await?).await;
        usable.map_err(|error| told(&error.into()))
    }

    async fn ask(&self, protocol: Protocol, request: Request) -> Result<Response, Refusal> {
        let person = self.owner().await?;
        let body = receive(&self.models, person, request).await;
        let request = model_use::Request {
            protocol,
            body: body.map_err(|problem| told(&problem))?,
            // Only OpenCode has these, and a program here could say anything.
            session: None,
            title: false,
        };
        let through = Through::Sandbox {
            id: self.sandbox,
            host: self.host,
        };
        let answer = self.models.ask(By { person, through }, request);
        Ok(self.plain(answer).await)
    }

    /// As the model server gave it. Programs expect nothing before that, so they just wait.
    async fn plain(&self, mut from: Parts) -> Response {
        let mut using = None;
        let (status, kind) = loop {
            match from.next().await {
                Some(Part::Waiting(_)) => {
                    using.get_or_insert_with(|| self.uses());
                }
                Some(Part::Start { status, kind }) => break (status, kind),
                _ => return Body::empty().into_response(),
            }
        };
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
        // A program that asks again and again for what it can't have doesn't use anything.
        if status.is_success() {
            using.get_or_insert_with(|| self.uses());
        }
        let parts = body(from).into_data_stream().inspect(move |_| {
            // Goes on until the whole answer is there or nobody takes it any more.
            let _ = &using;
        });
        let body = Body::from_stream(parts);
        (status, [(header::CONTENT_TYPE, kind)], body).into_response()
    }

    /// Counts as use of the sandbox until this is dropped.
    fn uses(&self) -> JoinSet<()> {
        let (sandboxes, sandbox) = (self.sandboxes.clone(), self.sandbox);
        let mut using = JoinSet::new();
        using.spawn(async move {
            loop {
                if let Err(error) = sandboxes.note_use(sandbox).await {
                    tracing::warn!(%error, "can't note that a sandbox uses a shared model");
                }
                sleep(NOTE_EVERY).await;
            }
        });
        using
    }
}

pub fn told(problem: &Problem) -> Refusal {
    Refusal::new(problem.status().as_u16(), problem.text())
}

pub fn refusal(why: &Refusal, protocol: Protocol) -> Response {
    let status = StatusCode::from_u16(why.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
    (status, Json(why.body(protocol))).into_response()
}

/// Programs that ask for this list speak one of the protocols from OpenAI or Anthropic. This has
/// what both expect.
async fn list(State(from): State<From>) -> Response {
    lists(from, |all| {
        let model = |one: &UsableModel| {
            json!({
                "id": one.name, "object": "model", "type": "model", "display_name": one.name,
                "created": 0, "created_at": "1970-01-01T00:00:00Z", "owned_by": "swarm",
                "max_model_len": one.context,
            })
        };
        let all = all.iter().filter(|one| one.protocol != Protocol::Ollama);
        let all: Vec<_> = all.map(model).collect();
        json!({ "object": "list", "data": all, "has_more": false })
    })
    .await
}

async fn list_for_ollama(State(from): State<From>) -> Response {
    lists(from, |all| {
        let model = |one: &UsableModel| {
            json!({
                "name": one.name, "model": one.name, "modified_at": "1970-01-01T00:00:00Z",
                "size": 0, "digest": "", "details": { "context_length": one.context },
            })
        };
        let all = all.iter().filter(|one| one.protocol == Protocol::Ollama);
        json!({ "models": all.map(model).collect::<Vec<_>>() })
    })
    .await
}

async fn lists(from: From, show: impl Fn(&[UsableModel]) -> Value) -> Response {
    match from.usable().await {
        Ok(all) => Json(show(&all)).into_response(),
        Err(why) => refusal(&why, Protocol::Messages),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };

    use axum::body::Bytes;
    use futures_util::stream;
    use swarm_protocol::streams::{End, Rests, connect, pass_answer_of, refuse};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex, split},
        sync::mpsc,
        time::{Instant, sleep_until, timeout},
    };

    use super::*;

    const PIECE: usize = 64 * 1024;

    /// Two ends that hear of each other a little later, as over a network. Otherwise windows don't grow.
    fn far_apart(work: &mut JoinSet<()>) -> (DuplexStream, DuplexStream) {
        let ((near, one), (other, far)) = (duplex(PIECE), duplex(PIECE));
        let ((one_from, one_to), (other_from, other_to)) = (split(one), split(other));
        for (mut from, mut to) in [(one_from, other_to), (other_from, one_to)] {
            let (sender, mut on_the_way) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
            work.spawn(async move {
                let mut bytes = vec![0; PIECE];
                while let Ok(count @ 1..) = from.read(&mut bytes).await {
                    let arrives = Instant::now() + Duration::from_millis(20);
                    let _ = sender.send((arrives, bytes[..count].to_vec()));
                }
            });
            work.spawn(async move {
                while let Some((arrives, bytes)) = on_the_way.recv().await {
                    sleep_until(arrives).await;
                    if to.write_all(&bytes).await.is_err() {
                        return;
                    }
                }
            });
        }
        (near, far)
    }

    /// An answer with so many pieces, and how many the server has handed out so far.
    async fn asks(
        work: &mut JoinSet<()>,
        pieces: usize,
        longest: Duration,
    ) -> (Stream, Arc<AtomicUsize>, mpsc::Receiver<()>) {
        let given = Arc::<AtomicUsize>::default();
        let count = given.clone();
        let long = get(move || async move {
            let all = stream::iter(0..pieces).map(move |_| {
                count.fetch_add(1, Relaxed);
                Ok::<_, io::Error>(Bytes::from(vec![b'.'; PIECE]))
            });
            Body::from_stream(all)
        });
        let router = Router::new().route("/long", long);
        let (server, worker) = far_apart(work);
        let (ended, end) = mpsc::channel(1);
        let answer = move |stream| {
            let (router, ended) = (router.clone(), ended.clone());
            async move {
                answer_within(router, stream, Some(longest)).await;
                let _ = ended.send(()).await;
            }
        };
        work.spawn(connect(server, End::Near(0, 1), answer).1);
        let (opener, connection) = connect(worker, End::Far(0, 1), refuse);
        work.spawn(connection);
        let mut stream = opener.open().await.unwrap();
        let request = b"GET /long HTTP/1.1\r\nHost: localhost\r\n\r\n";
        stream.write_all(request).await.unwrap();
        stream.flush().await.unwrap();
        (stream, given, end)
    }

    #[tokio::test]
    async fn a_program_that_takes_nothing_loses_its_answer() {
        let mut work = JoinSet::new();
        let (mut stream, _, mut end) = asks(&mut work, 1000, Duration::from_secs(1)).await;
        stream.read_u8().await.unwrap();
        let ended = timeout(Duration::from_secs(5), end.recv()).await;
        assert_eq!(ended, Ok(Some(())));
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest).await;
        assert!(!rest.ends_with(b"\r\n0\r\n\r\n"), "it looks complete");
    }

    /// Takes longer than others, because our streams only say every ten seconds how little was taken.
    #[tokio::test]
    async fn a_slow_program_gets_all_of_a_long_answer() {
        let (mut work, pieces) = (JoinSet::new(), 1000);
        let longest = Duration::from_secs(15);
        let (mut stream, given, _end) = asks(&mut work, pieces, longest).await;
        let mut taken = vec![0; 500 * PIECE];
        stream.read_exact(&mut taken).await.unwrap();
        // First until everything in between is full.
        sleep(Duration::from_secs(1)).await;
        let waits = given.load(Relaxed) * PIECE - taken.len();
        assert!(waits > 2_000_000, "its window hasn't grown: {waits}");
        for _ in 0..20 {
            sleep(Duration::from_secs(2)).await;
            let mut little = [0; 1000];
            stream.read_exact(&mut little).await.unwrap();
            taken.extend(little);
        }
        assert!(given.load(Relaxed) < pieces, "nothing waited any more");
        stream.read_to_end(&mut taken).await.unwrap();
        assert!(taken.ends_with(b"\r\n0\r\n\r\n"));
        let dots = taken.iter().filter(|&&one| one == b'.').count();
        assert_eq!(dots, pieces * PIECE + "HTTP/1.1".matches('.').count());
    }

    /// Git stops in the middle of a clone, and goes on once the server has given up. That may never look like the
    /// whole repository.
    #[tokio::test]
    async fn a_clone_that_takes_nothing_fails_in_git() {
        let folder = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut command = std::process::Command::new("git");
            command
                .args(["-c", "user.name=Alex", "-c", "user.email=alex@swarm.test"])
                .args(args)
                .current_dir(folder.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("LC_ALL", "C");
            command
        };
        let size = 64 * 1024 * 1024;
        // Nothing that could be packed smaller.
        let mut random = std::fs::File::open("/dev/urandom").unwrap();
        let mut large = vec![0; size];
        std::io::Read::read_exact(&mut random, &mut large).unwrap();
        for args in [
            &["init", "-q", "shop"][..],
            &["-C", "shop", "add", "."],
            &["-C", "shop", "commit", "-q", "-m", "Large"],
        ] {
            assert!(git(args).status().unwrap().success(), "{args:?}");
            std::fs::write(folder.path().join("shop/large"), &large).unwrap();
        }

        for stops in [false, true] {
            let (reached, mut middle) = mpsc::channel::<()>(1);
            let ask = ["upload-pack", "--stateless-rpc", "--advertise-refs", "shop"];
            let refs = git(&ask).output().unwrap().stdout;
            let list = get(move || async move {
                let kind = "application/x-git-upload-pack-advertisement";
                let first = b"001e# service=git-upload-pack\n0000".to_vec();
                ([(header::CONTENT_TYPE, kind)], [first, refs].concat())
            });
            let at = folder.path().join("shop");
            let files = post(move |ask: Bytes| async move {
                let mut pack = std::process::Command::new("git");
                pack.args(["upload-pack", "--stateless-rpc"]).arg(at);
                pack.stdin(std::process::Stdio::piped());
                let mut pack = pack.stdout(std::process::Stdio::piped()).spawn().unwrap();
                io::Write::write_all(&mut pack.stdin.take().unwrap(), &ask).unwrap();
                let pack = Bytes::from(pack.wait_with_output().unwrap().stdout);
                assert!(pack.len() > size);
                let parts = stream::unfold((pack, reached, 0), async |(mut pack, reached, n)| {
                    if pack.is_empty() {
                        return None;
                    }
                    if n == 80 {
                        let _ = reached.send(()).await;
                        sleep(Duration::from_secs(1)).await;
                    }
                    let part = pack.split_to(PIECE.min(pack.len()));
                    Some((Ok::<_, io::Error>(part), (pack, reached, n + 1)))
                });
                let kind = "application/x-git-upload-pack-result";
                ([(header::CONTENT_TYPE, kind)], Body::from_stream(parts))
            });
            let router = Router::new()
                .route("/shop/info/refs", list)
                .route("/shop/git-upload-pack", files);

            let mut work = JoinSet::new();
            let (server, worker) = duplex(PIECE);
            let (ended, mut end) = mpsc::unbounded_channel();
            let answer = move |stream| {
                let (router, ended) = (router.clone(), ended.clone());
                async move {
                    answer_within(router, stream, Some(Duration::from_secs(2))).await;
                    let _ = ended.send(());
                }
            };
            work.spawn(connect(server, End::Near(0, 4), answer).1);
            let (opener, connection) = connect(worker, End::Far(0, 4), refuse);
            work.spawn(connection);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}/shop", listener.local_addr().unwrap());
            let rests = Arc::new(Rests::new(16));
            work.spawn(async move {
                let mut passing = JoinSet::new();
                while let Ok((program, _)) = listener.accept().await {
                    let (stream, rests) = (opener.open().await.unwrap(), rests.clone());
                    passing.spawn(async move { pass_answer_of(program, stream, &rests).await });
                }
            });

            let to = format!("copy-{stops}");
            let mut clone = git(&["-c", "protocol.version=0", "clone", "-q", &address, &to]);
            std::os::unix::process::CommandExt::process_group(&mut clone, 0);
            let clone = clone.stderr(std::process::Stdio::piped()).spawn().unwrap();
            let group = format!("-{}", clone.id());
            let all = |signal: &str| {
                let mut kill = std::process::Command::new("kill");
                let done = kill.args([signal, "--", &group]).status().unwrap();
                assert!(done.success());
            };
            middle.recv().await.unwrap();
            // The list of branches.
            end.recv().await.unwrap();
            if stops {
                all("-STOP");
                let ended = timeout(Duration::from_secs(20), end.recv()).await;
                all("-CONT");
                assert_eq!(ended, Ok(Some(())));
            }
            let clone = tokio::task::spawn_blocking(|| clone.wait_with_output().unwrap());
            let clone = clone.await.unwrap();
            let said = String::from_utf8_lossy(&clone.stderr);
            assert_eq!(clone.status.success(), !stops, "{said}");
            assert_eq!(folder.path().join(&to).exists(), !stops);
            assert_eq!(said.contains("fatal: "), stops, "{said}");
            if !stops {
                let copied = std::fs::read(folder.path().join(&to).join("large")).unwrap();
                assert!(copied == large);
            }
        }
    }
}

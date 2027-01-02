//! Whose name is in commits, for sandboxes that take their time. Their helper is ours here and keeps
//! its files in memory. So a test can hold up whatever it wants, and the clock only moves on once
//! nothing else is left to do.

mod support;

use std::{
    collections::{BTreeMap, HashMap},
    future::pending,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use support::{no_agents, spec};
use swarm_protocol::{
    GIT_AUTHOR, SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, End, Stream},
    v1::{
        Author, Done, FilePart, FolderAuthor, HelperReply, HelperRequest, Machine, Network,
        NetworkKind, Sandbox, Sandboxes, helper_reply, helper_request::Body, sandbox::Wanted,
    },
};
use swarm_worker::{
    backend::{About, Activity, Backend, Condition, Failure, Folders, Found, Io, Readiness, Spec},
    keeper::Keeper,
    network,
};
use tokio::{
    runtime::Handle,
    sync::{oneshot, watch},
    task::JoinSet,
    time::sleep,
};

/// Long enough for everything that doesn't wait for the next regular look.
const SOON: Duration = Duration::from_secs(1);
/// More than one of those looks.
const LATER: Duration = Duration::from_secs(12);

/// What happens to a request once its test lets it go on.
type Ends = Result<(), &'static str>;

/// One sandbox.
#[derive(Default)]
struct Inside {
    files: Mutex<BTreeMap<String, String>>,
    /// The paths of all requests so far.
    asked: Mutex<Vec<String>>,
    /// Holds up the request with this number, counted from now on.
    held: Mutex<Option<(usize, oneshot::Receiver<Ends>)>>,
    /// Then it never answers any.
    silent: AtomicBool,
    /// Then nobody even gets a connection.
    unreachable: AtomicBool,
    helper: Mutex<JoinSet<()>>,
}

impl Inside {
    fn hold(&self, number: usize) -> oneshot::Sender<Ends> {
        let (release, held) = oneshot::channel();
        *self.held.lock().unwrap() = Some((number, held));
        release
    }

    fn is_holding(&self) -> bool {
        self.held.lock().unwrap().is_none()
    }

    /// Whether this request is the one.
    fn held(&self) -> Option<oneshot::Receiver<Ends>> {
        let mut held = self.held.lock().unwrap();
        let (number, _) = held.as_mut()?;
        if let Some(left) = number.checked_sub(1) {
            *number = left;
            return None;
        }
        held.take().map(|(_, held)| held)
    }

    async fn answer(self: Arc<Self>, mut stream: Stream) {
        let request: HelperRequest = streams::read(&mut stream).await.unwrap();
        let (path, contents) = match request.body {
            Some(Body::WriteFile(file)) => {
                let mut contents = Vec::new();
                loop {
                    let part: FilePart = streams::read(&mut stream).await.unwrap();
                    contents.extend(part.contents);
                    if part.last {
                        break;
                    }
                }
                (file.path, Some(String::from_utf8(contents).unwrap()))
            }
            Some(Body::Remove(remove)) => (remove.path, None),
            _ => unreachable!("nobody asks for anything else here"),
        };
        self.asked.lock().unwrap().push(path.clone());
        if self.silent.load(Ordering::Relaxed) {
            return pending().await;
        }
        let ends = match self.held() {
            Some(held) => held.await.unwrap(),
            None => Ok(()),
        };
        let body = match ends {
            Ok(()) => {
                let mut files = self.files.lock().unwrap();
                match contents {
                    Some(contents) => files.insert(path, contents),
                    None => files.remove(&path),
                };
                helper_reply::Body::Done(Done {})
            }
            Err(problem) => helper_reply::Body::Problem(problem.into()),
        };
        let reply = HelperReply { body: Some(body) };
        // Fails if nobody waits for it any more.
        let _ = streams::write(&mut stream, &reply).await;
    }

    /// The names that Git finds, for each folder. The usual one has no folder.
    fn names(&self) -> Names {
        let files = self.files.lock().unwrap();
        let name = |path: &str| {
            let mut lines = files[path].lines();
            lines.find_map(|line| {
                let name = line.strip_prefix("\tname = \"")?;
                Some(name.strip_suffix('"')?.to_owned())
            })
        };
        let all = format!("/home/agent/{GIT_AUTHOR}");
        let Some(settings) = files.get(&all) else {
            return Names::new();
        };
        let mut names: Names = name(&all)
            .map(|name| (String::new(), name))
            .into_iter()
            .collect();
        let mut folder = None;
        for line in settings.lines() {
            if let Some(rest) = line.strip_prefix("[includeIf \"gitdir:/workspace/") {
                folder = rest.strip_suffix("/\"]");
            }
            if let Some(path) = line.strip_prefix("\tpath = ") {
                names.insert(folder.take().unwrap().into(), name(path).unwrap());
            }
        }
        names
    }

    /// Exactly these, and no file that is left from others.
    fn has(&self, expected: &Names, about: &str) {
        assert_eq!(self.names(), *expected, "{about}");
        let folders = expected.keys().filter(|folder| !folder.is_empty());
        let most = folders.count() + usize::from(!expected.is_empty());
        let files = self.files.lock().unwrap();
        assert_eq!(files.len(), most, "{about}: {files:?}");
    }
}

/// For each folder. The usual one has no folder.
type Names = BTreeMap<String, String>;

fn names(all: &[(&str, &str)]) -> Names {
    let all = all.iter();
    all.map(|&(folder, name)| (folder.into(), name.into()))
        .collect()
}

#[derive(Default)]
struct Computer {
    found: Mutex<HashMap<String, Found>>,
    inside: HashMap<String, Arc<Inside>>,
}

impl Computer {
    fn set(&self, id: &str, condition: Condition) {
        let mut all = self.found.lock().unwrap();
        all.get_mut(id).unwrap().condition = condition;
    }
}

#[async_trait]
impl Backend for Computer {
    fn about(&self) -> About {
        About {
            label: "In memory",
            systems: &["linux"],
            containers: false,
            agents: None,
            least_memory_mb: 0,
            networks: &[NetworkKind::Proxy],
        }
    }

    async fn readiness(&self) -> Readiness {
        Readiness::default()
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        Ok(self.found.lock().unwrap().values().cloned().collect())
    }

    async fn create(&self, spec: &Spec) -> Result<(), Failure> {
        let found = Found {
            root: false,
            no_root: None,
            earlier_setup: false,
            id: spec.id.clone(),
            owner: spec.owner.clone(),
            machine: spec.machine.clone(),
            condition: Condition::Running,
            network: spec.network,
            problem: None,
        };
        self.found.lock().unwrap().insert(spec.id.clone(), found);
        Ok(())
    }

    async fn start(&self, id: &str, _: NetworkKind) -> Result<(), Failure> {
        self.set(id, Condition::Running);
        Ok(())
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        self.set(id, Condition::Stopped);
        self.inside[id].helper.lock().unwrap().abort_all();
        Ok(())
    }

    async fn delete(&self, _: &str) -> Result<(), Failure> {
        unreachable!()
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        let inside = self.inside[id].clone();
        if inside.unreachable.load(Ordering::Relaxed) {
            return pending().await;
        }
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let end = End::Far(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let answers = inside.clone();
        let (_, serving) = streams::connect(ours, end, move |one| answers.clone().answer(one));
        inside.helper.lock().unwrap().spawn(serving);
        Ok(Box::new(theirs))
    }

    fn folders(&self, _: &str) -> Folders {
        Folders {
            workspace: "/workspace".into(),
            home: "/home/agent".into(),
            programs: "/.swarm".into(),
        }
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        Ok(HashMap::new())
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        Ok(HashMap::new())
    }
}

/// A host with some sandboxes.
struct Host {
    keeper: Keeper,
    _lock: watch::Sender<bool>,
    sandboxes: Vec<(Spec, Arc<Inside>)>,
}

impl Host {
    fn new(sandboxes: usize) -> Self {
        let sandboxes: Vec<_> = (0..sandboxes)
            .map(|_| (spec("any"), Arc::<Inside>::default()))
            .collect();
        let inside = sandboxes.iter();
        let computer = Computer {
            inside: inside
                .map(|(spec, inside)| (spec.id.clone(), inside.clone()))
                .collect(),
            ..Default::default()
        };
        let backends = HashMap::from([("memory", Arc::new(computer) as Arc<dyn Backend>)]);
        let (lock, unlocked) = watch::channel(false);
        let keeper = Keeper::start(backends, network::Network::new(100), unlocked, no_agents());
        Self {
            keeper,
            _lock: lock,
            sandboxes,
        }
    }

    /// With these names in all of them.
    fn want(&self, wanted: Wanted, names: &Names) {
        let author = |name: &String| Author {
            name: name.clone(),
            email: "alex@swarm.test".into(),
        };
        let folders = names.iter().filter(|(folder, _)| !folder.is_empty());
        let folders = folders.map(|(folder, name)| FolderAuthor {
            folder: folder.clone(),
            author: Some(author(name)),
        });
        let folders: Vec<_> = folders.collect();
        let describe = |(spec, _): &(Spec, Arc<Inside>)| Sandbox {
            id: spec.id.clone(),
            owner_id: spec.owner.clone(),
            machine_id: spec.machine.clone(),
            wanted: wanted.into(),
            backend: "memory".into(),
            image: spec.image.clone(),
            cpu_millis: spec.cpu_millis,
            memory_mb: spec.memory_mb,
            author: names.get("").map(author),
            folder_authors: folders.clone(),
            ..Default::default()
        };
        self.keeper.want(Sandboxes {
            sandboxes: self.sandboxes.iter().map(describe).collect(),
            machines: vec![Machine {
                id: self.sandboxes[0].0.machine.clone(),
                network: Some(Network {
                    kind: NetworkKind::Proxy.into(),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        });
    }
}

fn different_ones() -> [Names; 6] {
    [
        names(&[]),
        names(&[("", "Alex")]),
        names(&[("", "Riley")]),
        names(&[("", "Alex"), ("one", "Work"), ("two", "Play")]),
        names(&[("", "Alex"), ("one", "Play")]),
        names(&[("two", "Work")]),
    ]
}

/// Whatever is slow about the older ones, and however many requests they take.
#[tokio::test(start_paused = true)]
async fn slow_names_never_replace_newer_ones() {
    let mut times = 0;
    for older in &different_ones() {
        for newer in different_ones().iter().filter(|newer| *newer != older) {
            for number in 0.. {
                let host = Host::new(1);
                let inside = &host.sandboxes[0].1;
                let release = inside.hold(number);
                host.want(Wanted::Running, older);
                sleep(SOON).await;
                if !inside.is_holding() {
                    inside.has(older, "nothing was slow");
                    break;
                }
                host.want(Wanted::Running, newer);
                sleep(SOON).await;
                release.send(Ok(())).unwrap();
                let about = format!("{older:?} with a slow request {number}, then {newer:?}");
                // Without waiting for the next look.
                sleep(SOON).await;
                inside.has(newer, &about);
                sleep(LATER).await;
                inside.has(newer, &about);
                times += 1;
            }
        }
    }
    assert!(times > 30, "{times}");
}

#[tokio::test(start_paused = true)]
async fn names_that_cant_be_saved_are_tried_again_and_leave_nothing_behind() {
    const FULL: Ends = Err("The disk is full.");
    let many = names(&[
        ("", "Alex"),
        ("one", "Work"),
        ("two", "Play"),
        ("three", "Home"),
    ]);
    for number in 0..4 {
        // Nobody wants others meanwhile.
        let host = Host::new(1);
        let inside = &host.sandboxes[0].1;
        inside.hold(number).send(FULL).unwrap();
        host.want(Wanted::Running, &many);
        sleep(SOON).await;
        assert_ne!(inside.names(), many);
        // It doesn't try again and again.
        assert_eq!(inside.asked.lock().unwrap().len(), number + 1);
        sleep(LATER).await;
        inside.has(&many, "tried again");

        // Somebody wants others before that fails, or after it.
        for (at, is_late) in (0..6).flat_map(|at| [(at, false), (at, true)]) {
            let newer = &different_ones()[at];
            let host = Host::new(1);
            let inside = &host.sandboxes[0].1;
            let release = inside.hold(number);
            host.want(Wanted::Running, &many);
            sleep(SOON).await;
            if is_late {
                release.send(FULL).unwrap();
                sleep(SOON).await;
                host.want(Wanted::Running, newer);
            } else {
                host.want(Wanted::Running, newer);
                sleep(SOON).await;
                release.send(FULL).unwrap();
            }
            sleep(SOON).await;
            let about = format!("after a failed request {number}, is late: {is_late}");
            inside.has(newer, &about);
        }
    }
}

/// A hostile sandbox can do the same on purpose.
#[tokio::test(start_paused = true)]
async fn a_sandbox_that_never_answers_only_waits_for_itself() {
    let named = |number: usize| names(&[("", &format!("Alex {number}"))]);
    for connects in [true, false] {
        let host = Host::new(2);
        let (stuck, other) = (&host.sandboxes[0].1, &host.sandboxes[1].1);
        stuck.silent.store(connects, Ordering::Relaxed);
        stuck.unreachable.store(!connects, Ordering::Relaxed);
        host.want(Wanted::Running, &named(0));
        sleep(SOON).await;
        other.has(&named(0), "the other one");

        let before = Handle::current().metrics().num_alive_tasks();
        for number in 1..=20 {
            host.want(Wanted::Running, &named(number));
            sleep(Duration::from_millis(10)).await;
            other.has(&named(number), "the other one");
        }
        let after = Handle::current().metrics().num_alive_tasks();
        assert_eq!(after, before, "tasks, connects: {connects}");
        let asked = stuck.asked.lock().unwrap().len();
        assert_eq!(asked, usize::from(connects));

        // It answers again with its next connection.
        stuck.silent.store(false, Ordering::Relaxed);
        stuck.unreachable.store(false, Ordering::Relaxed);
        stuck.helper.lock().unwrap().abort_all();
        sleep(Duration::from_secs(20) + LATER).await;
        stuck.has(&named(20), "it answers again");

        // Or once it has stopped and started.
        stuck.silent.store(true, Ordering::Relaxed);
        host.want(Wanted::Running, &named(21));
        sleep(SOON).await;
        stuck.has(&named(20), "silent again");
        host.want(Wanted::Stopped, &named(21));
        sleep(SOON).await;
        stuck.silent.store(false, Ordering::Relaxed);
        host.want(Wanted::Running, &named(21));
        sleep(SOON).await;
        stuck.has(&named(21), "started again");
    }
}

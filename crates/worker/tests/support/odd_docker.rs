//! Stands between a worker and the real Docker, and can keep an answer back.

use std::{
    future::pending,
    sync::{Arc, Mutex},
};

use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinSet,
};

/// Between a worker and Docker.
pub struct OddDocker {
    folder: TempDir,
    rule: Arc<Mutex<Rule>>,
    _work: JoinSet<()>,
}

/// What happens with a request, by its first line.
pub type Rule = Box<dyn FnMut(&str) -> Then + Send>;

pub enum Then {
    PassOn,
    NeverAnswer,
    Refuse,
}

impl OddDocker {
    /// Passes everything on at first.
    pub fn new() -> Self {
        let folder = TempDir::new().unwrap();
        let server = UnixListener::bind(folder.path().join("docker")).unwrap();
        let rule: Arc<Mutex<Rule>> = Arc::new(Mutex::new(Box::new(|_| Then::PassOn)));
        let current = rule.clone();
        let mut work = JoinSet::new();
        work.spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (worker, _) = server.accept().await.unwrap();
                connections.spawn(Self::pass_on(worker, current.clone()));
            }
        });
        Self {
            folder,
            rule,
            _work: work,
        }
    }

    async fn pass_on(mut worker: UnixStream, rule: Arc<Mutex<Rule>>) {
        // What Docker says if it couldn't kill a container within ten seconds.
        let problem = r#"{"message":"tried to kill container, but did not receive an exit event"}"#;
        let refusal = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{problem}",
            problem.len()
        );
        let mut docker = UnixStream::connect("/var/run/docker.sock").await.unwrap();
        let (mut request, mut answer) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
        let mut asks = true;
        // Over once Docker closes it, which ends some of its answers.
        loop {
            tokio::select! {
                read = worker.read(&mut request), if asks => {
                    let Ok(count @ 1..) = read else {
                        asks = false;
                        let _ = docker.shutdown().await;
                        continue;
                    };
                    let request = &request[..count];
                    let line = request.split(|&byte| byte == b'\r').next().unwrap();
                    let line = String::from_utf8_lossy(line);
                    let then = if line.contains(" HTTP/1.1") {
                        rule.lock().unwrap()(&line)
                    } else {
                        Then::PassOn
                    };
                    let done = match then {
                        Then::PassOn => docker.write_all(request).await,
                        Then::NeverAnswer => pending().await,
                        Then::Refuse => worker.write_all(refusal.as_bytes()).await,
                    };
                    if done.is_err() {
                        break;
                    }
                }
                read = docker.read(&mut answer) => {
                    let Ok(count @ 1..) = read else { break };
                    if worker.write_all(&answer[..count]).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    pub fn follow(&self, rule: impl FnMut(&str) -> Then + Send + 'static) {
        *self.rule.lock().unwrap() = Box::new(rule);
    }

    pub fn api(&self) -> bollard::Docker {
        let socket = self.folder.path().join("docker");
        // This also finds out which version of Docker it is, like the worker does.
        bollard::Docker::connect_with_host(&format!("unix://{}", socket.display())).unwrap()
    }
}

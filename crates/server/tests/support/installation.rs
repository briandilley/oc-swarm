//! A whole installation, as `deploy/` makes it, with its own PostgreSQL. Its scripts are the
//! real ones. See `compose.sh` for what stands in for Compose.

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::json;
use tempfile::TempDir;
use tokio::{process::Command, time::sleep};
use uuid::Uuid;

use super::{
    browser::{Browser, PASSWORD, choice, done},
    home::docker,
};

const CURRENT: &str = "oc-swarm-server:local";

/// It has to stay free while the server restarts. Systems give away ports above these when a
/// program doesn't choose one, and the servers of other tests do that for their previews.
/// Whoever has the socket has the port: it keeps other installations from taking the same one
/// while no server listens there. It isn't in the way of the server, because it is for UDP.
fn free_port() -> (u16, UdpSocket) {
    loop {
        let port = 10_000 + (Uuid::new_v4().as_u128() % 18_000) as u16;
        let place = ("127.0.0.1", port);
        if let Ok(held) = UdpSocket::bind(place)
            && TcpListener::bind(place).is_ok()
        {
            return (port, held);
        }
    }
}

pub struct Installation {
    pub folder: TempDir,
    /// Where `oc-swarm` finds the folder for its data.
    data: String,
    container: Container,
    pub url: String,
    pub port: u16,
    _held: UdpSocket,
}

pub struct Ended {
    pub worked: bool,
    pub text: String,
}

/// Offers the files in this folder like GitHub does for releases. `./update` asks whether they are there.
fn serve(folder: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut asked = [0; 2000];
            let length = connection.read(&mut asked).unwrap_or(0);
            let asked = String::from_utf8_lossy(&asked[..length]).into_owned();
            let name = asked.split(' ').nth(1).unwrap_or_default();
            let (status, file) = match fs::read(folder.join(name.trim_start_matches('/'))) {
                Ok(file) => ("200 OK", file),
                Err(_) => ("404 Not Found", Vec::new()),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                file.len()
            );
            let _ = connection.write_all(&[head.as_bytes(), &file].concat());
        }
    });
    address
}

/// Runs a program as in a terminal. A shell that starts these tests in the background has them
/// ignore Ctrl+C. Everything that they start would too, and no script can change that for itself.
fn hears_ctrl_c(program: &str) -> Command {
    let mut command = Command::new("perl");
    let run = "$SIG{INT} = 'DEFAULT'; exec { $ARGV[0] } @ARGV or die $!";
    command.args(["-e", run, program]);
    command
}

impl Installation {
    /// Only its source and an empty database.
    pub async fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        for name in ["deploy", "deploy/secrets", "bin", "stand-in/images"] {
            fs::create_dir_all(path(name)).unwrap();
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR"));
        for file in fs::read_dir(source.join("../../deploy")).unwrap() {
            let file = file.unwrap();
            if file.file_type().unwrap().is_file() && file.file_name() != ".env" {
                fs::copy(file.path(), path("deploy").join(file.file_name())).unwrap();
            }
        }
        symlink(source.join("tests/support/compose.sh"), path("bin/docker")).unwrap();
        let container = docker(&[
            "run",
            "--rm",
            "-d",
            "--memory",
            "512m",
            "-e",
            "POSTGRES_USER=swarm",
            "-e",
            "POSTGRES_PASSWORD=test",
            // Nobody needs it after a power cut. With many tests at once, waiting for the disk
            // would hold up everything else on this computer.
            "-e",
            "POSTGRES_INITDB_ARGS=--no-sync",
            "-p",
            "127.0.0.1::5432",
            "postgres:17-alpine",
            "-c",
            "fsync=off",
        ])
        .await;
        let container = Container(container);
        let address = docker(&["port", &container.0, "5432/tcp"]).await;
        let (port, held) = free_port();
        let installation = Self {
            // Previews are at the other one.
            url: format!("http://localhost:{port}"),
            data: folder.path().join("my data").to_str().unwrap().into(),
            folder,
            container,
            port,
            _held: held,
        };
        // The database is here before the server, so it has a password already.
        let kept = installation.kept("secrets");
        fs::create_dir_all(&kept).unwrap();
        fs::write(kept.join("database-password"), "test").unwrap();
        for folder in [&kept, &installation.kept("")] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let real = std::env::var("PATH").unwrap();
        let real = std::env::split_paths(&real).map(|folder| folder.join("docker"));
        let real = real.into_iter().find(|path| path.exists()).unwrap();
        installation.write(
            "stand-in/settings",
            &format!(
                "docker={}\ncontainer={}\ndatabase={}\n",
                real.display(),
                installation.container.0,
                address.lines().next().unwrap()
            ),
        );
        // Where `start` asks for the time zone.
        installation.write(
            "bin/readlink",
            "#!/bin/sh\necho /usr/share/zoneinfo/Europe/Berlin\n",
        );
        let executable = fs::Permissions::from_mode(0o755);
        fs::set_permissions(installation.path("bin/readlink"), executable).unwrap();
        installation.write("deploy/secrets/database-password", "test");
        installation.type_in("");
        let server = env!("CARGO_BIN_EXE_swarm-server");
        installation.write(&format!("stand-in/images/{CURRENT}"), server);
        installation.write("stand-in/next", server);
        let ready = [
            "exec",
            &installation.container.0,
            "pg_isready",
            "-h",
            "127.0.0.1",
        ];
        while !quiet(&ready).await {
            sleep(Duration::from_millis(100)).await;
        }
        installation
    }

    /// One that Alex has set up.
    pub async fn with_alex() -> (Self, Browser) {
        let installation = Self::new().await;
        let started = installation.run("start", &[]).await;
        assert!(started.worked, "{}", started.text);
        let link = started.text.lines().find(|line| line.contains("/setup/"));
        let link = link.expect(&started.text);
        let link = &link[link.find("/setup/").unwrap()..];
        let alex = Browser::at(&installation.url, "Alex's laptop");
        done(alex.post(link, choice("Alex", PASSWORD)).await).await;
        (installation, alex)
    }

    /// What the server says its address is, which passkeys belong to.
    pub fn address(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    pub fn write(&self, name: &str, contents: &str) {
        fs::write(self.path(name), contents).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    /// Where the tests keep backups.
    pub fn backups(&self) -> Vec<PathBuf> {
        let found = fs::read_dir(self.path("backups")).into_iter().flatten();
        let mut found: Vec<_> = found.map(|file| file.unwrap().path()).collect();
        found.sort();
        found
    }

    /// What someone types while the next scripts run.
    pub fn type_in(&self, text: &str) {
        self.write("input", text);
    }

    /// Runs one of the scripts in `deploy`, from the folder above.
    pub async fn run(&self, script: &str, arguments: &[&str]) -> Ended {
        self.run_with(script, arguments, &[]).await
    }

    pub async fn run_with(
        &self,
        script: &str,
        arguments: &[&str],
        settings: &[(&str, &str)],
    ) -> Ended {
        let mut command = hears_ctrl_c(&format!("./deploy/{script}"));
        command.args(arguments);
        let typed = fs::File::open(self.path("input")).unwrap();
        self.finish(command, typed.into(), settings).await
    }

    /// Runs one with a terminal, where someone types what `type_in` got.
    pub async fn run_in_terminal(&self, script: &str, arguments: &[&str]) -> Ended {
        let script = format!("./deploy/{script}");
        let mut command = hears_ctrl_c("script");
        if cfg!(target_os = "macos") {
            command.args(["-q", "/dev/null", &script]).args(arguments);
        } else {
            let line = format!("{script} {}", arguments.join(" "));
            command.args(["-qec", &line, "/dev/null"]);
        }
        // Stays open meanwhile, because `script` of macOS types Ctrl+D before anything else once its input ends.
        let (typed, mut types) = std::io::pipe().unwrap();
        let input = fs::read(self.path("input")).unwrap();
        types.write_all(&input).unwrap();
        let ended = self.finish(command, typed.into(), &[]).await;
        drop(types);
        ended
    }

    /// Runs the program `oc-swarm` instead. It keeps everything in the folder of `kept`.
    pub async fn run_program(&self, program: &Path, arguments: &[&str]) -> Ended {
        let mut command = hears_ctrl_c(program.to_str().unwrap());
        command.args(arguments);
        let typed = fs::File::open(self.path("input")).unwrap();
        self.finish(command, typed.into(), &self.program_settings())
            .await
    }

    /// In a terminal where someone has set these.
    pub async fn run_program_with(
        &self,
        program: &Path,
        arguments: &[&str],
        set: &[(&str, &str)],
    ) -> Ended {
        let mut command = hears_ctrl_c(program.to_str().unwrap());
        command.args(arguments);
        let typed = fs::File::open(self.path("input")).unwrap();
        let settings = [&self.program_settings()[..], set].concat();
        self.finish(command, typed.into(), &settings).await
    }

    pub async fn run_program_in_terminal(&self, program: &Path, argument: &str) -> Ended {
        let mut command = hears_ctrl_c("script");
        command.args([
            "-qec",
            &format!("{} {argument}", program.display()),
            "/dev/null",
        ]);
        let typed = fs::File::open(self.path("input")).unwrap();
        self.finish(command, typed.into(), &self.program_settings())
            .await
    }

    fn program_settings(&self) -> [(&str, &str); 2] {
        let folder = self.folder.path().to_str().unwrap();
        [("HOME", folder), ("XDG_DATA_HOME", self.data.as_str())]
    }

    /// A file that the program looks after. The folder has a space in its name, as on a Mac.
    pub fn kept(&self, name: &str) -> PathBuf {
        Path::new(&self.data).join("oc-swarm").join(name)
    }

    /// The program `oc-swarm` as this version, whose downloads have these lines. Only builds for tests read that.
    pub fn build_program(&self, version: &str, commit: &str, lines: &str) -> PathBuf {
        let folder = self.path(&format!("programs/{version}"));
        fs::create_dir_all(&folder).unwrap();
        let program = folder.join("oc-swarm");
        let server = Path::new(env!("CARGO_BIN_EXE_swarm-server"));
        let ours = server.parent().unwrap().join("oc-swarm");
        assert!(
            ours.exists(),
            "cargo build -p swarm-program has to run first"
        );
        // Without what only debuggers need, which is most of it, and tests pack this again and again.
        let stripped = std::process::Command::new("strip")
            .args(["--strip-debug", "-o"])
            .args([&program, &ours])
            .status();
        assert!(stripped.unwrap().success());
        let mut contents = fs::read(&program).unwrap();
        contents.extend(
            format!("\n# release for tests\nversion {version}\ncommit {commit}\n{lines}")
                .into_bytes(),
        );
        fs::write(&program, contents).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    async fn finish(&self, mut command: Command, input: Stdio, settings: &[(&str, &str)]) -> Ended {
        for left in ["stand-in/calls", "stand-in/called"] {
            let _ = fs::remove_file(self.path(left));
        }
        // Files, because the server that a script starts keeps running with its output.
        let (output, printed) = (self.path("output"), self.path("printed"));
        let status = command
            .current_dir(self.folder.path())
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("STAND_IN", self.path("stand-in"))
            .env("SWARM_PORT", self.port.to_string())
            .env("SWARM_OPEN_TO", "computer")
            .envs(settings.iter().copied())
            // So that a power cut can end all of it.
            .process_group(0)
            .stdin(input)
            .stdout(fs::File::create(&output).unwrap())
            .stderr(fs::File::create(&printed).unwrap())
            .status()
            .await
            .unwrap();
        let read = |path| fs::read_to_string(path).unwrap();
        Ended {
            worked: status.success(),
            text: format!("{}{}", read(output), read(printed)),
        }
    }

    /// Asks one of the databases.
    pub async fn sql(&self, database: &str, sql: &str) -> String {
        let psql = ["exec", &self.container.0, "psql", "-qAtX", "-U", "swarm"];
        docker(&[psql.as_slice(), &["-d", database, "-c", sql]].concat()).await
    }

    /// How a script asks the database.
    pub fn psql(&self) -> String {
        format!("docker exec {} psql -qAtX -U swarm", self.container.0)
    }

    /// What a backup's database says, for people.
    pub async fn plain(&self, dump: &Path) -> Vec<u8> {
        let restore = ["exec", "-i", &self.container.0, "pg_restore", "-f", "-"];
        let mut restore = Command::new("docker")
            .args(restore)
            .stdin(fs::File::open(dump).unwrap())
            .output()
            .await
            .unwrap();
        assert!(restore.status.success(), "{restore:?}");
        std::mem::take(&mut restore.stdout)
    }

    /// Runs this script before the stand-in for Docker, which is `$real`.
    pub fn break_docker(&self, script: &str) {
        let docker = self.path("bin/docker");
        let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/compose.sh");
        let _ = fs::remove_file(&docker);
        let real = real.display();
        let program = format!("#!/bin/sh\nreal={real}\n{script}\nexec \"$real\" \"$@\"\n");
        fs::write(&docker, program).unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Runs this one too, after what is there.
    pub fn also_break_docker(&self, script: &str) {
        let docker = self.read("bin/docker");
        let (first, last) = docker.rsplit_once("\nexec ").unwrap();
        self.write("bin/docker", &format!("{first}\n{script}\nexec {last}"));
    }

    /// Ends the next script with everything it started, right before it uses Docker for the
    /// `call`th time. Counts from the first time that has `from` in it.
    pub fn cut_power(&self, from: &str, call: usize) {
        self.at_call(from, call, "kill -9 0");
    }

    /// Presses Ctrl+C at that time instead. Then the command goes on, or does what is in `then`.
    pub fn interrupt(&self, from: &str, call: usize, then: &str) {
        self.at_call(from, call, &format!("trap '' INT; kill -INT 0\n{then}"));
    }

    /// Whether the last script got as far as that call. Ask before the next one runs.
    pub fn got_to(&self, call: usize) -> bool {
        let calls = fs::read_to_string(self.path("stand-in/calls"));
        calls.is_ok_and(|calls| calls.trim().parse::<usize>().unwrap() >= call)
    }

    fn at_call(&self, from: &str, call: usize, script: &str) {
        self.break_docker(&format!(
            "calls=$STAND_IN/calls\n\
             case \"$*\" in *'{from}'*) [ -f \"$calls\" ] || echo 0 > \"$calls\" ;; esac\n\
             if [ -f \"$calls\" ]; then\n\
               n=$(($(cat \"$calls\") + 1)); echo $n > \"$calls\"\n\
               echo \"$n $*\" >> \"$STAND_IN/called\"\n\
               if [ $n = {call} ]; then\n{script}\nfi\n\
             fi"
        ));
    }

    /// Makes the server that runs one from before there were backups. It isn't started again.
    pub fn use_first_version(&self) {
        let program = self.path("first-version");
        let server = env!("CARGO_BIN_EXE_swarm-server");
        let text = format!(
            "#!/bin/sh\n[ $# = 0 ] || {{ echo \"error: unexpected argument '$1' found\" >&2; exit 2; }}\n\
             exec {server}\n"
        );
        fs::write(&program, text).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        self.use_version(program.to_str().unwrap());
    }

    pub fn use_version(&self, program: &str) {
        self.write(&format!("stand-in/images/{CURRENT}"), program);
    }

    /// The next version, which also runs this script when it changes the database at `$url`. Whoever
    /// builds gets it.
    pub fn next_version(&self, script: &str) {
        let next = self.program("next-version", script);
        self.write("stand-in/next", &next);
    }

    /// A server that does the same, in a file with this name. Returns its path.
    pub fn program(&self, name: &str, script: &str) -> String {
        let psql = self.psql();
        let settings = self.path("stand-in/settings");
        let program = format!(
            "#!/bin/sh\nset -eu\n. {}\nif [ \"${{1-}}\" = migrate ]; then\n\
             sql() {{ {} -d \"${{DATABASE_URL##*/}}\" -c \"$1\"; }}\n{script}\nfi\nexec {} \"$@\"\n",
            settings.display(),
            psql.replacen("docker", "$docker", 1),
            env!("CARGO_BIN_EXE_swarm-server"),
        );
        self.write(name, &program);
        let path = self.path(name);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_str().unwrap().to_owned()
    }

    /// Where `deploy` finds downloads from now on.
    pub fn has_downloads(&self) {
        fs::create_dir_all(self.path("stand-in/registry")).unwrap();
        let files = serve(self.path("stand-in/files"));
        self.write("stand-in/address", &files);
        let settings = format!("SWARM_IMAGES_FROM=registry.test\nSWARM_FILES_FROM={files}\n");
        self.write("deploy/.env", &settings);
    }

    /// Makes this commit a version whose images have this program, as CI does. Returns the lines of its tag.
    pub fn build_downloads(
        &self,
        version: &str,
        commit: &str,
        program: &str,
        arch: &str,
    ) -> String {
        let mut lines = String::new();
        for name in ["server", "builder", "phones"] {
            let sum = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            let image = format!("{program}\n{version}\n{commit}\n");
            self.write(&format!("stand-in/registry/{name}@sha256:{sum}"), &image);
            lines += &format!("download {name} {arch} sha256:{sum} 1500000\n");
        }
        let files = format!("stand-in/files/v{version}");
        fs::create_dir_all(self.path(&files)).unwrap();
        self.write(&format!("{files}/oc-swarm-downloads.txt"), &lines);
        lines
    }

    /// Makes the source here a copy of a repository on this disk, which has no version yet.
    pub async fn comes_from_git(&self) {
        let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for name in ["update", "version"] {
            fs::copy(top.join(name), self.path(name)).unwrap();
        }
        self.write(
            ".gitignore",
            "/*\n!/deploy\n!/update\n!/version\n/deploy/secrets\n/deploy/.env\n",
        );
        self.git("init -q -b main").await;
        self.git("init -q --bare -b main origin.git").await;
        self.git("remote add origin ./origin.git").await;
        self.git("add -A").await;
        self.git("commit -q -m Begin").await;
        self.git("push -q -u origin main").await;
    }

    /// Runs Git in this copy, and returns what it says. No argument can have a space.
    pub async fn git(&self, arguments: &str) -> String {
        let mut git = Command::new("git");
        git.current_dir(self.folder.path())
            .args(["-c", "user.name=Alex", "-c", "user.email=alex@example.test"])
            .args(arguments.split(' '))
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        let output = git.output().await.unwrap();
        assert!(output.status.success(), "git {arguments}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// Publishes a beta in which this file of the source is different. This copy stays as it is.
    pub async fn publish_beta(&self, version: &str, file: &str, contents: &str) {
        let nothing = |_: &str| String::new();
        self.publish_beta_with(version, file, contents, nothing)
            .await;
    }

    /// `downloads` gets the commit, and returns what else its tag says.
    pub async fn publish_beta_with(
        &self,
        version: &str,
        file: &str,
        contents: &str,
        downloads: impl FnOnce(&str) -> String,
    ) {
        let branch = self.git("symbolic-ref --short HEAD").await;
        self.git("fetch -q origin").await;
        self.git("switch -q --detach origin/main").await;
        self.write(file, contents);
        self.git("add -A").await;
        self.git(&format!("commit -q -m {version}")).await;
        let downloads = downloads(&self.git("rev-parse HEAD").await);
        self.write("stand-in/message", &format!("{version}\n\n{downloads}"));
        self.git(&format!("tag -a v{version} -F stand-in/message"))
            .await;
        let to = format!("push -q origin HEAD:refs/heads/main HEAD:refs/heads/develop v{version}");
        self.git(&to).await;
        self.git(&format!("tag -d v{version}")).await;
        self.git(&format!("switch -q {branch}")).await;
    }

    /// Which version runs now.
    pub fn runs(&self) -> String {
        self.read("stand-in/runs").trim().to_owned()
    }

    pub async fn names_of_hosts(&self, alex: &Browser) -> Vec<String> {
        let hosts = alex.json("/hosts").await;
        let hosts = hosts.as_array().unwrap().iter();
        hosts
            .map(|host| host["name"].as_str().unwrap().to_owned())
            .collect()
    }

    pub async fn sign_in(&self, username: &str) -> Browser {
        let browser = Browser::at(&self.url, username);
        done(
            browser
                .post(
                    "/sign-in",
                    json!({ "username": username, "password": PASSWORD }),
                )
                .await,
        )
        .await;
        browser
    }
}

async fn quiet(arguments: &[&str]) -> bool {
    let mut docker = Command::new("docker");
    docker
        .args(arguments)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    docker.status().await.unwrap().success()
}

impl Drop for Installation {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = fs::read_to_string(self.path("stand-in/log")).unwrap_or_default();
            eprintln!("The server's log:\n{log}");
            let called = fs::read_to_string(self.path("stand-in/called")).unwrap_or_default();
            eprintln!("Docker was called for:\n{called}");
        }
        if let Ok(process) = fs::read_to_string(self.path("stand-in/process")) {
            let _ = std::process::Command::new("kill")
                .arg(process.trim())
                .status();
        }
    }
}

/// Removed at the end, however the test ends.
pub struct Container(pub String);

impl Drop for Container {
    fn drop(&mut self) {
        // With the volume that PostgreSQL's image makes, which would stay otherwise.
        let _ = std::process::Command::new("docker")
            .args(["rm", "-fv", &self.0])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

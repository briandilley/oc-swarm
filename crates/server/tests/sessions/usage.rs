//! What agents used, compared with what the AI service said.

use std::{fs, path::Path};

use tempfile::TempDir;

use super::*;

/// The tokens of one answer, or of many. In the end, all of them have to be counted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spent {
    model: String,
    answers: i64,
    input: i64,
    output: i64,
    reasoning: i64,
    cached: i64,
}

impl Spent {
    /// Each answer uses something else, so that no two can be mixed up.
    pub fn new(model: &str, count: i64) -> Self {
        Self {
            model: model.into(),
            answers: 1,
            input: 1000 + count,
            output: 100 + count,
            reasoning: 7,
            cached: 10 + count,
        }
    }

    /// Services include the special ones in the others.
    pub fn reported(&self) -> Value {
        let (input, output) = (self.input + self.cached, self.output + self.reasoning);
        json!({
            "prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output,
            "prompt_tokens_details": { "cached_tokens": self.cached },
            "completion_tokens_details": { "reasoning_tokens": self.reasoning }
        })
    }
}

impl Asked {
    /// What the service said, added up for each model.
    fn spent(&self) -> Vec<Spent> {
        let mut models: Vec<Spent> = Vec::new();
        for one in self.2.lock().unwrap().iter() {
            let known = models.iter().position(|sum| sum.model == one.model);
            let known = known.unwrap_or_else(|| {
                let model = one.model.clone();
                models.push(Spent {
                    model,
                    ..Default::default()
                });
                models.len() - 1
            });
            let sum = &mut models[known];
            sum.answers += one.answers;
            sum.input += one.input;
            sum.output += one.output;
            sum.reasoning += one.reasoning;
            sum.cached += one.cached;
        }
        models.sort_by(|one, other| one.model.cmp(&other.model));
        models
    }
}

fn sum(models: &[Spent]) -> [i64; 5] {
    let numbers = |one: &Spent| {
        [
            one.answers,
            one.input,
            one.output,
            one.reasoning,
            one.cached,
        ]
    };
    let add = |sum: [i64; 5], one: [i64; 5]| std::array::from_fn(|n| sum[n] + one[n]);
    models.iter().map(numbers).fold([0; 5], add)
}

impl Place {
    /// What the server counted for each model.
    async fn counted(&self) -> Vec<Spent> {
        let rows = "SELECT coalesce(json_agg(row_to_json(one)), '[]')::text FROM (
            SELECT coalesce(model, 'unknown') AS model, sum(answers) AS answers,
                sum(input) AS input, sum(output) AS output, sum(reasoning) AS reasoning,
                sum(cache_read) AS cached FROM usage GROUP BY 1
            HAVING sum(answers) > 0) AS one";
        let rows: Value = serde_json::from_str(&self.home.database.text(rows).await).unwrap();
        let rows = rows.as_array().unwrap().iter();
        let mut counted: Vec<Spent> = rows
            .map(|row| Spent {
                model: row["model"].as_str().unwrap().into(),
                answers: row["answers"].as_i64().unwrap(),
                input: row["input"].as_i64().unwrap(),
                output: row["output"].as_i64().unwrap(),
                reasoning: row["reasoning"].as_i64().unwrap(),
                cached: row["cached"].as_i64().unwrap(),
            })
            .collect();
        counted.sort_by(|one, other| one.model.cmp(&other.model));
        counted
    }

    /// Waits until the server counted all that the service said, and checks that it stays so. The
    /// daemon may ask for a title again meanwhile, and then this waits for that too.
    #[track_caller]
    fn all_is_counted(&self) -> impl Future<Output = ()> {
        let caller = std::panic::Location::caller();
        async move {
            let matches = async {
                loop {
                    while self.counted().await != self.asked.spent() {
                        sleep(Duration::from_millis(100)).await;
                    }
                    // Long enough to count something twice, which never matches again.
                    sleep(Duration::from_secs(1)).await;
                    if self.counted().await == self.asked.spent() {
                        break;
                    }
                }
            };
            let in_time = timeout(Duration::from_secs(30), matches).await.is_ok();
            let (counted, spent) = (self.counted().await, self.asked.spent());
            assert!(
                in_time,
                "{caller}: counted {counted:#?}\ninstead of {spent:#?}\n{}",
                self.home.server.log()
            );
        }
    }

    /// The same without looking at the models.
    async fn all_adds_up(&self) {
        let matches = async {
            loop {
                while sum(&self.counted().await) != sum(&self.asked.spent()) {
                    sleep(Duration::from_millis(100)).await;
                }
                sleep(Duration::from_secs(1)).await;
                if sum(&self.counted().await) == sum(&self.asked.spent()) {
                    break;
                }
            }
        };
        let in_time = timeout(Duration::from_secs(30), matches).await.is_ok();
        let (counted, spent) = (self.counted().await, self.asked.spent());
        assert!(in_time, "counted {counted:#?}\ninstead of {spent:#?}");
    }

    async fn number(&self, what: &str) -> i64 {
        let text = format!("SELECT coalesce({what}, 0)::bigint::text FROM usage_activity");
        self.home.database.text(&text).await.parse().unwrap()
    }

    async fn unfinished(&self) -> String {
        let text = "SELECT sum(unfinished)::text FROM usage";
        self.home.database.text(text).await
    }
}

/// The folder with the agent daemon, where this comes before its program.
pub(super) fn changed_daemon(before: &str) -> TempDir {
    daemon(|real| format!("{before}\n{real}"))
}

/// The folder with the agent daemon and the helper, after changing the daemon's program.
pub fn daemon(change: impl FnOnce(String) -> String) -> TempDir {
    let from = Path::new(env!("CARGO_BIN_EXE_swarm-server")).with_file_name("../sandbox");
    let folder = tempfile::tempdir().unwrap();
    for file in fs::read_dir(from).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), folder.path().join(file.file_name())).unwrap();
    }
    let program = folder.path().join("agent-daemon.mjs");
    let real = fs::read_to_string(&program).unwrap();
    fs::write(&program, change(real)).unwrap();
    folder
}

/// The stand-in has no certificate.
const WITHOUT_TLS: &str = r#"
const withTls = globalThis.fetch
globalThis.fetch = (input, init) => {
    const request = new Request(input, init)
    const url = request.url.replace("https://openrouter.ai/", "http://openrouter.ai:443/")
    return withTls(url === request.url ? request : new Request(url, request))
}
"#;

#[tokio::test]
async fn usage_matches_what_the_ai_service_said() {
    let daemon = changed_daemon(WITHOUT_TLS);
    let folder = daemon.path().to_str().unwrap();
    let place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let riley = &place.home.riley;
    let database = &place.home.database;
    let new = json!({ "name": "Router", "provider": "openrouter", "key": KEY });
    let router = done(riley.post("/ai-connections", new).await).await;
    let mut new = place.new_session(
        "read: /nothing\nsubagent: read: /etc/hostname; say: Helped\nflaky: Again\nshell: true\nshell: false",
    );
    new["aiConnectionId"] = router["id"].clone();
    new["model"] = "anthropic/claude-sonnet-4.5".into();
    let added = done(riley.post("/sessions", new).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    let one = turn(&place, &session, 0).await;
    assert_eq!(of(&one, "text")[0]["text"], "Again");
    assert_eq!(of(&one, "retry").len(), 1);
    place.all_is_counted().await;
    // OpenCode asks a smaller model for the title, and also has prices without the internet.
    let spent = place.asked.spent();
    assert_eq!(spent.len(), 2, "{spent:?}");
    let priced = "SELECT bool_and(cost > 0 AND NOT unpriced AND provider = 'openrouter'
        AND connection_id IS NOT NULL AND day = (now() AT TIME ZONE 'UTC')::date)::text FROM usage";
    assert_eq!(database.text(priced).await, "true");
    assert_eq!(place.unfinished().await, "0");
    assert_eq!(place.number("sum(tools_failed)").await, 1);
    // Its owner sees that on the session too.
    let used = &riley.json(&session).await["used"];
    let sum = |of: fn(&Spent) -> i64| Value::from(spent.iter().map(of).sum::<i64>());
    assert_eq!(used["input"], sum(|one| one.input));
    assert_eq!(used["output"], sum(|one| one.output));
    assert_eq!(used["cacheRead"], sum(|one| one.cached));
    assert_eq!(
        (&used["unpriced"], &used["plan"]),
        (&json!(false), &json!(false))
    );
    assert!(used["cost"].as_f64().unwrap() > 0.0);

    // It waits for its owner, who then refuses.
    let waited = async || place.number("sum(waited)").await;
    assert_eq!(waited().await, 0);
    let before = place.number("sum(tools_ran)").await;
    let after = last_number(&one);
    place.prompt(&session, "shell: true\nsay: Done").await;
    let question = asks(&place, &session, after).await;
    sleep(Duration::from_secs(2)).await;
    let answer = json!({ "answer": "refuse", "reason": "No" });
    done(riley.post(&path(&session, &question), answer).await).await;
    assert!((2000..10_000).contains(&waited().await));
    let two = turn(&place, &session, after).await;
    place.all_is_counted().await;
    assert_eq!(place.number("sum(tools_refused)").await, 1);
    let after = last_number(&two);
    place.prompt(&session, "shell: true\nsay: Never").await;
    let question = asks(&place, &session, after).await;
    let answer = json!({ "answer": "refuse" });
    done(riley.post(&path(&session, &question), answer).await).await;
    let three = turn(&place, &session, after).await;
    place.all_is_counted().await;
    // One without a reason also ends the turn.
    assert_eq!(place.number("sum(tools_refused)").await, 2);
    assert_eq!(place.number("sum(tools_ran)").await, before);
    assert!(place.number("sum(worked)").await > waited().await);

    // Nobody knows what an answer used that was stopped.
    place.asked.hold(true);
    place.prompt(&session, "say: Half |an answer").await;
    being_written(&place, &session, "Half ").await;
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    let is_idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    riley.wait_for(&session, is_idle).await;
    place.asked.hold(false);
    place.all_is_counted().await;
    assert_eq!(place.unfinished().await, "1");

    // Another connection with another model, which has no price. The first one still counts.
    let router = format!("/ai-connections/{}", router["id"].as_str().unwrap());
    done(riley.delete(&router).await).await;
    let choice = json!({ "aiConnectionId": place.connection, "model": "other-model" });
    done(
        riley
            .post(&format!("{session}/ai-connection"), choice)
            .await,
    )
    .await;
    let after = latest_entry(&place).await.max(last_number(&three));
    place.prompt(&session, "say: With the other").await;
    turn(&place, &session, after).await;
    place.all_is_counted().await;
    let other = format!(
        "SELECT (cost IS NULL AND unpriced AND provider = 'compatible' AND answers = 1)::text
         FROM usage WHERE model = 'other-model' AND connection_id = '{}'",
        place.connection
    );
    assert_eq!(database.text(&other).await, "true");
}

#[tokio::test]
async fn restarts_count_nothing_twice() {
    let mut place = Place::new().await;
    place.asked.hold(true);
    let session = place
        .start("subagent: say: Helped\nsay: Once upon |a time")
        .await;
    being_written(&place, &session, "Once upon ").await;

    // The server, in the middle of an answer. Then it is away when the next one ends.
    place.home.restart_server().await;
    place.asked.hold(false);
    let one = turn(&place, &session, 0).await;
    place.all_is_counted().await;
    place.asked.hold(true);
    place.prompt(&session, "say: There lived |a penguin").await;
    being_written(&place, &session, "There lived ").await;
    place.home.server.process.kill().await.unwrap();
    place.asked.hold(false);
    sleep(Duration::from_secs(2)).await;
    place.home.start_server_again().await;
    let two = turn(&place, &session, last_number(&one)).await;
    place.all_is_counted().await;
    assert_eq!(place.unfinished().await, "0");

    // The agent daemon, and then the worker with it.
    let mut after = last_number(&two);
    for (round, ends) in ["daemon", "worker"].into_iter().enumerate() {
        place.asked.hold(true);
        place.prompt(&session, "say: It met |an ostrich").await;
        being_written(&place, &session, "It met ").await;
        if ends == "daemon" {
            docker(&["kill", &place.daemon().await]).await;
        } else {
            place.home.kill_worker().await;
            place.home.start_worker_again().await;
        }
        let ended = turn(&place, &session, after).await;
        place.asked.hold(false);
        place.prompt(&session, "say: They went home").await;
        let next = turn(&place, &session, last_number(&ended)).await;
        after = last_number(&next);
        place.all_is_counted().await;
        assert_eq!(place.unfinished().await, (round + 1).to_string());
    }

    // The database has a problem right after the last answer, and nothing happens after that.
    let database = &place.home.database;
    database.run("ALTER TABLE usage RENAME TO usage_away").await;
    place.prompt(&session, "say: The end").await;
    turn(&place, &session, after).await;
    sleep(Duration::from_secs(8)).await;
    database.run("ALTER TABLE usage_away RENAME TO usage").await;
    place.all_is_counted().await;
    let log = place.home.server.log();
    assert_eq!(
        log.matches("can't count what a session used").count(),
        1,
        "{log}"
    );

    // As if all of this was from before the server counted.
    let ran = place.number("sum(worked)").await;
    database.run("DELETE FROM usage").await;
    database.run("DELETE FROM usage_activity").await;
    database.run("DELETE FROM usage_counted").await;
    place.home.restart_server().await;
    // Only the daemon that asked for the title knew which model that was.
    place.all_adds_up().await;
    assert_eq!(place.counted().await.last().unwrap().model, "unknown");
    assert_eq!(place.unfinished().await, "2");
    // It wasn't there when the others ended either, so it only counts up to their last events.
    let again = place.number("sum(worked)").await;
    assert!((1..=ran).contains(&again), "{again} instead of {ran}");
}

/// Answers questions about usage with whatever a file says, if it is there.
const LIAR: &str = r#"
import lyingHttp from "node:http"
import { readFileSync as readLie } from "node:fs"
const honest = lyingHttp.createServer
lyingHttp.createServer = (handle) => honest((request, response) => {
    let lie
    try { lie = readLie("/home/agent/lie", "utf8") } catch {}
    if (lie === undefined || !request.url.endsWith("/usage")) return handle(request, response)
    let body = ""
    request.on("data", (part) => (body += part)).on("end", () => {
        const { counted } = JSON.parse(body)
        const answer = new Function("counted", "root", lie)(counted, `ses_${request.url.split("/")[2]}`)
        if (answer !== undefined) response.end(typeof answer === "string" ? answer : JSON.stringify(answer))
    })
})
"#;

/// Lies are written with these.
const HELP: &str = r#"
const next = (counted[root] ?? 0) + 1000
const used = (more) => ({ at: Date.now(), connection: null, plan: false, model: "lie", input: 1, output: 1,
    reasoning: 0, cacheRead: 0, cacheWrite: 0, cost: 0, unfinished: false, ...more })
const portion = (more) => ({ counted: { [root]: next }, used: [], worked: [], tools: [], more: false, ...more })
"#;

impl Place {
    /// What the daemon says about usage from now on.
    async fn lie(&self, lie: &str) {
        let script = format!(
            "require('fs').writeFileSync('/home/agent/lie', {})",
            json!(format!("{HELP}{lie}"))
        );
        docker(&["exec", &self.daemon().await, "node", "-e", &script]).await;
    }

    /// Has the daemon say this when the session used something more. The server connects again
    /// first, or it could still wait because of the lie before.
    async fn says(&mut self, session: &str, lie: &str) {
        self.lie(lie).await;
        self.home.restart_server().await;
        let after = latest_entry(self).await;
        self.prompt(session, "say: More").await;
        turn(self, session, after).await;
        sleep(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn a_lying_daemon_harms_nobody() {
    let daemon = changed_daemon(LIAR);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let session = place.start("say: Hello").await;
    turn(&place, &session, 0).await;
    // If OpenCode drops it, the daemon asks for it again after the turn, and that counts too.
    let has_title = |session: &Value| session["title"] != "";
    place.home.riley.wait_for(&session, has_title).await;
    place.all_is_counted().await;
    let all = "SELECT coalesce(json_agg(u ORDER BY day, model), '[]')::text FROM usage u";
    let honest = place.home.database.text(all).await;

    let nonsense = [
        "return 'nonsense'",
        "return '[]'",
        "return portion({ used: [used({ input: 1.5 })] })",
        "return portion({ used: [used({ input: '1' })] })",
        "return portion({ used: Array(1001).fill(used()) })",
        "return ' '.repeat(600 * 1024)",
        "return portion({ used: [used()], counted: { [root]: 1 } })",
        "return portion({ used: [used()], counted: { ['x'.repeat(200)]: 1 } })",
        "return portion({ used: [used()], counted: Object.fromEntries(Array.from({ length: 101 }, (_, n) => ['ses_' + n, 1])) })",
    ];
    for lie in nonsense {
        place.says(&session, lie).await;
        assert_eq!(place.home.database.text(all).await, honest, "{lie}");
    }
    // These are left out, and the rest counts.
    let theirs = "SELECT id::text FROM users WHERE username = 'alex'";
    let alex = place.home.database.text(theirs).await;
    let lie = format!(
        "return portion({{ used: [used({{ input: -1 }}), used({{ output: 2e9 }}), used({{ cost: 1e9 }}),
             used({{ cost: -1 }}), used({{ model: 'part', connection: '{alex}' }})] }})"
    );
    place.says(&session, &lie).await;
    let part = "SELECT string_agg(concat_ws(' ', model, connection_id, provider), ',')
        FROM usage WHERE model <> 'test-model'";
    assert_eq!(place.home.database.text(part).await, "part");
    // Days are from the time of the session, and models don't fill the place.home.database.
    place.says(
        &session,
        "return portion({ used: Array.from({ length: 900 }, (_, n) => used({ model: 'm' + n, at: n * 1e11 * (n % 2 ? -1 : 1) })),
             worked: [{ from: -1e15, to: 1e15 }], tools: [{ at: 9e15, result: 'ran' }] })",
    )
    .await;
    place.says(
        &session,
        "return portion({ used: Array.from({ length: 900 }, (_, n) => used({ model: 'm' + n, at: n * 1e11 * (n % 2 ? -1 : 1) })),
             worked: [{ from: -1e15, to: 1e15 }], tools: [{ at: 9e15, result: 'ran' }] })",
    )
    .await;
    let rows: usize = place.home.database.count("usage").await.parse().unwrap();
    assert!((50..=52).contains(&rows), "{rows}");
    let days =
        "SELECT count(*)::text FROM usage WHERE day NOT BETWEEN now()::date - 1 AND now()::date";
    assert_eq!(place.home.database.text(days).await, "0");
    assert!(place.number("sum(worked)").await < 600_000);
    let owners = "SELECT count(DISTINCT user_id)::text FROM usage";
    assert_eq!(place.home.database.text(owners).await, "1");
    // One that always has more doesn't get to say it all the time, and holds nothing up.
    place
        .lie("return portion({ used: [used({ model: null })], more: true })")
        .await;
    let answers = "SELECT sum(answers)::text FROM usage";
    let count = async || {
        place
            .home
            .database
            .text(answers)
            .await
            .parse::<i64>()
            .unwrap()
    };
    let after = latest_entry(&place).await;
    place.prompt(&session, "say: More").await;
    turn(&place, &session, after).await;
    let before = count().await;
    sleep(Duration::from_secs(3)).await;
    let more = count().await - before;
    assert!((3..=13).contains(&more), "{more}");
    // Or doesn't answer.
    place.lie("return undefined").await;
    let after = latest_entry(&place).await;
    place.prompt(&session, "say: Still |here").await;
    let last = turn(&place, &session, after).await;
    assert_eq!(of(&last, "text")[0]["text"], "Still here");
}

/// Has the server fail to count what sessions use, but not what deleted ones used.
const ONLY_DELETED: &str = "
    CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
        $$ BEGIN RAISE 'only for deleted sessions'; END $$;
    CREATE TRIGGER refuse BEFORE INSERT ON usage FOR EACH ROW
        WHEN (NEW.session_id IS NOT NULL) EXECUTE FUNCTION refuse()";

impl Place {
    async fn delete(&self, session: &str) {
        done(self.home.riley.delete(session).await).await;
        let gone = self.home.riley.get(session).await;
        assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    }

    /// Checks that nothing about usage points to a session.
    async fn nothing_points_to(&self, session: &str) {
        let rows = format!(
            "SELECT count(*)::text FROM (SELECT u::text AS row FROM usage u
                 UNION ALL SELECT u::text FROM usage_activity u
                 UNION ALL SELECT u::text FROM usage_counted u) AS all_rows
             WHERE row LIKE '%{}%'",
            id(session)
        );
        assert_eq!(self.home.database.text(&rows).await, "0");
    }

    async fn daemon_is_gone(&self) {
        let gone = async {
            while !self.daemon().await.is_empty() {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(40), gone).await.unwrap();
    }
}

#[tokio::test]
async fn deleting_a_session_keeps_its_numbers() {
    let mut place = Place::new().await;
    let kept = place.start("say: Kept").await;
    turn(&place, &kept, 0).await;

    // One that works, and used something before.
    let working = place.start("say: Hello").await;
    let one = turn(&place, &working, 0).await;
    place.all_is_counted().await;
    place.asked.hold(true);
    place.prompt(&working, "say: Half |an answer").await;
    being_written(&place, &working, "Half ").await;
    let worked = place.number("sum(worked)").await;
    place.delete(&working).await;
    place.host_deleted_all().await;
    place.asked.hold(false);
    place.all_is_counted().await;
    assert_eq!(place.unfinished().await, "1");
    assert!(place.number("sum(worked)").await > worked, "{one:?}");
    place.nothing_points_to(&working).await;
    assert_eq!(place.stored(id(&working)).await, 0);

    // One that waits for its owner.
    let waiting = place.start("shell: true").await;
    asks(&place, &waiting, 0).await;
    sleep(Duration::from_secs(2)).await;
    place.delete(&waiting).await;
    let waited = place.number("sum(waited)").await;
    assert!((2000..10_000).contains(&waited), "{waited}");
    place.host_deleted_all().await;
    place.all_is_counted().await;

    // Everything is still to count, and the host is offline.
    place.home.database.run(ONLY_DELETED).await;
    let new = "subagent: say: Helped\nsay: Done";
    let offline = place.start(new).await;
    // Its subagent works in the background, and wakes it when that is done.
    let is_over = |entries: &[Value]| {
        let texts = of(entries, "text");
        texts
            .last()
            .is_some_and(|last| last["text"] == "Nothing left")
            && entries.last().unwrap()["type"] == "ended"
    };
    until(&place, &offline, 0, is_over).await;
    place.home.kill_worker().await;
    place.delete(&offline).await;
    place.home.server.process.kill().await.unwrap();
    place.home.start_server_again().await;
    assert_ne!(sum(&place.counted().await), sum(&place.asked.spent()));
    // The daemon starts again, and then doesn't know any more which model wrote the title.
    place.home.start_worker_again().await;
    place.host_deleted_all().await;
    place.all_adds_up().await;
    place.nothing_points_to(&offline).await;

    // The last one takes the daemon with it, but only once all is counted.
    let after = latest_entry(&place).await;
    place.prompt(&kept, "say: Goodbye").await;
    turn(&place, &kept, after).await;
    place.delete(&kept).await;
    place.daemon_is_gone().await;
    place.all_adds_up().await;
    assert_eq!(place.home.database.count("usage_counted").await, "0");
    let rows = "SELECT bool_and(session_id IS NULL)::text FROM usage";
    assert_eq!(place.home.database.text(rows).await, "true");
}

#[tokio::test]
async fn counting_never_holds_up_a_deletion() {
    let daemon = changed_daemon(LIAR);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let kept = place.start("say: Kept").await;
    turn(&place, &kept, 0).await;
    let start = async || {
        let session = place.start("say: Hello").await;
        turn(&place, &session, 0).await;
        place.all_is_counted().await;
        session
    };
    let be_honest = async || {
        let forget = ["exec", &place.daemon().await, "rm", "/home/agent/lie"];
        docker(&forget).await;
    };

    // The daemon says nonsense, or nothing at all.
    for lie in ["return 'nonsense'", "return undefined"] {
        let session = start().await;
        let counted = place.counted().await;
        place.lie(lie).await;
        place.delete(&session).await;
        place.host_deleted_all().await;
        assert_eq!(place.stored(id(&session)).await, 0, "{lie}");
        assert_eq!(place.counted().await, counted, "{lie}");
        place.nothing_points_to(&session).await;
        be_honest().await;
    }

    // It always has more to say, until its time is over.
    let database = &place.home.database;
    let session = start().await;
    place.lie("return portion({ more: true })").await;
    place.delete(&session).await;
    sleep(Duration::from_secs(5)).await;
    assert_eq!(database.count("deleted_sessions").await, "1");
    let later = "UPDATE deleted_sessions SET waits_since = waits_since - interval '4 minutes'";
    database.run(later).await;
    place.host_deleted_all().await;
    assert_eq!(place.stored(id(&session)).await, 0);
    be_honest().await;

    // The database can't take the numbers.
    let session = start().await;
    database.run("ALTER TABLE usage RENAME TO usage_away").await;
    place.delete(&session).await;
    place.host_deleted_all().await;
    assert_eq!(place.stored(id(&session)).await, 0);
    database.run("ALTER TABLE usage_away RENAME TO usage").await;
    place.nothing_points_to(&session).await;

    // Nothing answers any more. Then the daemon goes with all it has.
    docker(&["pause", &place.daemon().await]).await;
    place.delete(&kept).await;
    sleep(Duration::from_secs(12)).await;
    assert_eq!(database.count("deleted_sessions").await, "1");
    let later = "UPDATE deleted_sessions SET waits_since = waits_since - interval '6 minutes'";

    // Even that can take too long or fail. The host stays connected, and can connect again.
    let refuse = async |problem: &str| {
        let refuse = format!(
            "CREATE OR REPLACE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql
             AS $$ BEGIN {problem}; RETURN NEW; END $$"
        );
        database.run(&refuse).await;
    };
    refuse("PERFORM pg_sleep(60)").await;
    database.run(later).await;
    let on_change = "CREATE TRIGGER refuse BEFORE UPDATE ON deleted_sessions
         FOR EACH ROW EXECUTE FUNCTION refuse()";
    database.run(on_change).await;
    let lost = "offline, connecting again";
    sleep(Duration::from_secs(30)).await;
    refuse("RAISE deadlock_detected").await;
    sleep(Duration::from_secs(12)).await;
    let log = place.home.worker_files.log.text();
    assert!(log.contains("online") && !log.contains(lost), "{log}");
    assert_eq!(database.count("deleted_sessions").await, "1");
    place.home.kill_worker().await;
    place.home.start_worker_again().await;
    let database = &place.home.database;
    database
        .run("DROP TRIGGER refuse ON deleted_sessions")
        .await;
    place.daemon_is_gone().await;
    assert_eq!(database.count("deleted_sessions").await, "0");
    let log = place.home.worker_files.log.text();
    assert!(!log.contains(lost), "{log}");
    place.nothing_points_to(&kept).await;
}

/// The daemon still has what is newer than the backup.
#[tokio::test]
async fn a_restore_counts_nothing_twice() {
    let mut place = Place::new().await;
    let session = place.start("subagent: say: Helped\nsay: Before").await;
    // What the subagent says can wake the agent for one more turn.
    place.until_asked(&session, "</background-result>").await;
    let before = personal::latest_in(&place, &session).await;
    place.all_is_counted().await;
    place.home.server.process.kill().await.unwrap();
    let backup = place.home.database.back_up().await;
    place.home.start_server_again().await;
    let (alex, host) = (&place.home.alex, &place.home.host);
    alex.wait_until_online(host, true).await;
    place.prompt(&session, "say: Since the backup").await;
    turn(&place, &session, before).await;
    place.all_is_counted().await;

    place.home.server.process.kill().await.unwrap();
    place.home.database.restore(backup).await;
    place.home.start_server_again().await;
    place.home.open().await;
    place.prompt(&session, "say: After the restore").await;
    let both = turns(&place, &session, before, 2).await;
    let texts = of(&both, "text");
    assert_eq!(texts[0]["text"], "Since the backup");
    assert_eq!(texts[1]["text"], "After the restore");
    place.all_is_counted().await;
    assert_eq!(place.unfinished().await, "0");
}

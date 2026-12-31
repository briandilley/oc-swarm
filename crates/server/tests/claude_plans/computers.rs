//! A Claude plan with a login on two computers. The accounts there are different ones, which nobody
//! would do, so that each answer shows which login it came with.

use super::*;
use crate::support::second::{Second, logins, sign_out};

const PLANS: &str = "/claude-plans";
/// With an entry for each computer.
const LOGINS: &str = "/claude-plans?byComputer=true";

impl Place {
    /// Riley signs in on the second computer, under a name of its own.
    async fn sign_in_at(&self, second: &Second, name: &str, account: &str) -> String {
        let riley = &self.home.riley;
        let new = json!({ "machineId": id(&second.machine), "name": name });
        let added = done(riley.post(PLANS, new).await).await;
        let plan = added["id"].as_str().unwrap();
        self.sign_in_there(second, plan, account).await;
        plan.into()
    }

    /// Riley signs in to a plan on the second computer, once Claude Code waits for that there.
    async fn sign_in_there(&self, second: &Second, plan: &str, account: &str) {
        let is = |what: &'static str| {
            move |all: &Value| {
                let mut all = all.as_array().unwrap().iter();
                all.any(|one| {
                    one["id"] == *plan
                        && one["machines"][0]["name"] == "Attic containers"
                        && one[what] == true
                })
            }
        };
        let riley = &self.home.riley;
        riley.wait_within(PATIENCE, LOGINS, is("canSignIn")).await;
        self.type_code_at(second, plan, account).await;
        riley.wait_within(PATIENCE, LOGINS, is("usable")).await;
    }

    async fn open_sign_in_at(&self, second: &Second, plan: &str) -> Page {
        let riley = &self.home.riley;
        let (path, at) = (format!("{PLANS}/{plan}/sign-in"), second.query());
        let new = json!({ "account": "plan", "size": size() });
        done(riley.post(&format!("{path}{at}"), new).await).await;
        let mut page = Page::open_at(riley, &format!("{path}/show{at}"), show("page")).await;
        page.until(riley, "prompted > ").await;
        page
    }

    async fn type_code_at(&self, second: &Second, plan: &str, account: &str) {
        let mut page = self.open_sign_in_at(second, plan).await;
        page.type_in(&self.home.riley, &format!("right-{account}\r"))
            .await;
        assert_eq!(page.end().await, Some(json!({ "exit": 0 })));
    }

    async fn start_at(&self, second: &Second, plan: &str, prompt: &str) -> String {
        let mut new = self.new_session(plan, prompt);
        new["machineId"] = json!(id(&second.machine));
        let added = done(self.home.riley.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }
}

#[tokio::test]
async fn each_computer_has_a_login_and_a_limit_of_its_own() {
    let place = Place::new().await;
    let home = &place.home;
    let riley = &home.riley;
    let mut second = Second::new(home, "alpine:3.20").await;
    let work = place.sign_in_as("Work", "tower").await;
    let private = place.sign_in_as("Home", "home").await;
    let extra = place.sign_in_at(&second, "Extra", "extra").await;
    let there = json!({ "machineId": id(&second.machine) });
    done(riley.post(&format!("{PLANS}/{work}/start"), there).await).await;
    place.sign_in_there(&second, &work, "attic").await;
    // Nobody can compare these accounts, so Riley has to say it.
    let same = format!("{PLANS}/{work}/same{}", second.query());
    for unsure in [true, false] {
        for (machine, login) in logins(home, PLANS).await {
            let asks = unsure && login["id"] == *work && machine == "Attic containers";
            assert_eq!(login["unsure"], asks, "{machine}: {login}");
        }
        done(riley.post(&same, json!({})).await).await;
    }
    // A login that works again by itself is still the same one. Only someone who signed in while the
    // server didn't hear of it has to be asked.
    let in_attic = async || {
        let all = logins(home, PLANS).await.into_iter();
        let mut all = all.filter(|(machine, _)| machine == "Attic containers");
        all.find(|(_, login)| login["id"] == *work).unwrap().1
    };
    for is_new in [false, true] {
        second.go_offline(home).await;
        let ended = format!(
            "UPDATE plan_logins SET signed_in = false, new_sign_in = {is_new}
             WHERE plan_id = '{work}' AND agent_id IN (
                 SELECT id FROM agents WHERE host_id = '{}')",
            id(&second.host)
        );
        home.database.run(&ended).await;
        second.come_back(home).await;
        let is_back = async {
            while in_attic().await["signedIn"] != true {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(PATIENCE), is_back)
            .await
            .unwrap();
        assert_eq!(in_attic().await["unsure"], is_new);
    }
    done(riley.post(&same, json!({})).await).await;
    // Who can't tell computers apart sees one plan with all machines where it works.
    let all = riley.json(PLANS).await;
    let all: Vec<_> = all.as_array().unwrap().iter().collect();
    let names: Vec<_> = all
        .iter()
        .map(|one| one["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Extra", "Home", "Work"]);
    assert_eq!(
        all[2]["machines"].as_array().unwrap().len(),
        2,
        "{}",
        all[2]
    );
    let here = place.start_with(&work, "Penguins").await;
    let there = place.start_at(&second, &work, "Seals").await;
    let who = "claude: WHO";
    for (session, account) in [(&here, "tower"), (&there, "attic")] {
        place.said(session, 1).await;
        place.prompt(session, who).await;
        place.hears(session, &format!("{account} heard")).await;
    }

    // Later machines on that computer need no other sign-in.
    let mut new = place.new_session(&work, who);
    new["machineId"] = json!(id(&second.add_machine(home, "alpine:3.20").await));
    let added = done(riley.post("/sessions", new).await).await;
    let on_new = format!("/sessions/{}", added["id"].as_str().unwrap());
    place.hears(&on_new, "attic heard").await;

    // Only the login on Tower reached its limit, and only what uses that has to stay with it.
    place.prompt(&here, "claude: LIMIT 3600").await;
    let reason = place.stopped_because(&here).await;
    assert!(reason.contains("has reached its limit until"), "{reason}");
    let limited: Vec<_> = logins(home, PLANS)
        .await
        .into_iter()
        .filter(|(_, login)| login["limitedUntil"].is_string())
        .map(|(machine, login)| (machine, login["id"].clone()))
        .collect();
    assert_eq!(limited, [("Linux containers".into(), json!(work))]);
    let choose = async |session: &str, plan: &str, seen: i32| {
        let chosen = json!({ "aiConnectionId": plan, "model": "opus", "choices": seen });
        let path = format!("{session}/ai-connection");
        riley.by_device(&path, chosen).await
    };
    let refusal = refused(choose(&here, &private, 0).await, StatusCode::CONFLICT).await;
    assert!(refusal.contains("to another Claude plan"), "{refusal}");
    done(choose(&there, &extra, 0).await).await;
    place.prompt(&there, who).await;
    place.hears(&there, "extra heard").await;
    done(choose(&there, &work, 1).await).await;

    // Riley signs in again in the attic, and meanwhile signs out on Tower.
    let path = format!("{PLANS}/{work}");
    let again = json!({ "machineId": id(&second.machine) });
    done(riley.post(&format!("{path}/start"), again).await).await;
    let mut page = place.open_sign_in_at(&second, &work).await;
    let running = format!("{path}/sign-in");
    let several = refused(riley.get(&running).await, StatusCode::CONFLICT).await;
    assert!(several.contains("on several computers"), "{several}");
    let is_running =
        async |at: &str| riley.json(&format!("{running}{at}")).await["running"].clone();
    assert_eq!(is_running(&second.query()).await, true);
    sign_out(home, &path, &home.machine).await;
    let gone = |all: &Value| {
        let all = all.as_array().unwrap().iter();
        all.filter(|one| one["id"] == *work).count() == 1
    };
    riley.wait_within(PATIENCE, LOGINS, gone).await;
    let reason = place.stopped_because(&here).await;
    assert!(reason.contains("Choose another"), "{reason}");
    // Now it is clear which one is meant.
    assert_eq!(is_running("").await, true);
    page.type_in(riley, "right-again\r").await;
    assert_eq!(page.end().await, Some(json!({ "exit": 0 })));
    place.prompt(&there, who).await;
    place.hears(&there, "again heard").await;
    let alone = riley
        .post(&format!("{path}/own"), json!({ "name": "Mine" }))
        .await;
    let reason = refused(alone, StatusCode::CONFLICT).await;
    assert!(reason.contains("the only computer"), "{reason}");

    // Nobody can compare these, so the server believes Riley that they are the same account.
    let into = json!({ "into": work });
    done(
        riley
            .post(&format!("{PLANS}/{private}/together"), into)
            .await,
    )
    .await;
    let mut both = logins(home, PLANS).await;
    both.retain(|(_, login)| login["id"] == *work);
    assert_eq!(both.len(), 2, "{both:?}");
    let here = place.start_with(&work, "Penguins again").await;
    place.said(&here, 1).await;
    place.prompt(&here, who).await;
    place.hears(&here, "home heard").await;
}

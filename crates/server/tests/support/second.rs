//! A second host, for what people have on several.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Child;

use super::{
    browser::{add_machine, done, person, set_access},
    home::{Home, id},
    left,
    worker::{TestHost, running_host},
};

/// Another host of Alex's, with a machine that Riley may use.
pub struct Second {
    pub host: String,
    /// Where Alex changes that machine.
    pub settings: String,
    pub machine: String,
    pub files: TestHost,
    worker: Child,
}

impl Second {
    /// Its worker has the same settings as the one from before.
    pub async fn new(home: &Home, image: &str) -> Self {
        let Home { server, alex, .. } = home;
        let settings = home.worker_files.settings.clone();
        let settings: Vec<_> = settings.iter().map(|(a, b)| (&**a, &**b)).collect();
        let (host, files, worker) = running_host(server, alex, "Attic", &settings).await;
        let settings = add_machine(alex, &host, "Attic containers", "linux").await;
        home.use_image_for(&settings, image).await;
        let second = Self {
            machine: format!("/machines/{}", id(&settings)),
            host,
            settings,
            files,
            worker,
        };
        second.let_in(home, true).await;
        second
    }

    pub async fn let_in(&self, home: &Home, granted: bool) {
        let riley = person(&home.alex, "riley").await;
        set_access(&home.alex, &self.settings, &riley, granted).await;
    }

    /// Another machine there that Riley may use. Returns the path that they see.
    pub async fn add_machine(&self, home: &Home, image: &str) -> String {
        let settings = add_machine(&home.alex, &self.host, "Attic tools", "linux").await;
        home.use_image_for(&settings, image).await;
        let riley = person(&home.alex, "riley").await;
        set_access(&home.alex, &settings, &riley, true).await;
        format!("/machines/{}", id(&settings))
    }

    pub async fn go_offline(&mut self, home: &Home) {
        self.worker.kill().await.unwrap();
        home.alex.wait_until_online(&self.host, false).await;
    }

    pub async fn come_back(&mut self, home: &Home) {
        (self.worker, self.files.log) = self.files.run_logged();
        home.alex.wait_until_online(&self.host, true).await;
    }

    /// Has a plan with a login on each host, as if Riley had signed in to it on both. The second
    /// login came with a plan of its own, which only had that.
    pub async fn join(home: &Home, plan: &str, other: &str) {
        let join = format!(
            "BEGIN;
             UPDATE plan_logins SET plan_id = '{plan}' WHERE plan_id = '{other}';
             DELETE FROM ai_connections WHERE id = '{other}';
             COMMIT"
        );
        home.database.run(&join).await;
    }

    /// What a request says that means this computer.
    pub fn query(&self) -> String {
        format!("?machineId={}", id(&self.machine))
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        let _ = self.worker.start_kill();
        std::thread::sleep(Duration::from_millis(200));
        left::remove_all(id(&self.host));
    }
}

/// How each login of the person's plans looks, by the machine that it is for.
pub async fn logins(home: &Home, plans: &str) -> Vec<(String, Value)> {
    let all = home.riley.json(&format!("{plans}?byComputer=true")).await;
    let all = all.as_array().unwrap().iter();
    all.map(|login| {
        let machine = login["machines"][0]["name"].as_str().unwrap_or_default();
        (machine.to_owned(), login.clone())
    })
    .collect()
}

/// Signs out of a plan on one computer.
pub async fn sign_out(home: &Home, plan: &str, machine: &str) {
    let path = format!("{plan}?machineId={}", id(machine));
    assert_eq!(done(home.riley.delete(&path).await).await, json!(null));
}

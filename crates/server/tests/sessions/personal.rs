//! Sessions that share the personal sandbox of their owner.

use super::*;

impl Home {
    /// Riley's personal sandbox, which they may have already.
    async fn set_up_machine(&self) -> String {
        let path = format!("{}/set-up", self.machine);
        let made = done(self.riley.post(&path, Value::Null).await).await;
        format!("/sandboxes/{}", made["id"].as_str().unwrap())
    }
}

#[tokio::test]
async fn a_person_sets_up_a_machine_once() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let before = home.riley.json(&home.machine).await;
    assert_eq!(before["personal"], json!([]));

    // Also if they ask twice at once.
    let (one, other) = tokio::join!(home.set_up_machine(), home.set_up_machine());
    assert_eq!(one, other);
    assert_eq!(home.set_up_machine().await, one);
    let sandbox = home.wait_until(&one, "running").await;
    assert_eq!(sandbox["personal"], true);
    let theirs = format!("{}/sandboxes", home.machine);
    assert_eq!(home.riley.json(&theirs).await.as_array().unwrap().len(), 1);
    let known = json!([{ "id": id(&one), "unavailable": null }]);
    assert_eq!(home.riley.json(&home.machine).await["personal"], known);
    assert_eq!(home.riley.json("/machines").await[0]["personal"], known);

    // Others are only for one purpose, and don't count.
    let own = home.create("Try").await;
    assert_eq!(home.riley.json(&own).await["personal"], false);
    assert_eq!(home.riley.json(&home.machine).await["personal"], known);

    // Alex may not use this machine, and learns nothing from trying.
    let path = format!("{}/set-up", home.machine);
    let answer = home.alex.post(&path, Value::Null).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
}

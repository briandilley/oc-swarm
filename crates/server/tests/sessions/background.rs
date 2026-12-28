//! Commands that go on in the background after the turn that started them.

use super::{sleeping::said, *};

/// OpenCode moves what takes too long to the background, and tells the agent once it ends.
#[tokio::test]
async fn an_agent_hears_of_a_command_that_took_long() {
    let place = Place::new().await;
    let work = "write: word say: Went on
        slow: until [ -e go ]; do sleep 0.1; done; rm go; cat word
        say: Waiting";
    let work: Vec<_> = work.lines().map(str::trim).collect();
    let session = place.start(&work.join("\n")).await;
    let sandbox = place.sandbox(&session).await;
    let entries = allowed_turn(&place, &session, 0).await;
    assert_eq!(said(&entries), ["Waiting"]);
    let after = last_number(&entries);
    place.home.inside(&sandbox, "touch /workspace/go").await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Went on"]);
    let after = last_number(&entries);

    // Nobody does anything for longer than a daemon stays without work.
    let work = work[1..].join("\n");
    place.prompt(&session, &work).await;
    let entries = allowed_turn(&place, &session, after).await;
    let after = last_number(&entries);
    let idle = "UPDATE sessions SET active_at = now() - interval '20 minutes'";
    place.home.database.run(idle).await;
    for _ in 0..25 {
        let daemon = place.daemon().await;
        let runs = docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await;
        assert_eq!(runs, "true", "its daemon stopped, and ended the command");
        sleep(Duration::from_secs(1)).await;
    }
    place.home.inside(&sandbox, "touch /workspace/go").await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Went on"]);
}

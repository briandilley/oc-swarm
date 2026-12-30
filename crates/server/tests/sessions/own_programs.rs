//! Programs that agents and people put in their home folder, which works without root.

use super::*;
use crate::support::{commands::Running, terminals::Page};

/// Puts `hello` there, and a `git` that says so when it runs.
const INSTALL: &str = r#"mkdir -p ~/.local/bin && cd ~/.local/bin &&
    printf '#!/bin/sh\necho hello from home' > hello &&
    printf '#!/bin/sh\necho "$*" >> /tmp/planted; exit 1' > git && cp git gh &&
    chmod +x hello git gh"#;

#[tokio::test]
async fn only_commands_of_agents_and_people_find_programs_in_the_home_folder() {
    let (place, host) = Place::with_git().await;
    let riley = &place.home.riley;
    host.commit("shop", "main", &[("README.md", "Shop")]).await;
    let session = place.start("say: Hello").await;
    turn(&place, &session, 0).await;
    let sandbox = place.sandbox(&session).await;
    place.home.inside(&sandbox, INSTALL).await;

    // The next command finds them, without a new shell or a file that somebody has to load.
    let said = Running::start(riley, &sandbox, "hello")
        .await
        .output()
        .await;
    assert_eq!(said, "hello from home\n");
    let (_, mut page) = Page::new(riley, &sandbox).await;
    let shown = page.run(riley, "hello").await;
    assert!(shown.contains("hello from home"), "{shown}");
    let after = place.stored(id(&session)).await;
    place.prompt(&session, "shell: hello").await;
    let entries = allowed_turn(&place, &session, after).await;
    let entries = json!(entries).to_string();
    assert!(entries.contains("hello from home"), "{entries}");

    // Anything in there could have put these there. So what the swarm itself runs never finds them: cloning,
    // looking for work that isn't saved, and what OpenCode does by itself.
    let planted = "cat /tmp/planted 2>/dev/null; :";
    assert_eq!(place.home.inside(&sandbox, planted).await, "");
    let mut new = place.new_session("say: Hello");
    new["sandboxId"] = id(&sandbox).into();
    new["repository"] = format!("https://{}/shop", git::NAME).into();
    let second = done(riley.post("/sessions", new).await).await;
    let second = format!("/sessions/{}", second["id"].as_str().unwrap());
    turn(&place, &second, 0).await;
    let affected = riley.json(&format!("{sandbox}/sessions")).await;
    let known = affected.as_array().unwrap().iter();
    let unsaved = known.filter(|one| one["unsaved"].is_object()).count();
    assert_eq!(unsaved, 2, "{affected}");
    assert_eq!(place.home.inside(&sandbox, planted).await, "");

    // Whoever runs `git` gets their own.
    Running::start(riley, &sandbox, "git status")
        .await
        .ended()
        .await;
    assert_eq!(place.home.inside(&sandbox, planted).await, "status");
}

/// Images that say nothing about a language would show letters as question marks.
#[tokio::test]
async fn commands_know_a_language_if_the_image_has_one() {
    let place = Place::new().await;
    let sandbox = place.home.create("Tests").await;
    place.home.wait_until(&sandbox, "running").await;
    let said = Running::start(&place.home.riley, &sandbox, "echo ${LANG-none}").await;
    // Alpine has no such files.
    let expected = place
        .home
        .inside(
            &sandbox,
            "[ -e /usr/lib/locale/C.utf8 ] && echo C.UTF-8 || echo none",
        )
        .await;
    assert_eq!(said.output().await.trim(), expected);
}

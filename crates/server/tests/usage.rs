//! What administrators see of people's usage. `sessions.rs` tests how it is counted.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    TestDatabase,
    browser::{Browser, add_machine, invite, person, refused, set_up},
    worker::add_host,
};

const DAYS: &str = "days=30";

/// The day where it is latest on earth, which is the first one that isn't over everywhere.
const TODAY: &str = "(now() AT TIME ZONE 'Etc/GMT+12')::date";

/// Adds usage of someone, some days ago. The rest is like in the table.
async fn used(database: &TestDatabase, who: &str, ago: i32, values: &str) {
    database
        .run(&format!(
            "INSERT INTO usage (user_id, day, provider, model, answers, unfinished, input, output,
                 reasoning, cache_read, cache_write, cost, unpriced, session_id, connection_id)
             SELECT id, {TODAY} - {ago}, {values}, NULL, gen_random_uuid() FROM users
             WHERE username = '{who}'"
        ))
        .await;
}

async fn total(alex: &Browser, who: &str) -> Value {
    let everyone = alex.json(&format!("/people/usage?{DAYS}")).await;
    let mut everyone = everyone.as_array().unwrap().iter();
    everyone.find(|one| one["username"] == who).unwrap().clone()
}

#[tokio::test]
async fn administrators_and_their_owner_see_the_same_totals() {
    let (database, server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    let sonnet = "'openrouter', 'sonnet', 2, 1, 100, 20, 5, 7, 3, 0.5, false";
    used(&database, "riley", 1, sonnet).await;
    // The same model with another connection, which isn't said.
    used(&database, "riley", 1, sonnet).await;
    used(
        &database,
        "riley",
        30,
        "'claude-plan', 'opus', 1, 0, 10, 5, 0, 0, 0, NULL, false",
    )
    .await;
    let own = "'compatible', 'secret-project-model', 1, 0, 1, 1, 0, 0, 0, NULL, true";
    used(&database, "riley", 2, own).await;
    used(
        &database,
        "riley",
        2,
        "NULL, 'lost-model', 1, 0, 1, 1, 0, 0, 0, NULL, true",
    )
    .await;
    // Not today, not longer ago, and not that an answer ended early.
    used(
        &database,
        "riley",
        0,
        "'openai', 'today', 1, 0, 1, 1, 0, 0, 0, NULL, true",
    )
    .await;
    used(
        &database,
        "riley",
        31,
        "'openai', 'before', 1, 0, 1, 1, 0, 0, 0, NULL, true",
    )
    .await;
    used(
        &database,
        "riley",
        3,
        "'openai', 'stopped', 0, 1, 0, 0, 0, 0, 0, NULL, false",
    )
    .await;
    used(
        &database,
        "alex",
        1,
        "'openai', 'alexs-model', 1, 0, 9, 9, 0, 0, 0, 1, false",
    )
    .await;

    let theirs = format!("{riley_path}/usage?{DAYS}");
    let seen = alex.json(&theirs).await;
    let shown = riley.json(&format!("/usage/shown?{DAYS}")).await;
    assert_eq!(seen, shown);
    let day = |ago: i32| format!("SELECT ({TODAY} - {ago})::text");
    let day = async |ago| database.text(&day(ago)).await;
    let rest = |cost: Value, unpriced: bool, tokens: [i64; 5]| {
        let [input, output, reasoning, read, write] = tokens;
        json!({
            "input": input, "output": output, "reasoning": reasoning, "cacheRead": read,
            "cacheWrite": write, "cost": cost, "unpriced": unpriced
        })
    };
    let row = |day: String, service: &str, model: Value, mut rest: Value| {
        rest["day"] = day.into();
        rest["service"] = service.into();
        rest["model"] = model;
        rest
    };
    let expected = json!({
        "from": day(30).await, "to": day(1).await, "timeZone": "UTC",
        "days": [
            row(day(1).await, "openrouter", "sonnet".into(), rest(json!(1.0), false, [200, 40, 10, 14, 6])),
            row(day(2).await, "other", Value::Null, rest(Value::Null, true, [1, 1, 0, 0, 0])),
            row(day(2).await, "unknown", Value::Null, rest(Value::Null, true, [1, 1, 0, 0, 0])),
            row(day(30).await, "claude-plan", "opus".into(), rest(Value::Null, false, [10, 5, 0, 0, 0])),
        ]
    });
    assert_eq!(seen, expected);
    let mut line = rest(json!(1.0), true, [212, 47, 10, 14, 6]);
    line["id"] = riley_path.rsplit('/').next().unwrap().into();
    line["username"] = "riley".into();
    assert_eq!(total(&alex, "riley").await, line);

    // Choosing another time zone shows no day that isn't over in the old one.
    used(
        &database,
        "riley",
        -1,
        "'openai', 'tomorrow', 1, 0, 1, 1, 0, 0, 0, NULL, true",
    )
    .await;
    for zone in ["Pacific/Kiritimati", "Pacific/Pago_Pago", "UTC"] {
        let choose = format!("UPDATE installation SET time_zone = '{zone}'");
        database.run(&choose).await;
        let shown = alex.json(&theirs).await;
        assert_eq!(shown["days"], expected["days"], "{zone}");
        assert_eq!(shown["to"], expected["to"], "{zone}");
    }

    // Riley sees nobody else, and can't ask about them.
    let everyone = riley.get(&format!("/people/usage?{DAYS}")).await;
    refused(everyone, StatusCode::FORBIDDEN).await;
    let alexs = person(&alex, "alex").await;
    for path in [alexs, riley_path] {
        let answer = riley.get(&format!("{path}/usage?{DAYS}")).await;
        refused(answer, StatusCode::FORBIDDEN).await;
    }
    assert!(!shown.to_string().contains("alexs-model"));
    let nobody = "/people/00000000-0000-0000-0000-000000000000/usage?days=30";
    refused(alex.get(nobody).await, StatusCode::NOT_FOUND).await;
    for days in ["0", "91", "-1", "x"] {
        let answer = alex.get(&format!("/people/usage?days={days}")).await;
        assert!(answer.status().is_client_error(), "{days}");
    }
}

#[tokio::test]
async fn faked_numbers_only_spoil_their_own_line() {
    let (database, server, alex) = set_up().await;
    let (riley_path, _riley) = invite(&server, &alex, "riley").await;
    used(
        &database,
        "alex",
        1,
        "'openai', 'gpt', 1, 0, 9, 8, 7, 6, 5, 1, false",
    )
    .await;
    let honest = total(&alex, "alex").await;
    // More than a page can show exactly, and more than fits when it is added up.
    let largest = i64::MAX;
    for ago in 1..=30 {
        let values = format!(
            "'openai', 'gpt', 1, 0, {largest}, {largest}, {largest}, {largest}, {largest}, 1e300, false"
        );
        used(&database, "riley", ago, &values).await;
        used(&database, "riley", ago, &values).await;
    }
    // Thousands of models, with names that a page can't show well.
    database
        .run(&format!(
            "INSERT INTO usage (user_id, day, provider, model, answers, unfinished, input, output,
                 reasoning, cache_read, cache_write, unpriced)
             SELECT id, {TODAY} - ago, 'openrouter',
                 CASE n % 3 WHEN 0 THEN repeat('x', 200) || n WHEN 1 THEN E'\\u202E' || n
                     ELSE 'model-' || n END, 1, 0, n, 0, 0, 0, 0, true
             FROM users, generate_series(1, 300) n, generate_series(1, 30) ago
             WHERE username = 'riley'"
        ))
        .await;
    assert_eq!(total(&alex, "alex").await, honest);
    let riley = total(&alex, "riley").await;
    let exact = (1i64 << 53) - 1;
    for kind in ["input", "output", "reasoning", "cacheRead", "cacheWrite"] {
        assert_eq!(riley[kind], exact, "{kind}");
    }
    assert!(riley["cost"].is_number());
    let seen = alex.json(&format!("{riley_path}/usage?{DAYS}")).await;
    let days = seen["days"].as_array().unwrap();
    assert!(days.len() <= 30 * 21, "{}", days.len());
    assert!(!seen.to_string().contains("xxx"));
    // The rest is still there, without names.
    let nameless = days.iter().filter(|day| day["model"].is_null()).count();
    assert_eq!(nameless, 30);
}

#[tokio::test]
async fn administrators_learn_nothing_about_sessions() {
    let (database, server, alex) = set_up().await;
    let (riley_path, _riley) = invite(&server, &alex, "riley").await;
    let host = add_host(&alex, "Tower").await;
    let machine = add_machine(&alex, &host, "Linux containers", "linux").await;
    let machine_id = machine.rsplit('/').next().unwrap();
    // Two sessions with everything that nobody else may learn.
    let secrets = [
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
        "Hide the birthday present",
        "https://git.example/surprise",
        "Riley's own key",
        "33333333-3333-4333-8333-333333333333",
        "present-model",
        "http://10.0.0.7/v1",
    ];
    let [
        one,
        two,
        title,
        repository,
        name,
        connection,
        model,
        address,
    ] = secrets;
    database
        .run(&format!(
            "INSERT INTO ai_connections (id, owner_id, name, provider, address, api_key)
                 SELECT '{connection}', id, $${name}$$, 'compatible', '{address}', 'x' FROM users
                 WHERE username = 'riley';
             INSERT INTO sessions (id, owner_id, machine_id, machine_name, ai_connection_id, model, title, repository, clone)
                 SELECT session::uuid, id, '{machine_id}', 'Linux', '{connection}', '{model}', '{title}',
                     '{repository}', 'done'
                 FROM users, unnest(ARRAY['{one}', '{two}']) AS session WHERE username = 'riley';
             INSERT INTO usage (user_id, session_id, day, connection_id, provider, model, answers,
                     unfinished, input, output, reasoning, cache_read, cache_write, unpriced)
                 SELECT owner_id, id, {TODAY} - 1, ai_connection_id, 'compatible', model, 4711,
                     4712, 10, 10, 0, 0, 0, true FROM sessions;
             INSERT INTO usage_activity (user_id, session_id, day, worked, waited, tools_ran)
                 SELECT owner_id, id, {TODAY} - 1, 4713, 4714, 4715 FROM sessions"
        ))
        .await;
    let mut paths: Vec<String> = [
        "/status",
        "/machines",
        "/hosts",
        "/people",
        "/groups",
        "/audit",
        "/sessions",
        "/ai-connections",
        "/claude-plans",
        "/sign-ins",
    ]
    .map(String::from)
    .into();
    paths.extend([
        host.clone(),
        machine.clone(),
        riley_path.clone(),
        format!("/people/usage?{DAYS}"),
        format!("{riley_path}/usage?{DAYS}"),
        format!("/usage/shown?{DAYS}"),
    ]);
    let counts = ["4711", "9422", "4712", "9424", "4713", "4714", "4715"];
    for path in paths {
        let answer = alex.get(&path).await;
        assert_eq!(answer.status(), StatusCode::OK, "{path}");
        let text = answer.text().await.unwrap();
        for secret in secrets.iter().chain(&counts) {
            assert!(!text.contains(secret), "{path} says {secret}: {text}");
        }
    }
    // Both sessions are one line.
    let seen = alex.json(&format!("{riley_path}/usage?{DAYS}")).await;
    let days = seen["days"].as_array().unwrap();
    assert_eq!(days.len(), 1);
    let mut fields: Vec<_> = days[0].as_object().unwrap().keys().cloned().collect();
    fields.sort();
    let allowed = [
        "cacheRead",
        "cacheWrite",
        "cost",
        "day",
        "input",
        "model",
        "output",
        "reasoning",
        "service",
        "unpriced",
    ];
    assert_eq!(fields, allowed);
    assert_eq!(days[0]["service"], "other");
    assert_eq!(days[0]["input"], 20);
}

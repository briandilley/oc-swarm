//! Every route of the server, and whose IDs each of them takes. The server itself says which there
//! are, so a new one fails here until someone has said that.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use reqwest::Method;

/// For everyone, also without a sign-in. Those with a secret in them need that instead.
pub const OPEN: &[&str] = &[
    "GET /live",
    "GET /ready",
    // Hosts prove who they are after they connect.
    "GET /worker",
    // Where GitHub sends people back to. Without a sign-in, they only lead to a page.
    "GET /git/created",
    "GET /bots/created",
    "GET /bots/allowed",
    // For the owner of an organization, with the secret of a link.
    "GET /api/bot-app/{link}",
    "POST /api/bot-app/{link}",
    "GET /git/allowed",
    "GET /git/installed",
    // The same for the sign-in provider.
    "GET /sign-in/provider",
    "GET /api/status",
    "GET /api/setup/{link}",
    "POST /api/setup/{link}",
    "POST /api/setup/{link}/passkey/start",
    "POST /api/setup/{link}/passkey",
    "POST /api/setup/{link}/provider/start",
    // With the cookie of a browser that had such a link, see `accounts.rs`.
    "GET /api/setup-account",
    "POST /api/setup-account",
    "POST /api/sign-in",
    "POST /api/sign-in/passkey/start",
    "POST /api/sign-in/passkey",
    "POST /api/sign-in/provider/start",
    "POST /api/device/start",
    "POST /api/device/token",
    // At the ports for previews, with the secret of a link.
    "GET /.swarm-preview/open/{link}",
    "GET /.swarm-preview/enter/{link}",
];

/// These only know whoever asks, and take no ID.
pub const OWN: &[&str] = &[
    "GET /api/agent-models",
    "GET /api/ai-connections",
    "POST /api/ai-connections",
    "GET /api/bots",
    "GET /api/bots/sessions",
    "POST /api/bots",
    "GET /api/chatgpt-plans",
    "GET /api/chatgpt-sign-outs",
    "GET /api/claude-plans",
    "GET /api/delegations",
    "POST /api/confirm",
    "POST /api/confirm/passkey",
    "POST /api/confirm/passkey/start",
    "POST /api/confirm/provider/start",
    "POST /api/device-requests/answer",
    "POST /api/device-requests/find",
    "GET /api/git-connections",
    "POST /api/git-connections",
    // Only their own code, and an account of their own.
    "GET /api/git-connections/new",
    "POST /api/git-connections/new",
    "DELETE /api/git-connections/new",
    // Which account someone came back with goes by a cookie, see `accounts.rs`.
    "GET /api/linked-account",
    "POST /api/linked-account",
    "DELETE /api/linked-account",
    "POST /api/linked-account/start",
    "GET /api/long-work-hours",
    "POST /api/long-work-hours",
    "GET /api/machines",
    "GET /api/new-sessions",
    "POST /api/new-sessions",
    "POST /api/passkeys",
    // Why the person's own phones wait, and their codes. Whose code an answer is about goes by the
    // browser that made it. What phones themselves may do is in `phones/routes.rs`.
    "GET /api/phones",
    "GET /api/phones/code",
    "POST /api/phones/code",
    "POST /api/phones/code/answer",
    "POST /api/passkeys/start",
    "PUT /api/password",
    "DELETE /api/password",
    "GET /api/previews",
    "GET /api/previews/web-socket",
    "GET /api/shared-previews",
    // Meant for other people, whoever has the secret of a link. `previews.rs` tries what they get.
    "GET /api/preview-links/{link}",
    "POST /api/preview-links/{link}",
    "GET /api/sandboxes",
    "GET /api/sessions",
    "GET /api/sessions/missing",
    "GET /api/shared-models",
    "GET /api/shared-tools",
    "GET /api/shared-tools/calls",
    "GET /api/sign-ins",
    "POST /api/sign-out",
    "GET /api/usage?days=30",
    "GET /api/usage/export?days=30",
    "GET /api/usage/shown?days=30",
    "GET /api/ways-to-sign-in",
    "GET /api/device/ai-connections",
    "GET /api/device/bots/sessions",
    "GET /api/device/chatgpt-plans",
    "GET /api/device/claude-plans",
    "GET /api/device/delegations",
    "GET /api/device/git-connections",
    "GET /api/device/git-connections/new",
    "POST /api/device/git-connections/new",
    "DELETE /api/device/git-connections/new",
    "GET /api/device/long-work",
    "GET /api/device/machines",
    "GET /api/device/questions",
    "GET /api/device/sessions",
    "GET /api/device/shared-models",
    "GET /api/device/shared-tools",
    "GET /api/device/version",
    "GET /api/device/new-sessions",
    "POST /api/device/new-sessions",
    "POST /api/device/shared-models/api/chat",
    "POST /api/device/shared-models/v1/chat/completions",
    "POST /api/device/shared-models/v1/messages",
    "POST /api/device/shared-models/v1/responses",
    "POST /api/device/sign-out",
];

/// For people who may add model servers. These take no ID.
pub const MODEL_ADDERS: &[&str] = &[
    "GET /api/model-audiences",
    "GET /api/model-hosts",
    "GET /api/model-servers",
    "POST /api/model-servers",
];

pub const ADMINISTRATORS: &[&str] = &[
    "GET /api/agent-text",
    "PUT /api/agent-text",
    "POST /api/agent-text/preview",
    "GET /api/all-bots",
    "DELETE /api/all-bots/{bot}",
    "PUT /api/all-bots/{bot}/stopped",
    "GET /api/audit",
    "GET /api/groups",
    "POST /api/groups",
    "GET /api/groups/{group}",
    "PATCH /api/groups/{group}",
    "DELETE /api/groups/{group}",
    "PUT /api/groups/{group}/members/{person}",
    "DELETE /api/groups/{group}/members/{person}",
    "GET /api/hosts",
    "POST /api/hosts",
    "GET /api/hosts/{host}",
    "PATCH /api/hosts/{host}",
    "DELETE /api/hosts/{host}",
    "POST /api/hosts/{host}/code",
    "POST /api/hosts/{host}/delete-unowned",
    "PUT /api/hosts/{host}/direct",
    "DELETE /api/hosts/{host}/direct",
    "POST /api/hosts/{host}/machines",
    "GET /api/hosts/{host}/machines/{settings}",
    "PATCH /api/hosts/{host}/machines/{settings}",
    "DELETE /api/hosts/{host}/machines/{settings}",
    "GET /api/hosts/{host}/machines/{settings}/agent-text",
    "PUT /api/hosts/{host}/machines/{settings}/agent-text",
    "POST /api/hosts/{host}/machines/{settings}/setup",
    "POST /api/hosts/{host}/machines/{settings}/setup/keep",
    "PUT /api/hosts/{host}/machines/{settings}/access/{holder}",
    "DELETE /api/hosts/{host}/machines/{settings}/access/{holder}",
    "PUT /api/hosts/{host}/machines/{settings}/exceptions/{person}",
    "DELETE /api/hosts/{host}/machines/{settings}/exceptions/{person}",
    "GET /api/hosts/{host}/model-addresses",
    "POST /api/hosts/{host}/model-addresses",
    "DELETE /api/hosts/{host}/model-addresses/{address}",
    "POST /api/hosts/{host}/revoke",
    "POST /api/open",
    "GET /api/people",
    "POST /api/people",
    "GET /api/people/usage?days=30",
    "GET /api/people/{person}",
    "PATCH /api/people/{person}",
    "DELETE /api/people/{person}",
    "POST /api/people/{person}/link",
    "DELETE /api/people/{person}/link",
    "GET /api/people/{person}/shares",
    "GET /api/people/{person}/usage?days=30",
    "GET /api/phones/notifications",
    "PATCH /api/phones/notifications",
    "GET /api/phones/unencrypted",
    "PATCH /api/phones/unencrypted",
    "GET /api/programs",
    "POST /api/programs/back",
    "POST /api/programs/look",
    "PUT /api/programs/looking",
    "POST /api/programs/try",
    "DELETE /api/programs/try/{build}",
    "POST /api/programs/use",
    "POST /api/hosts/{host}/program/retry",
    "GET /api/sign-in-provider",
    "POST /api/sign-in-provider",
    "PATCH /api/sign-in-provider",
    "DELETE /api/sign-in-provider",
];

const TITLE: &str = r#"{"name":"Mine now"}"#;
const SIZE: &str = r#"{"size":{"columns":80,"rows":24}}"#;
const SHOW: &str = r#"{"size":{"columns":80,"rows":24},"page":"mine","again":false}"#;
const PORT: &str = r#"{"port":3000}"#;
const PROMPT: &str = r#"{"text":"say: Mine","files":["{file}"]}"#;
const WRITE: &str = r#"{"text":"say: Mine"}"#;
const SESSION: &str = r#"{"machineId":"{machine}","sandboxId":"{sandbox}",
    "aiConnectionId":"{ai}","model":"test-model","text":"say: Mine","files":["{file}"]}"#;
const CLONE: &str = r#"{"machineId":"{machine}","gitConnectionId":"{git}","aiConnectionId":"{ai}",
    "model":"test-model","text":"say: Mine","repository":"https://github.com/hidden/fish"}"#;
const CLONE_AS: &str = r#"{"machineId":"{machine}","sandboxId":"{sandbox}","gitAccountId":"{git}",
    "aiConnectionId":"{ai}","model":"test-model","text":"say: Mine",
    "repository":"https://github.com/hidden/fish"}"#;
const REPOSITORY: &str = r#"{"repository":"https://github.com/hidden/fish","sandbox":"{sandbox}",
    "machine":"{machine}"}"#;
const BRANCHES: &str = r#"{"repository":"https://github.com/hidden/fish","account":"{git}"}"#;
const PLAN: &str = r#"{"id":"3b6ff0d2-5d3c-4b9e-9f0e-0c9c56e8a111","delegationId":"{plan}",
    "chat":"mine","tasks":[{"title":"Mine","brief":"say: Mine","machineId":"{machine}",
    "sandboxId":"{sandbox}","aiConnectionId":"{ai}","model":"test-model",
    "tools":[{"device":"{laptop}","server":"{shared}"}]}]}"#;
// The same with shared models, which have one connection for each person.
const SHARED: &str = r#"{"machineId":"{machine}","sandboxId":"{sandbox}",
    "aiConnectionId":"{agents}","model":"{model}","text":"answer"}"#;
const PLAN_SHARED: &str = r#"{"id":"3b6ff0d2-5d3c-4b9e-9f0e-0c9c56e8a112","chat":"mine",
    "tasks":[{"title":"Mine","brief":"answer","machineId":"{machine}",
    "aiConnectionId":"{agents}","model":"{model}"}]}"#;
const CHOOSE_SHARED: &str = r#"{"aiConnectionId":"{agents}","model":"{model}"}"#;
const ON_MACHINE: &str = r#"{"machineId":"{machine}"}"#;
const APPROVE: &str = r#"{"version":1,"hours":1,"messages":0}"#;
const CHOOSE: &str = r#"{"aiConnectionId":"{ai}","model":"other-model"}"#;
const ALONE: &str = r#"{"withoutAsking":true,"read":[{"part":"general","version":1}]}"#;
const MODEL: &str = r#"{"name":"Mine","model":"small","protocol":"chat-completions",
    "context":8192,"longestAnswer":1024,"tools":true,"pictures":false,"mostRequests":null}"#;
const SERVER: &str = r#"{"name":"Mine","address":"http://192.168.1.9:8000","mostRequests":1}"#;

/// These take IDs that belong to someone, in the path or the body, which comes second. Each name in
/// braces is one that both people have, see [`super::Work`]. Only `{me}` is always whoever asks,
/// because everyone who may add models sees with whom they can share those.
pub const THEIRS: &[(&str, &str)] = &[
    ("DELETE /api/phones/files/{note}", ""),
    ("GET /api/delegations/{plan}", ""),
    ("POST /api/delegations/{plan}/approve", APPROVE),
    ("POST /api/delegations/{plan}/end", "{}"),
    // Its tasks and versions have IDs too, which lead nowhere.
    ("GET /api/delegations/{task}", ""),
    ("GET /api/delegations/{version}", ""),
    ("GET /api/delegations/{row}", ""),
    ("POST /api/delegations/{task}/approve", APPROVE),
    ("POST /api/delegations/{version}/approve", APPROVE),
    ("POST /api/delegations/{row}/approve", APPROVE),
    ("GET /api/device/delegations/{plan}", ""),
    ("POST /api/device/delegations/{plan}/approve", APPROVE),
    (
        "POST /api/device/delegations/{plan}/end",
        r#"{"byAgent":true}"#,
    ),
    ("POST /api/device/delegations", PLAN),
    ("POST /api/device/delegations", PLAN_SHARED),
    ("GET /api/bots/sessions?bot={bot}", ""),
    ("GET /api/device/bots/sessions?bot={bot}", ""),
    ("GET /api/bots/{bot}", ""),
    ("PATCH /api/bots/{bot}", r#"{"instructions":"Mine"}"#),
    ("PATCH /api/bots/{bot}", ON_MACHINE),
    (
        "PATCH /api/bots/{bot}",
        r#"{"model":{"aiConnectionId":"{botai}","name":"mine"}}"#,
    ),
    ("DELETE /api/bots/{bot}", ""),
    (
        "PUT /api/bots/{bot}/secrets",
        r#"{"secrets":{"app":"xapp-mine","bot":"xoxb-mine"}}"#,
    ),
    ("POST /api/bots/{bot}/code", ""),
    ("DELETE /api/bots/{bot}/code", ""),
    ("PUT /api/bots/{bot}/account", r#"{"account":"U1"}"#),
    ("GET /api/bots/{bot}/people", ""),
    ("GET /api/bots/{bot}/roles", ""),
    ("GET /api/bots/{bot}/channels", ""),
    ("GET /api/bots/{bot}/channels/{channel}", ""),
    ("PUT /api/bots/{bot}/guests/channel/C1", "{}"),
    ("DELETE /api/bots/{bot}/guests/channel/{channel}", ""),
    ("GET /api/bots/{bot}/ai-connections", ""),
    (
        "POST /api/bots/{bot}/ai-connections",
        r#"{"name":"Mine","provider":"openai","key":"mine"}"#,
    ),
    ("DELETE /api/bots/{bot}/ai-connections/{botai}", ""),
    ("GET /api/bots/{bot}/ai-connections/{botai}/models", ""),
    // The bot's own models are nothing for its owner, and the other way round.
    ("GET /api/bots/{bot}/ai-connections/{ai}/models", ""),
    ("GET /api/ai-connections/{botai}/models", ""),
    // Its logins to its owner's plans.
    ("GET /api/bots/{bot}/claude-plans", ""),
    (
        "POST /api/bots/{bot}/claude-plans",
        r#"{"machineId":"{machine}","name":"Mine"}"#,
    ),
    ("DELETE /api/bots/{bot}/claude-plans/{bot_claude}", ""),
    (
        "POST /api/bots/{bot}/claude-plans/{bot_claude}/start",
        ON_MACHINE,
    ),
    ("POST /api/bots/{bot}/claude-plans/{bot_claude}/own", TITLE),
    ("POST /api/bots/{bot}/claude-plans/{bot_claude}/same", ""),
    (
        "POST /api/bots/{bot}/claude-plans/{bot_claude}/together",
        r#"{"into":"{bot_canceled}"}"#,
    ),
    ("GET /api/bots/{bot}/claude-plans/{bot_claude}/sign-in", ""),
    (
        "POST /api/bots/{bot}/claude-plans/{bot_claude}/sign-in",
        r#"{"account":"plan","size":{"columns":80,"rows":24}}"#,
    ),
    (
        "DELETE /api/bots/{bot}/claude-plans/{bot_canceled}/sign-in",
        "",
    ),
    (
        "POST /api/bots/{bot}/claude-plans/{bot_claude}/sign-in/show",
        SHOW,
    ),
    ("GET /api/bots/{bot}/chatgpt-plans", ""),
    (
        "POST /api/bots/{bot}/chatgpt-plans",
        r#"{"machineId":"{machine}","name":"Mine"}"#,
    ),
    ("DELETE /api/bots/{bot}/chatgpt-plans/{bot_chatgpt}", ""),
    (
        "POST /api/bots/{bot}/chatgpt-plans/{bot_chatgpt}/start",
        ON_MACHINE,
    ),
    (
        "POST /api/bots/{bot}/chatgpt-plans/{bot_chatgpt}/own",
        TITLE,
    ),
    ("POST /api/bots/{bot}/chatgpt-plans/{bot_chatgpt}/same", ""),
    (
        "POST /api/bots/{bot}/chatgpt-plans/{bot_chatgpt}/together",
        r#"{"into":"{bot_other_chatgpt}"}"#,
    ),
    (
        "POST /api/bots/{bot}/chatgpt-plans/{bot_chatgpt}/link",
        "{}",
    ),
    (
        "POST /api/bots/{bot}/chatgpt-plans/{bot_chatgpt}/finish",
        r#"{"address":"http://localhost/?code=1"}"#,
    ),
    ("GET /api/bots/{bot}/chatgpt-sign-outs", ""),
    (
        "DELETE /api/bots/{bot}/chatgpt-sign-outs/{bot_sign_out}",
        "",
    ),
    ("POST /api/bots/{bot}/github", "{}"),
    ("DELETE /api/bots/{bot}/github", ""),
    (
        "POST /api/bots/{bot}/github/link",
        r#"{"organization":"mine"}"#,
    ),
    ("POST /api/bots/{bot}/github/confirm", ""),
    ("GET /api/bots/{bot}/github/repositories", ""),
    ("PUT /api/bots/{bot}/repositories", r#"{"repositories":[]}"#),
    (
        "PUT /api/bots/{bot}/channels/{channel}/repositories",
        r#"{"repositories":[]}"#,
    ),
    ("PATCH /api/ai-connections/{ai}", TITLE),
    ("DELETE /api/ai-connections/{ai}", ""),
    ("DELETE /api/ai-connections/{ai}/key", ""),
    ("POST /api/ai-connections/{ai}/check", ""),
    ("GET /api/ai-connections/{ai}/models", ""),
    ("GET /api/ai-connections/{agents}/models", ""),
    (
        "POST /api/chatgpt-plans",
        r#"{"machineId":"{machine}","name":"Mine"}"#,
    ),
    ("DELETE /api/chatgpt-plans/{chatgpt}", ""),
    (
        "POST /api/chatgpt-plans/{chatgpt}/start",
        r#"{"machineId":"{machine}"}"#,
    ),
    ("POST /api/chatgpt-plans/{chatgpt}/link", "{}"),
    ("POST /api/chatgpt-plans/{chatgpt}/own", TITLE),
    ("POST /api/chatgpt-plans/{chatgpt}/same", ""),
    (
        "POST /api/chatgpt-plans/{chatgpt}/together",
        r#"{"into":"{other_chatgpt}"}"#,
    ),
    (
        "POST /api/chatgpt-plans/{chatgpt}/finish",
        r#"{"address":"http://localhost/?code=1"}"#,
    ),
    ("DELETE /api/chatgpt-sign-outs/{sign_out}", ""),
    (
        "POST /api/claude-plans",
        r#"{"machineId":"{machine}","name":"Mine as well"}"#,
    ),
    ("DELETE /api/claude-plans/{claude}", ""),
    ("POST /api/claude-plans/{claude}/start", ON_MACHINE),
    // One with a folder of its own, next to the one from before.
    ("DELETE /api/claude-plans/{folder}", ""),
    ("POST /api/claude-plans/{folder}/start", ON_MACHINE),
    ("POST /api/claude-plans/{folder}/own", TITLE),
    ("POST /api/claude-plans/{folder}/same", ""),
    (
        "POST /api/claude-plans/{folder}/together",
        r#"{"into":"{claude}"}"#,
    ),
    ("GET /api/claude-plans/{folder}/sign-in", ""),
    ("GET /api/claude-plans/{claude}/sign-in", ""),
    (
        "POST /api/claude-plans/{claude}/sign-in",
        r#"{"account":"plan","size":{"columns":80,"rows":24}}"#,
    ),
    ("DELETE /api/claude-plans/{canceled}/sign-in", ""),
    ("POST /api/claude-plans/{claude}/sign-in/show", SHOW),
    // With the computer of the login that is meant.
    (
        "POST /api/chatgpt-plans/{chatgpt}/own?machineId={machine}",
        TITLE,
    ),
    (
        "POST /api/claude-plans/{claude}/own?machineId={machine}",
        TITLE,
    ),
    (
        "DELETE /api/chatgpt-plans/{chatgpt_there}?machineId={machine}",
        "",
    ),
    (
        "POST /api/chatgpt-plans/{chatgpt}/link?machineId={machine}",
        "{}",
    ),
    (
        "POST /api/chatgpt-plans/{chatgpt}/finish?machineId={machine}",
        r#"{"address":"http://localhost/?code=1"}"#,
    ),
    (
        "DELETE /api/claude-plans/{folder_there}?machineId={machine}",
        "",
    ),
    (
        "GET /api/claude-plans/{claude}/sign-in?machineId={machine}",
        "",
    ),
    (
        "POST /api/claude-plans/{claude}/sign-in?machineId={machine}",
        r#"{"account":"plan","size":{"columns":80,"rows":24}}"#,
    ),
    (
        "DELETE /api/claude-plans/{canceled_there}/sign-in?machineId={machine}",
        "",
    ),
    (
        "POST /api/claude-plans/{claude}/sign-in/show?machineId={machine}",
        SHOW,
    ),
    ("GET /api/download-attempts/{attempt}", ""),
    (
        "GET /api/git-connections/for?repository=https://github.com/hidden/fish&sandbox={sandbox}",
        "",
    ),
    ("POST /api/git-connections/for", REPOSITORY),
    ("POST /api/git-connections/branches", BRANCHES),
    (
        "GET /api/git-connections/repositories?sandbox={sandbox}",
        "",
    ),
    ("PATCH /api/git-connections/{git}", r#"{"personal":true}"#),
    ("DELETE /api/git-connections/{git}", ""),
    ("GET /api/git-connections/{git}/repositories", ""),
    ("POST /api/git-connections/{git}/sign-in", ""),
    ("PUT /api/git-connections/{git}/sandboxes/{sandbox}", ""),
    ("DELETE /api/git-connections/{git}/sandboxes/{sandbox}", ""),
    ("GET /api/machines/{machine}", ""),
    ("GET /api/machines/{machine}/sandboxes", ""),
    ("POST /api/machines/{machine}/sandboxes", TITLE),
    ("POST /api/machines/{machine}/set-up", ""),
    ("GET /api/model-servers/{server}", ""),
    ("PATCH /api/model-servers/{server}", SERVER),
    ("DELETE /api/model-servers/{server}", ""),
    ("GET /api/model-servers/{server}/found", ""),
    ("POST /api/model-servers/{server}/models", MODEL),
    ("PATCH /api/model-servers/{server}/models/{model}", MODEL),
    ("DELETE /api/model-servers/{server}/models/{model}", ""),
    (
        "PUT /api/model-servers/{server}/models/{model}/published",
        "",
    ),
    (
        "DELETE /api/model-servers/{server}/models/{model}/published",
        "",
    ),
    (
        "PUT /api/model-servers/{server}/models/{model}/for-bots",
        "",
    ),
    (
        "DELETE /api/model-servers/{server}/models/{model}/for-bots",
        "",
    ),
    (
        "PUT /api/model-servers/{server}/models/{model}/access/everyone",
        "",
    ),
    (
        "DELETE /api/model-servers/{server}/models/{model}/access/everyone",
        "",
    ),
    (
        "PUT /api/model-servers/{server}/models/{model}/limits/person-{me}",
        r#"{"atOnce":2,"perMinute":null}"#,
    ),
    (
        "DELETE /api/model-servers/{server}/models/{model}/limits/person-{me}",
        "",
    ),
    ("PATCH /api/passkeys/{passkey}", TITLE),
    ("DELETE /api/passkeys/{passkey}", ""),
    ("DELETE /api/previews/{preview}", ""),
    ("DELETE /api/previews/{preview}/inside", ""),
    ("DELETE /api/shared-previews/{share}", ""),
    ("GET /api/sandboxes/{sandbox}", ""),
    ("PATCH /api/sandboxes/{sandbox}", r#"{"running":false}"#),
    (
        "PATCH /api/sandboxes/{sandbox}",
        r#"{"keepRunningHours":1}"#,
    ),
    ("DELETE /api/sandboxes/{sandbox}", ""),
    (
        "POST /api/sandboxes/{sandbox}/commands",
        r#"{"command":"id"}"#,
    ),
    (
        "POST /api/sandboxes/{sandbox}/downloads",
        r#"{"path":"","hidden":true}"#,
    ),
    ("GET /api/sandboxes/{sandbox}/downloads/{download}", ""),
    (
        "GET /api/sandboxes/{sandbox}/downloads/{download}/progress",
        "",
    ),
    ("GET /api/sandboxes/{sandbox}/files?path=&hidden=true", ""),
    (
        "POST /api/sandboxes/{sandbox}/files?path=&name=mine",
        "mine",
    ),
    ("GET /api/sandboxes/{sandbox}/files/view?path=words", ""),
    ("GET /api/sandboxes/{sandbox}/files/picture?path=words", ""),
    (
        "GET /api/sandboxes/{sandbox}/files/download?path=words&attempt={attempt}",
        "",
    ),
    ("GET /api/sandboxes/{sandbox}/logins/npm", ""),
    ("POST /api/sandboxes/{sandbox}/logins/npm", SIZE),
    ("GET /api/sandboxes/{sandbox}/ports", ""),
    ("POST /api/sandboxes/{sandbox}/previews", PORT),
    ("POST /api/sandboxes/{sandbox}/shared-previews", PORT),
    (
        "POST /api/sandboxes/{sandbox}/reset",
        r#"{"sessions":["{session}"]}"#,
    ),
    ("GET /api/sandboxes/{sandbox}/sessions", ""),
    ("GET /api/sandboxes/{sandbox}/terminals", ""),
    ("POST /api/sandboxes/{sandbox}/terminals", SIZE),
    (
        "POST /api/sandboxes/{sandbox}/terminals/{terminal}/end",
        r#"{"unlessBusy":false}"#,
    ),
    (
        "POST /api/sandboxes/{sandbox}/terminals/{terminal}/show",
        SHOW,
    ),
    ("POST /api/sessions", SESSION),
    ("POST /api/sessions", CLONE),
    ("POST /api/sessions", CLONE_AS),
    ("POST /api/sessions", SHARED),
    ("GET /api/sessions/{session}", ""),
    ("DELETE /api/sessions/{session}", ""),
    ("POST /api/sessions/{session}/ai-connection", CHOOSE),
    ("POST /api/sessions/{session}/ai-connection", CHOOSE_SHARED),
    ("POST /api/sessions/{session}/changes", ""),
    ("POST /api/sessions/{session}/clone", ""),
    ("GET /api/sessions/{session}/entries", ""),
    ("GET /api/sessions/{session}/told", ""),
    ("POST /api/sessions/{session}/prompts", PROMPT),
    (
        "POST /api/sessions/{session}/questions/{question}",
        r#"{"answer":"once"}"#,
    ),
    ("POST /api/sessions/{session}/stop", ""),
    ("POST /api/sessions/{session}/without-asking", ALONE),
    // One of a thread of their bot.
    ("GET /api/sessions/{botsession}", ""),
    ("DELETE /api/sessions/{botsession}", ""),
    ("POST /api/sessions/{botsession}/ai-connection", CHOOSE),
    ("POST /api/sessions/{botsession}/changes", ""),
    ("POST /api/sessions/{botsession}/clone", ""),
    ("GET /api/sessions/{botsession}/entries", ""),
    ("GET /api/sessions/{botsession}/told", ""),
    ("POST /api/sessions/{botsession}/prompts", WRITE),
    (
        "POST /api/sessions/{botsession}/questions/{botquestion}",
        r#"{"answer":"once"}"#,
    ),
    ("POST /api/sessions/{botsession}/stop", ""),
    ("POST /api/sessions/{botsession}/without-asking", ALONE),
    // It would also end what this one left in the background.
    ("POST /api/sessions/{commands}/stop", ""),
    ("GET /api/shared-tools/calls?before={call}", ""),
    ("DELETE /api/sign-ins/{sign_in}", ""),
    (
        "POST /api/terminal-input/{view}",
        r#"{"at":0,"typed":"aWQN","size":{"columns":80,"rows":24},"shown":0,"active":true}"#,
    ),
    ("GET /api/device/ai-connections/{ai}/models", ""),
    ("GET /api/device/ai-connections/{agents}/models", ""),
    (
        "POST /api/device/chatgpt-plans",
        r#"{"machineId":"{machine}","name":"Mine too"}"#,
    ),
    ("DELETE /api/device/chatgpt-plans/{chatgpt}", ""),
    (
        "POST /api/device/chatgpt-plans/{chatgpt}/start",
        r#"{"machineId":"{machine}"}"#,
    ),
    ("POST /api/device/chatgpt-plans/{chatgpt}/link", "{}"),
    ("POST /api/device/chatgpt-plans/{chatgpt}/own", TITLE),
    ("POST /api/device/chatgpt-plans/{chatgpt}/same", ""),
    (
        "POST /api/device/chatgpt-plans/{chatgpt}/finish",
        r#"{"address":"http://localhost/?code=1"}"#,
    ),
    (
        "POST /api/device/claude-plans",
        r#"{"machineId":"{machine}","name":"Mine too"}"#,
    ),
    ("DELETE /api/device/claude-plans/{claude}", ""),
    ("POST /api/device/claude-plans/{claude}/start", ON_MACHINE),
    ("POST /api/device/claude-plans/{claude}/own", TITLE),
    ("POST /api/device/claude-plans/{claude}/same", ""),
    ("GET /api/device/forwards/{forward}", ""),
    ("DELETE /api/device/forwards/{forward}", ""),
    ("GET /api/device/forwards/{forward}/connection", ""),
    (
        "GET /api/device/git-connections/for?repository=https://github.com/hidden/fish&sandbox={sandbox}",
        "",
    ),
    ("POST /api/device/git-connections/for", REPOSITORY),
    ("POST /api/device/git-connections/branches", BRANCHES),
    (
        "GET /api/device/git-connections/repositories?sandbox={sandbox}",
        "",
    ),
    ("DELETE /api/device/git-connections/{git}", ""),
    (
        "POST /api/device/git-connections/{git}/yes",
        r#"{"personal":true}"#,
    ),
    ("GET /api/device/prompts/{prompt}", ""),
    ("POST /api/device/sandboxes/{sandbox}/forwards", PORT),
    ("GET /api/device/sandboxes/{sandbox}/ports", ""),
    ("POST /api/device/sessions", SESSION),
    ("POST /api/device/sessions", CLONE_AS),
    ("GET /api/device/sessions/{session}", ""),
    ("POST /api/device/sessions/{session}/ai-connection", CHOOSE),
    ("POST /api/device/sessions/{session}/changes", ""),
    ("POST /api/device/sessions/{session}/clone", ""),
    ("GET /api/device/sessions/{session}/entries", ""),
    ("POST /api/device/sessions/{session}/prompts", PROMPT),
    (
        "POST /api/device/sessions/{session}/questions/{question}",
        r#"{"answer":"once"}"#,
    ),
    ("POST /api/device/sessions/{session}/stop", ""),
    ("POST /api/device/sessions/{session}/without-asking", ALONE),
    ("GET /api/device/prompts/{botprompt}", ""),
    ("GET /api/device/sessions/{botsession}", ""),
    (
        "POST /api/device/sessions/{botsession}/ai-connection",
        CHOOSE,
    ),
    ("POST /api/device/sessions/{botsession}/changes", ""),
    ("POST /api/device/sessions/{botsession}/clone", ""),
    ("GET /api/device/sessions/{botsession}/entries", ""),
    ("POST /api/device/sessions/{botsession}/prompts", WRITE),
    (
        "POST /api/device/sessions/{botsession}/questions/{botquestion}",
        r#"{"answer":"once"}"#,
    ),
    ("POST /api/device/sessions/{botsession}/stop", ""),
    (
        "POST /api/device/sessions/{botsession}/without-asking",
        ALONE,
    ),
    (
        "POST /api/device/sharing",
        r#"{"window":"{window}","servers":[]}"#,
    ),
    ("POST /api/device/sharing/leave", r#"{"window":"{window}"}"#),
    (
        "POST /api/device/sharing/next",
        r#"{"window":"{window}","running":["{call}"]}"#,
    ),
    (
        "POST /api/device/sharing/results/{call}",
        r#"{"content":[]}"#,
    ),
];

/// Here the browser or the device chooses the ID of something new, which is the one named first.
/// The route comes second, and then the body.
pub const CHOSEN: &[(&str, &str, &str)] = &[
    ("file", "PUT /api/prompt-files/{file}?name=mine", "mine"),
    (
        "file",
        "PUT /api/device/prompt-files/{file}?name=mine",
        "mine",
    ),
    ("prompt", "POST /api/device/prompts/{prompt}/stop", ""),
    (
        "version",
        "POST /api/device/delegations",
        r#"{"id":"{version}","chat":"mine","tasks":[{"title":"Mine","brief":"say: Mine",
            "machineId":"{machine}","aiConnectionId":"{ai}","model":"test-model"}]}"#,
    ),
    (
        "ai",
        "POST /api/device/ai-connections",
        r#"{"id":"{ai}","name":"Mine","provider":"openai","key":"sk-mine-0123456789"}"#,
    ),
];

/// Everything that needs a sign-in.
pub fn signed_in() -> impl Iterator<Item = (&'static str, &'static str)> {
    let without = [OWN, MODEL_ADDERS, ADMINISTRATORS].into_iter().flatten();
    without
        .map(|route| (*route, "{}"))
        .chain(THEIRS.iter().copied())
        .chain(CHOSEN.iter().map(|(_, route, body)| (*route, *body)))
}

/// Puts something in the place of each name in braces. Other braces belong to JSON.
pub fn fill(text: &str, with: impl Fn(&str) -> String) -> String {
    let mut parts = text.split('{');
    let mut filled = parts.next().unwrap().to_owned();
    for part in parts {
        let name = part.split_once('}').filter(|(name, _)| {
            let is_name = |byte: u8| byte.is_ascii_lowercase() || byte == b'_';
            !name.is_empty() && name.bytes().all(is_name)
        });
        match name {
            Some((name, rest)) => filled.extend([&with(name), rest]),
            None => filled.extend(["{", part]),
        }
    }
    filled
}

/// The method and the path of a line above.
pub fn parts(route: &str) -> (Method, &str) {
    let (method, path) = route.split_once(' ').unwrap();
    (method.parse().unwrap(), path)
}

/// The routes that the server said it has, in the form that axum shows them for debugging. Fails
/// if that isn't what it was.
fn told(router: &str) -> BTreeSet<String> {
    // The rest only answers what has no route.
    let (known, _) = router
        .split_once("fallback_router: ")
        .expect("axum changed");
    let (routes, paths) = known
        .split_once("node: Node { paths: {")
        .expect("axum changed");
    let methods: BTreeMap<&str, Vec<&str>> = (routes.split("RouteId(").skip(1))
        .map(|route| {
            let (id, about) = route.split_once("): ").expect("axum changed");
            let allowed = about.split_once("allow_header: Bytes(b\"");
            let allowed = allowed.and_then(|(_, rest)| rest.split_once('"'));
            // Such as `any`, or a service of its own. Those need a look at how to try them.
            (
                id,
                allowed.map_or(vec!["ANY"], |(methods, _)| methods.split(',').collect()),
            )
        })
        .collect();
    let all: BTreeSet<String> = (paths.split("RouteId(").skip(1))
        .flat_map(|path| {
            let (id, path) = path.split_once("): \"").expect("axum changed");
            let (path, _) = path.split_once('"').expect("axum changed");
            let methods = methods[id].iter().filter(|method| **method != "HEAD");
            methods.map(move |method| format!("{method} {path}"))
        })
        .collect();
    assert!(!all.is_empty(), "axum changed");
    all
}

/// Without the names of IDs, which only matter here, and without a query.
fn plain(route: &str) -> String {
    let (path, _) = route.split_once('?').unwrap_or((route, ""));
    let mut parts = path
        .split('/')
        .map(|part| if part.starts_with('{') { "{}" } else { part });
    let first = parts.next().unwrap().to_owned();
    parts.fold(first, |all, part| all + "/" + part)
}

/// The fields that take an ID in the body or the query of a request, by their file and type.
const IDS: &[&str] = &[
    // Only for administrators, and all machines are theirs.
    "agent_text Tried.machine_id",
    "bots Changed.machine_id",
    "bots ChosenModel.ai_connection_id",
    // Of the path.
    "bots OfBot.bot",
    "sessions OfSession.id",
    "sessions OfWhich.bot",
    "bots OfConnection.id",
    "chatgpt New.machine_id",
    "chatgpt Start.machine_id",
    "claude New.machine_id",
    "claude Start.machine_id",
    // Only finds tasks of the plan itself, which `delegations.rs` tries.
    "delegations NewApproval.without_asking",
    "delegations New.delegation_id",
    "delegations New.id",
    "delegations Task.ai_connection_id",
    "delegations Task.machine_id",
    "delegations Task.sandbox_id",
    "delegations Tool.device",
    "delegations Tool.server",
    "devices NewConnection.id",
    "files Tapped.attempt",
    "git Of.account",
    "git Wanted.machine",
    "git Wanted.sandbox",
    "git Within.sandbox",
    "models EnteredServer.host_id",
    // Only means something while a phone waits, so `tests/phones.rs` tries it.
    "phones Answered.id",
    "programs Back.hosts",
    "programs Choice.hosts",
    "plans OfPlan.id",
    "plans Together.into",
    "request At.machine_id",
    "request Leaving.machine_id",
    "sandboxes Shown.sessions",
    "sessions New.ai_connection_id",
    "sessions New.files",
    "sessions New.git_account_id",
    "sessions New.git_connection_id",
    "sessions New.machine_id",
    "sessions New.prompt_id",
    "sessions New.sandbox_id",
    "sessions NewConnection.ai_connection_id",
    "sessions Prompt.files",
    "sessions Prompt.id",
    // Both are for stopping a session of their own, so `devices.rs` tries them.
    "sessions NothingAfter.prompts",
    "sessions Stop.last_prompt",
    "sharing Announcement.window",
    "sharing Asking.running",
    "sharing Asking.window",
    "sharing Leaving.window",
    "sharing Older.before",
    // Of administrators: the people who lose their way to sign in.
    "sign_in_provider Removal.losing",
];

/// A route can take one more ID without looking new. So this reads the code for fields that do.
pub fn check_ids() {
    let mut found = BTreeSet::new();
    let mut left = vec![PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/web"
    ))];
    while let Some(path) = left.pop() {
        if path.is_dir() {
            let inside = std::fs::read_dir(path).unwrap();
            left.extend(inside.map(|file| file.unwrap().path()));
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        // Whether what comes next is read from a request, and which type this is.
        let (mut is_read, mut of) = (false, None);
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            if line.starts_with("#[derive(") {
                is_read = line.contains("Deserialize");
            } else if line == "}" {
                of = None;
            } else if let Some((_, rest)) = line.split_once("struct ") {
                let is_type = std::mem::take(&mut is_read) && line.ends_with('{');
                of = is_type.then(|| rest.trim_end_matches(" {").to_owned());
            } else if let Some(of) = &of
                && let Some((field, kind)) = line.trim().split_once(": ")
                && kind.contains("Uuid")
            {
                found.insert(format!("{name} {of}.{}", field.trim_start_matches("pub ")));
            }
        }
    }
    let listed: BTreeSet<String> = IDS.iter().map(|one| (*one).to_owned()).collect();
    assert_eq!(
        found, listed,
        "Other fields take an ID now. Send each in a line of THEIRS or CHOSEN in \
         tests/sessions/isolation/routes.rs if it can be someone's, and then list it in IDS."
    );
}

/// Compares the lists above with what the server wrote.
pub fn check(written: &str) {
    let told: BTreeSet<String> = written.lines().flat_map(told).collect();
    let told: BTreeSet<String> = told.iter().map(|route| plain(route)).collect();
    let mut listed = BTreeSet::new();
    let theirs = THEIRS.iter().map(|(route, _)| route);
    let theirs = theirs.chain(CHOSEN.iter().map(|(_, route, _)| route));
    let without = [OPEN, OWN, MODEL_ADDERS, ADMINISTRATORS]
        .into_iter()
        .flatten();
    for route in without.chain(theirs) {
        // One of a tool or of everyone is still the same route.
        let route = plain(route).replace("/logins/npm", "/logins/{}");
        let route = route.replace("/access/everyone", "/access/{}");
        let route = route.replace("/limits/person-{me}", "/limits/{}");
        let route = route.replace("/guests/channel/{}", "/guests/{}/{}");
        let route = route.replace("/guests/channel/C1", "/guests/{}/{}");
        listed.insert(route);
    }
    let new: Vec<_> = told.difference(&listed).collect();
    assert!(
        new.is_empty(),
        "These routes are new: {new:#?}\nSay in tests/sessions/isolation/routes.rs who may use \
         them. If they take an ID that belongs to someone, they go into THEIRS, and are then \
         tried with those of another person."
    );
    let gone: Vec<_> = listed.difference(&told).collect();
    assert!(
        gone.is_empty(),
        "The server has no such routes any more: {gone:#?}"
    );
}

// Several Claude plans in one daemon, with the real OpenCode, Anthropic's package and a stand-in
// for Claude Code, which refuses to run if anything of a plan is where another one finds it. The
// server's tests have the rest, with sandboxes.

import assert from "node:assert/strict"
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, utimesSync, writeFileSync } from "node:fs"
import net from "node:net"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { after, afterEach, before, test } from "node:test"
import { fileURLToPath } from "node:url"

import { build } from "esbuild"

import { alias, settings, threads } from "../threads.mjs"
import { getPackage } from "./anthropic.mjs"
import { Whole } from "./whole.mjs"

const HOME_PLAN = "11111111-1111-4111-8111-111111111111"
const WORK_PLAN = "22222222-2222-4222-8222-222222222222"
/** Nobody is signed in to these, except in the tests about that. */
const [THIRD_PLAN, FOURTH_PLAN] = ["33333333-3333-4333-8333-333333333333", "44444444-4444-4444-8444-444444444444"]
const DAEMON = fileURLToPath(new URL("../../target/sandbox/agent-daemon.mjs", import.meta.url))
const here = (path) => fileURLToPath(new URL(path, import.meta.url))
const built = here("../node_modules/.swarm-claude-tests/")
const home = realpathSync(mkdtempSync(join(tmpdir(), "claude-plans-")))
const project = join(home, "project")
const data = join(home, ".swarm-daemon")
const programs = join(home, ".swarm-claude")
let log = ""
let swarm
let claude
let connections
let usage
let opencode
/** What the server heard last, by plan. The one without an ID is "first". */
const plans = new Map()
const { promise: context, resolve } = Promise.withResolvers()
/** Those of each sandbox. */
const contexts = new Map()
/** Has the context that OpenCode gives to plugins, for a second daemon with the same files. */
const borrow = {
  id: "swarm-claude-context",
  effect: (context) => swarm.Effect.sync(() => (contexts.set(context.location.workspaceID, context), resolve(context))),
}
const run = (effect) => swarm.Effect.runPromise(effect)

// OpenCode runs in here, so this ends whatever it sends before anything leaves this computer.
const left = []
const { connect } = net.Socket.prototype
function block() {
  net.Socket.prototype.connect = function (...given) {
    const [{ host = "localhost", path }] = Array.isArray(given[0]) ? given[0] : net._normalizeArgs(given)
    if (path || ["127.0.0.1", "::1", "localhost"].includes(host)) return connect.apply(this, given)
    left.push(host)
    return this.destroy(new Error(`Tests can't connect to ${host}`))
  }
}

const ENTRY = `
  export { NodeServices } from "@effect/platform-node"
  export { Model, OpenCode, Workspace, WorkspaceDriver } from "@opencode/sdk/effect"
  export { Effect, Scope, Stream } from "effect"
  export { ChildProcessSpawner } from "effect/process"
  export { addThread, Folder } from "./src/claude-files"
  export { ClaudePlans } from "./src/claude-plans"
  export { onlyChosen, subagents } from "./src/chosen"
  export { Connections, model } from "./src/connections"
  export { toEntry } from "./src/entries"
  export { SharedModels } from "./src/shared-models"
  export { Usage } from "./src/usage"`

before(async () => {
  const sdk = await getPackage()
  block()
  // Before anything reads it. The daemon keeps its files there.
  process.env.HOME = home
  for (const name of ["DATA", "CONFIG", "CACHE", "STATE"]) process.env[`XDG_${name}_HOME`] = join(home, name)
  mkdirSync(project)
  mkdirSync(programs)
  copyFileSync(here("claude.mjs"), join(programs, "claude"))
  chmodSync(join(programs, "claude"), 0o755)
  copyFileSync(sdk, join(programs, "sdk.mjs"))
  await build({
    ...settings,
    minify: false,
    stdin: { contents: ENTRY, resolveDir: here("..") },
    outfile: join(built, "swarm.mjs"),
    format: "esm",
    loader: { ".proto": "text", ".node": "copy" },
    alias,
    plugins: [threads],
    banner: { js: 'import{createRequire as __cr}from"node:module";const require=__cr(import.meta.url);' },
  })
  swarm = await import(join(built, "swarm.mjs"))
  swarm.addThread()
  claude = new swarm.ClaudePlans((message) => (log += `${message}\n`), () => {})
  claude.follow((plan) => plans.set(plan.id ?? "first", plan))
  connections = new swarm.Connections()
  usage = new swarm.Usage()
  const shared = new swarm.SharedModels()
  const spawner = await run(swarm.ChildProcessSpawner.ChildProcessSpawner.pipe(swarm.Effect.provide(swarm.NodeServices.layer)))
  // Works in a folder of this computer, but is a sandbox to OpenCode.
  const sandbox = swarm.WorkspaceDriver.make({
    options: { shell: "/bin/sh", home: swarm.Effect.succeed(home), rg: swarm.Effect.succeed("rg") },
    create: () => swarm.Effect.die("only attached"),
    connect: () => swarm.Effect.succeed({ spawner }),
    suspendForIdle: () => swarm.Effect.void,
    destroy: () => swarm.Effect.void,
  })
  const created = swarm.OpenCode.create({
    database: { path: join(home, "opencode.db") },
    events: { persist: true },
    models: { fetch: false },
    plugins: [swarm.onlyChosen(shared), connections.plugin, claude.plugin, borrow, usage.plugin, swarm.subagents(shared)],
    workspaceProviders: { sandbox },
    config: {
      directory: join(home, "config"),
      claude: false,
      project: false,
      content: JSON.stringify({ update: "disable", permissions: [{ action: "*", resource: "*", effect: "allow" }] }),
    },
    instructions: { claude: false },
    log: { level: "warn", emit: (line) => (log += `${JSON.stringify(line)}\n`) },
  })
  opencode = await run(swarm.Scope.provide(created, swarm.Scope.makeUnsafe()))
  // The daemon does this too, so that plugins can clean up before anyone sends a prompt.
  mkdirSync(data)
  await run(opencode.plugin.list({ location: { directory: data } }))
  // Both come while this sandbox is open already.
  await claude.allow(true, [])
  await signIn(undefined, "alex")
  await ask(await start(undefined), "Hello")
  await claude.allow(true, [HOME_PLAN, WORK_PLAN])
  await signIn(HOME_PLAN, "home")
  await signIn(WORK_PLAN, "work")
})

after(() => {
  // OpenCode goes on, and so does the rest if it couldn't start.
  setTimeout(() => process.exit(), 100).unref()
  rmSync(built, { recursive: true, force: true })
  rmSync(home, { recursive: true, force: true })
})

afterEach(() => assert.deepEqual(left, []))

async function until(condition, what) {
  const end = Date.now() + 30_000
  while (!(await condition())) {
    if (Date.now() > end) throw new Error(`waited too long for ${what}\n${log.slice(-5000)}`)
    await new Promise((resolve) => setTimeout(resolve, 20))
  }
}

const folderOf = (plan) => (plan ? join(data, "claude-plans", plan) : join(data, "claude"))
const heard = (plan) => plans.get(plan ?? "first")

/** What the real one leaves behind once someone signed in. */
async function signIn(plan, person) {
  await new swarm.Folder(plan).prepare()
  writeFileSync(join(folderOf(plan), "config", ".credentials.json"), JSON.stringify({ person }))
  await until(() => heard(plan)?.signedIn && !claude.isPending(plan), `the sign-in of ${person}`)
}

const modelOf = (plan, id = "opus") => (plan ? swarm.model(plan, id) : swarm.Model.Ref.make({ providerID: "claude-agent", id }))

async function start(plan, more = {}, sandbox = "wrk_one") {
  const workspaceID = await run(
    opencode.workspace.attach({ id: swarm.Workspace.ID.make(sandbox), provider: "sandbox", binding: {} }),
  )
  return run(opencode.sessions.create({ location: { directory: project, workspaceID }, model: { ...modelOf(plan), ...more } }))
}

const change = (session, plan) => run(opencode.sessions.switchModel({ sessionID: session.id, model: modelOf(plan) }))

const events = async (session) => [
  ...(await run(swarm.Stream.runCollect(opencode.experimental.session.log({ sessionID: session.id, follow: false })))),
]

/** Sends a prompt and waits until the agent is done. Returns what happened since. */
async function ask(session, text) {
  const before = (await events(session)).length
  await run(opencode.sessions.prompt({ sessionID: session.id, text, files: [] }))
  let since
  const isOver = ({ type }) => ["session.execution.succeeded", "session.execution.failed"].includes(type)
  await until(async () => (since = (await events(session)).slice(before)).some(isOver), `an answer to ${text}`)
  const of = (type) => since.filter((event) => event.type === type).map(({ data }) => data)
  return {
    said: of("session.text.ended").map(({ text }) => text).join("\n"),
    problem: since.filter(({ type }) => type === "session.execution.failed").map((event) => swarm.toEntry(event, (text) => text).problem)[0],
  }
}

const UNAVAILABLE = /This model isn't available on this machine\. Its plan may be signed out/

/** The models of a plan that OpenCode offers in the sandbox of a session that had a prompt. */
async function offered(plan, { location }) {
  const { data } = await run(contexts.get(location.workspaceID).model.list())
  return data.filter(({ providerID }) => providerID === modelOf(plan).providerID).map(({ id }) => id).sort()
}

function copies(plan) {
  const folder = join(folderOf(plan), "config")
  if (!existsSync(folder)) return []
  const files = readdirSync(folder, { recursive: true }).filter((path) => path.endsWith(".jsonl"))
  return files.map((path) => readFileSync(join(folder, path), "utf8"))
}

test("agents hear where they work, and what the workspace tells them", async () => {
  // The whole daemon, because it depends on the order of its plugins.
  const riley = await new Whole().open()
  try {
    const copied = (from, ...to) => {
      const path = join(riley.home, ...to)
      mkdirSync(dirname(path), { recursive: true })
      copyFileSync(from, path)
      return path
    }
    copied(await getPackage(), ".swarm-claude", "sdk.mjs")
    chmodSync(copied(here("claude.mjs"), ".swarm-claude", "claude"), 0o755)
    copied(join(folderOf(HOME_PLAN), "config", ".credentials.json"), ".swarm-daemon", "claude", "config", ".credentials.json")
    await riley.start(DAEMON)
    await riley.connect({ plan: true })
    const session = crypto.randomUUID()
    const folder = join(riley.folders.workspace, session)
    mkdirSync(folder)
    writeFileSync(join(folder, "AGENTS.md"), "Always count the penguins.")
    const ask = async (text, more) => {
      const entries = await riley.turn(session, text, [], { model: "opus", plan: true, ...more })
      return entries.filter(({ type }) => type === "text").map(({ text }) => text).join("\n")
    }
    const said = await ask("claude: TOLD", { told: "You work on the machine Workshop." })
    assert.match(said, /You work on the machine Workshop\.[^]*Always count the penguins\./)

    // After a summary, OpenCode begins a new conversation with Claude Code, which has to hear it again.
    await ask("claude: FULL")
    // This prompt arrives as a part of the summary.
    assert.match(await ask("Go on"), /In short/)
    assert.equal(await ask("claude: TOLD"), said)
    const projects = join(riley.home, ".swarm-daemon", "claude", "config", "projects")
    const files = readdirSync(projects, { recursive: true }).filter((path) => path.endsWith(".jsonl"))
    const conversations = files.map((path) => readFileSync(join(projects, path), "utf8"))
    assert.deepEqual(conversations.map((text) => text.includes("In short")).sort(), [false, true])
  } finally {
    await riley.close()
  }
})

test("each session works with the login of its plan, also at the same time", async () => {
  const people = [[undefined, "alex"], [HOME_PLAN, "home"], [WORK_PLAN, "work"]]
  const work = async ([plan, person]) => {
    const session = await start(plan)
    for (let i = 0; i < 5; i++) assert.equal((await ask(session, `From ${person}`)).problem, undefined)
    assert.equal((await ask(session, "claude: WHO")).said, `${person} heard: ${`From ${person} | `.repeat(5)}claude: WHO`)
  }
  await Promise.all([...people, ...people].map(work))
  for (const [plan, person] of people)
    for (const copy of copies(plan)) assert.doesNotMatch(copy, new RegExp(`From (?!${person})`))
})

test("the plan from before stays where it was", async () => {
  assert.equal(heard(undefined).id, undefined)
  assert.ok(existsSync(join(data, "claude", "config", ".credentials.json")))
  assert.deepEqual(await claude.saved(), { claude: true, claudePlans: [HOME_PLAN, WORK_PLAN] })
})

test("Claude Code hears how hard to think with every plan", async () => {
  for (const plan of [undefined, WORK_PLAN]) {
    const { said } = await ask(await start(plan, { variant: "high" }), "claude: EFFORT")
    assert.equal(said, "high")
  }
})

test("subagents can't use another plan than their session", async () => {
  const session = await start(HOME_PLAN)
  const input = { agent: "general", description: "Helps", prompt: "Not at work", model: `ai-${WORK_PLAN}/opus` }
  const { said } = await ask(session, `claude: TOOL subagent ${JSON.stringify(input)}`)
  assert.match(said, /This session can only use its own AI connection/)
  assert.ok(!copies(WORK_PLAN).some((copy) => copy.includes("Not at work")))
})

test("a limit or an ended login changes nothing about other plans", async () => {
  const [one, two] = [await start(HOME_PLAN), await start(WORK_PLAN)]
  const others = () => JSON.stringify([heard(undefined), heard(HOME_PLAN)])
  const before = others()
  const limit = await ask(two, "claude: LIMIT 3600")
  assert.match(limit.problem, /has reached its limit until .* UTC\. .* choose an API key or a ChatGPT plan/)
  assert.ok(heard(WORK_PLAN).limitedUntil)
  assert.equal(others(), before)
  await ask(two, "claude: REFUSE")
  assert.ok(claude.isPending(WORK_PLAN) && !heard(WORK_PLAN).signedIn)
  assert.equal(others(), before)
  assert.match((await ask(one, "claude: WHO")).said, /^home heard/)
  await signIn(WORK_PLAN, "work")
  assert.match((await ask(two, "claude: WHO")).said, /^work heard/)
})

test("a session can go on with another plan and come back", async () => {
  const session = await start(undefined)
  await ask(session, "One penguin")
  const has = (plan, ...texts) => copies(plan).some((copy) => texts.every((text) => copy.includes(text)))
  await change(session, WORK_PLAN)
  assert.match((await ask(session, "claude: WHO")).said, /^work heard/)
  await ask(session, "Two seals")
  assert.ok(has(WORK_PLAN, "One penguin", "Two seals"))
  await change(session, undefined)
  assert.match((await ask(session, "claude: WHO")).said, /^alex heard/)
  assert.ok(has(undefined, "One penguin", "Two seals"))
  const { used } = await run(usage.read(opencode, [session.id], {}))
  const by = (plan) => used.filter(({ connection }) => connection === plan)
  assert.ok(by(WORK_PLAN).length >= 2 && by(null).length >= 2)
  assert.ok(by(null).every(({ plan }) => plan))
  assert.ok(used.every(({ cost }) => cost === 0))
})

test("forgetting a session deletes the copies of every plan that it used", async () => {
  const session = await start(HOME_PLAN)
  await ask(session, "Forget this penguin")
  await change(session, WORK_PLAN)
  await ask(session, "And this one")
  const left = () => [HOME_PLAN, WORK_PLAN].filter((plan) => copies(plan).some((copy) => copy.includes("Forget this penguin")))
  assert.deepEqual(left(), [HOME_PLAN, WORK_PLAN])
  await claude.forget([session.id])
  assert.deepEqual(left(), [])
})

test("a daemon that starts deletes copies before it hears of any plan", async () => {
  const session = await start(WORK_PLAN)
  await ask(session, "Forget this seal")
  const again = new swarm.ClaudePlans((message) => (log += `${message}\n`), () => {})
  await run(again.plugin.effect(await context).pipe(swarm.Effect.scoped))
  await again.forget([session.id])
  assert.ok(!copies(WORK_PLAN).some((copy) => copy.includes("Forget this seal")))
})

test("a copy of a session goes on with every plan", async () => {
  for (const plan of [undefined, WORK_PLAN]) {
    const session = await start(plan)
    for (const text of ["First", "Second"]) await ask(session, text)
    const fork = await run(opencode.sessions.fork({ sessionID: session.id }))
    const { said, problem } = await ask(fork, "claude: WHO")
    assert.equal(problem, undefined)
    // It has a copy of its own, or all of this would be one long prompt.
    assert.match(said, / heard: First \| Second \| claude: WHO$/)
  }
  assert.doesNotMatch(log, /thread for copies/)
})

test("only IDs of plans become folders", () => {
  for (const id of ["", "..", `${HOME_PLAN}/..`, `../${HOME_PLAN}`, "claude"]) assert.throws(() => new swarm.Folder(id), /no ID/)
})

test("OpenCode offers a plan once someone signs in to it later, in every sandbox", async () => {
  await claude.allow(true, [HOME_PLAN, WORK_PLAN, THIRD_PLAN])
  // One sandbox is open already, and one opens before the sign-in.
  const sessions = [await start(THIRD_PLAN), await start(THIRD_PLAN, {}, "wrk_two")]
  for (const session of sessions) {
    assert.match((await ask(session, "Too early")).problem, UNAVAILABLE)
    assert.deepEqual(await offered(THIRD_PLAN, session), [])
    assert.deepEqual(await offered(HOME_PLAN, session), ["opus", "sonnet"])
  }
  await signIn(THIRD_PLAN, "third")
  for (const session of [...sessions, await start(THIRD_PLAN, {}, "wrk_three")]) {
    assert.match((await ask(session, "claude: WHO")).said, /^third heard/)
    assert.deepEqual(await offered(THIRD_PLAN, session), ["opus", "sonnet"])
  }
})

test("OpenCode stops offering a plan when it is signed out, and offers it again after the next login", async () => {
  const session = await start(THIRD_PLAN)
  // Someone does it by hand, so the server hasn't said anything.
  rmSync(join(folderOf(THIRD_PLAN), "config", ".credentials.json"))
  await until(() => heard(THIRD_PLAN).signedIn === false, "Claude Code to notice")
  await until(async () => !(await offered(THIRD_PLAN, session)).length, "OpenCode to hear of it")
  assert.match((await ask(session, "Nobody is here")).problem, UNAVAILABLE)
  assert.match((await ask(await start(THIRD_PLAN, {}, "wrk_four"), "Nobody is here")).problem, UNAVAILABLE)
  assert.match((await ask(await start(HOME_PLAN), "claude: WHO")).said, /^home heard/)
  await signIn(THIRD_PLAN, "someone else")
  assert.match((await ask(session, "claude: WHO")).said, /^someone else heard/)

  // And as the server does it.
  await claude.allow(true, [HOME_PLAN, WORK_PLAN])
  await until(() => claude.signOut(THIRD_PLAN), "the sign-out")
  assert.deepEqual(await offered(THIRD_PLAN, session), [])
  assert.match((await ask(session, "Nobody is here")).problem, UNAVAILABLE)
  assert.ok(!existsSync(folderOf(THIRD_PLAN)))
})

test("a plan without a login never uses the login of another", async () => {
  await claude.allow(true, [HOME_PLAN, WORK_PLAN, THIRD_PLAN, FOURTH_PLAN])
  await signIn(THIRD_PLAN, "third")
  const [one, two] = [await start(THIRD_PLAN), await start(FOURTH_PLAN)]
  const secret = "Only for the fourth plan"
  const [{ said }, { problem }] = await Promise.all([ask(one, "claude: WHO"), ask(two, secret)])
  assert.match(said, /^third heard/)
  assert.match(problem, UNAVAILABLE)
  assert.deepEqual([await offered(THIRD_PLAN, one), await offered(FOURTH_PLAN, one)], [["opus", "sonnet"], []])
  // The other way round as well.
  await signIn(FOURTH_PLAN, "fourth")
  await claude.allow(true, [HOME_PLAN, WORK_PLAN, FOURTH_PLAN])
  await until(() => claude.signOut(THIRD_PLAN), "the sign-out")
  assert.match((await ask(two, "claude: WHO")).said, /^fourth heard/)
  assert.match((await ask(one, "Only for the third plan")).problem, UNAVAILABLE)
  const everyone = () => [undefined, HOME_PLAN, WORK_PLAN, THIRD_PLAN].flatMap(copies)
  assert.ok(!everyone().some((copy) => copy.includes(secret)))
  assert.ok(![...everyone(), ...copies(FOURTH_PLAN)].some((copy) => copy.includes("Only for the third plan")))
  await claude.allow(true, [HOME_PLAN, WORK_PLAN])
  await until(() => claude.signOut(FOURTH_PLAN), "the last sign-out")
})

test("signing out of one plan ends nothing of the others", async () => {
  const [busy, done, idle] = [await start(HOME_PLAN), await start(HOME_PLAN), await start(WORK_PLAN)]
  for (const session of [done, idle]) await ask(session, "Hello")
  const file = join(project, "go-on")
  const working = ask(busy, `claude: UNTIL ${file}`)
  await until(() => copies(HOME_PLAN).some((copy) => copy.includes(file)), "the other work")
  // In this order, as the server does it.
  await claude.allow(true, [HOME_PLAN])
  await until(() => claude.signOut(WORK_PLAN), "the sign-out")
  assert.ok(!existsSync(folderOf(WORK_PLAN)))
  assert.ok(!claude.has(WORK_PLAN))
  assert.match((await ask(idle, "More")).problem, UNAVAILABLE)
  writeFileSync(file, "")
  assert.equal((await working).said, "It is there")
  assert.deepEqual(await claude.saved(), { claude: true, claudePlans: [HOME_PLAN] })
  // Its sessions still find their copies once every Claude Code has started again.
  await claude.allow(true, [])
  await claude.allow(true, [HOME_PLAN])
  await until(() => !claude.isPending(HOME_PLAN), "the other plan")
  assert.equal((await ask(done, "claude: WHO")).said, "home heard: Hello | claude: WHO")
  // The same plan can come back, and one that nobody knows here can go.
  await claude.allow(true, [HOME_PLAN, WORK_PLAN])
  await signIn(WORK_PLAN, "again")
  assert.match((await ask(await start(WORK_PLAN), "claude: WHO")).said, /^again heard/)
  await until(() => claude.signOut(), "the sign-out of the one from before")
  assert.match((await ask(await start(HOME_PLAN), "claude: WHO")).said, /^home heard/)
})

test("nothing ends a Claude Code while it saves a new login", { timeout: 60_000 }, async () => {
  const lock = join(folderOf(HOME_PLAN), "config/.oauth_refresh.lock")
  const file = join(folderOf(HOME_PLAN), "config/.credentials.json")
  const renews = async (milliseconds) => {
    const { said } = await ask(await start(HOME_PLAN), `claude: RENEW ${milliseconds}`)
    return said
  }
  const isNew = () => !!JSON.parse(readFileSync(file, "utf8")).renewed
  const working = renews(3_000)
  await until(() => existsSync(lock), "the renewal")
  assert.ok(!isNew())
  // The worker ends everything as soon as this is done.
  await claude.end()
  assert.ok(isNew())
  assert.equal(await working, "Renewed")

  // One that was killed leaves this behind, and nobody has to wait for that.
  mkdirSync(lock)
  utimesSync(lock, 1, 1)
  const before = performance.now()
  await claude.end()
  assert.ok(performance.now() - before < 1_000)
  rmSync(lock, { recursive: true })

  // An administrator takes the plan from this host, while Claude Code only says who is signed in.
  writeFileSync(join(folderOf(HOME_PLAN), "config/renew-first"), "1500")
  writeFileSync(file, readFileSync(file, "utf8").replace(',"renewed":true', ""))
  await until(() => existsSync(lock), "the other renewal")
  assert.ok(!isNew())
  await claude.allow(true, [])
  // Never, if that ended it.
  await until(isNew, "the new login")
  await claude.allow(true, [HOME_PLAN])
  await until(() => !claude.isPending(HOME_PLAN), "the plan")
})

test("signing out ends a Claude Code that is stuck, and leaves nothing of its conversation", { timeout: 60_000 }, async () => {
  await claude.allow(true, [HOME_PLAN, WORK_PLAN])
  await signIn(WORK_PLAN, "work")
  const session = await start(WORK_PLAN)
  await ask(session, "Hello")
  const stuck = ask(session, "claude: HANG")
  await until(() => copies(WORK_PLAN).some((copy) => copy.includes("claude: HANG")), "the prompt")
  await claude.allow(true, [HOME_PLAN])
  // The server does one thing after another, so everything else would wait along with it.
  assert.match((await ask(await start(HOME_PLAN), "claude: WHO")).said, /^home heard/)
  assert.doesNotMatch(log, /didn't stop by itself/)
  await until(() => claude.signOut(WORK_PLAN), "the sign-out")
  assert.ok(!existsSync(folderOf(WORK_PLAN)))
  assert.ok((await stuck).problem)
  assert.match(log, /didn't stop by itself/)
  assert.doesNotMatch(log, /OpenCode still waits/)
  // The plan can come back, and the others never noticed.
  await claude.allow(true, [HOME_PLAN, WORK_PLAN])
  await signIn(WORK_PLAN, "again")
  assert.match((await ask(await start(WORK_PLAN), "claude: WHO")).said, /^again heard/)
  assert.match((await ask(await start(HOME_PLAN), "claude: WHO")).said, /^home heard/)
})

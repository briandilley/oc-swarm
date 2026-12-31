// Signing in to plans on several computers. The server and the dialogs are stand-ins here, so that each
// request shows which computer it was for. With a real swarm, see `plugin.test.ts`.

import assert from "node:assert/strict"
import { createServer, type Server } from "node:http"
import type { AddressInfo } from "node:net"
import { after, beforeEach, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { openAccounts, signInThere } from "../src/accounts.ts"
import { openClaudePlans } from "../src/claude.ts"
import { computersOf, computersWithout, loginOn, pageOf, plansOf } from "../src/computers.ts"
import { connectionOn } from "../src/named.ts"
import type { Access, Choice } from "../src/server.ts"
import { type Helpers, spotsOf, whereabouts } from "../src/where.ts"

// Or it would open real pages in the browser of whoever runs this.
process.env.SSH_CONNECTION = "test"

const TOWER = { id: "tower", name: "Linux tower", computer: "tower", system: "linux", state: "online", unavailable: null }
const BOX = { ...TOWER, id: "box", name: "Build box" }
const MINI = { ...TOWER, id: "mini", name: "Mac mini", computer: "mini" }
const OLD = { ...TOWER, id: "old", name: "Old laptop", computer: "old", state: "offline" }

type Row = { id: string; name: string; on: string[]; signedIn: boolean; more?: object }
type Told = { hint: string | null; same: string | null; alike: string[]; unsure?: boolean } | { error: string }

/** What the stand-in server has, and what arrived there. */
let machines: (typeof TOWER)[]
let rows: Row[]
let asked: string[]
/** What it says to each sign-in, one after the other. */
let answers: Told[]
/** How a sign-in to Claude looks that has just begun. */
let waiting: object
const FITS: Told = { hint: "r…@example.com", same: null, alike: [], unsure: false }

const link = (port: number | undefined, isNew: boolean) => {
  const parts = {
    client_id: isNew ? "dynamic_agent_client" : "client-0123456789",
    ...(isNew && { agent_name_hint: "OpenCode Swarm" }),
    ext_agent_host_id: "urn:uuid:11111111-1111-4111-8111-111111111111",
    response_type: "code",
    redirect_uri: `http://127.0.0.1:${port}/auth/callback`,
    scope: "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
    resource: "https://api.openai.com/v1",
    state: "s".repeat(43),
    nonce: "n".repeat(43),
    code_challenge_method: "S256",
    code_challenge: "c".repeat(43),
  }
  return `https://auth.openai.com/api/accounts/authorize?${new URLSearchParams(parts)}`
}

const server: Server = createServer(async (request, response) => {
  let body = ""
  for await (const part of request) body += part
  const url = new URL(request.url!, "http://swarm")
  const path = url.pathname.replace("/api/device", "")
  const say = (answer: unknown, status = 200) => response.writeHead(status, { "swarm-device-version": "9" }).end(JSON.stringify(answer))
  const own = (on: string[]) => machines.filter(({ id }) => on.includes(id)).map(({ id, name }) => ({ id, name }))
  if (path === "/machines") return say(machines)
  if (request.method === "GET") {
    assert.equal(url.searchParams.get("byComputer"), "true", path)
    const rest = { login: false, signingOut: false, signingIn: false, preparing: null, canSignIn: true, limited: false, limitedUntil: null, problem: null }
    return say(rows.map(({ on, more, ...row }) => ({ ...rest, ...row, login: row.signedIn, machines: own(on), ...more })))
  }
  const given = body ? JSON.parse(body) : {}
  const [, , id = "", what = request.method === "DELETE" ? "remove" : ""] = path.split("/")
  const machine = given.machineId ?? url.searchParams.get("machineId")
  const { computer } = machines.find((one) => one.id === machine)!
  const there = machines.filter((one) => one.computer === computer).map(({ id }) => id)
  const row = rows.find((one) => one.id === id && one.on.includes(machine))
  const how = url.searchParams.get("ifUnused") ? "forget" : what || "add"
  asked.push([how, id, machine, given.name].filter(Boolean).join(" "))
  const begun = path.startsWith("/claude-plans") ? { more: waiting } : {}
  if (!id) {
    rows.push({ id: "new", name: given.name, on: there, signedIn: false, ...begun })
    return say({ id: "new" })
  }
  if (what === "start") {
    if (row) Object.assign(row, begun)
    else rows.push({ id, name: rows.find((one) => one.id === id)!.name, on: there, signedIn: false, ...begun })
    return say(null)
  }
  assert.ok(row, `there is no login for ${path}`)
  if (what === "link") return say({ address: link(given.port, !rows.some((one) => one.id === id && one.signedIn)) })
  if (what === "remove") {
    rows = rows.filter((one) => one !== row)
    return say(null)
  }
  if (what === "same") return say(null)
  if (what === "own") {
    rows[rows.indexOf(row)] = { ...row, id: "own", name: given.name }
    return say({ id: "own" })
  }
  assert.equal(what, "finish")
  const answer = answers.shift() ?? FITS
  if ("error" in answer) return say(answer, 409)
  row.signedIn = true
  say({ id, ...answer })
})
await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
after(() => server.close())

beforeEach(() => {
  machines = [TOWER, BOX, MINI, OLD]
  rows = [{ id: "work", name: "Work", on: ["tower", "box"], signedIn: true }]
  asked = []
  answers = []
  waiting = { signingIn: true }
})

/** Answers the dialogs one after the other, each with the start of its title. Returns what they said. Those that only
 * wait stay open, except the ones that `closes` begins like. */
function person(script: [title: string, answer: string | boolean | undefined][], closes?: string) {
  const seen: string[] = []
  /** Also what only waits, which nobody has to answer. */
  const all: string[] = []
  const next = (title: string, text = "") => {
    seen.push(`${title}\n${text}`)
    all.push(seen.at(-1)!)
    const [expected, answer] = script.shift() ?? []
    assert.ok(expected && title.startsWith(expected), `"${title}" came instead of "${expected}": ${text}`)
    return answer
  }
  const address = `http://127.0.0.1:1234/auth/callback?code=${"c".repeat(20)}&state=${"s".repeat(43)}`
  type Option = { title: string; value: unknown; description?: string; footer?: string }
  const dialog = {
    clear: () => {},
    set: () => {},
    select: async ({ title, options }: { title: string; options: Option[] }) => {
      const shown = options.map((one) => [one.title, one.description, one.footer].filter(Boolean).join(" | "))
      const wanted = next(title, shown.join("\n"))
      if (wanted === undefined) return undefined
      const option = options.find((one) => one.title === wanted)
      assert.ok(option, `${wanted} isn't in ${shown}`)
      return option.value
    },
    confirm: async ({ title, message }: { title: string; message: string }) => next(title, message),
    prompt: async ({ title }: { title: string }) => (title === "Sign in to ChatGPT" ? (next(title) === false ? undefined : address) : next(title)),
    alert: ({ title, message }: { title: string; message: string }) => {
      all.push(`${title}\n${message}`)
      return closes && title.startsWith(closes) ? Promise.resolve() : new Promise(() => {})
    },
  }
  const toast = { show: ({ title, message }: { title: string; message: string }) => void [seen, all].forEach((one) => one.push(`${title}\n${message}`)) }
  const access: Access = { server: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, token: "mine" }
  const helpers = {
    context: { ui: { dialog, toast }, renderer: { copyToClipboardOSC52: () => false } },
    ask: (request: (access: Access) => Promise<unknown>) => request(access),
    patiently: (answer: Promise<unknown>) => answer,
    tell: async (title: string, message: string) => void next(title, message),
    page: () => `${access.server}/ai`,
    privacy: () => `${access.server}/privacy/chatgpt`,
    signal: new AbortController().signal,
  } as unknown as Helpers
  return { helpers, seen, all, left: script }
}

test("a plan is there once, with the computers where it has a login and those without", () => {
  const login = (id: string, signedIn: boolean, ...on: { id: string; name: string }[]) => ({ id, name: id, signedIn, machines: on })
  const logins = [login("home", true, MINI), login("work", true, TOWER, BOX), login("work", false, MINI)]
  const [home, work] = plansOf(logins)
  assert.deepEqual([home!.logins.length, work!.logins.length], [1, 2])
  assert.equal(loginOn(logins, "work", "box"), logins[1])
  assert.equal(loginOn(logins, "work", "old"), undefined)
  const computers = computersOf(machines)
  assert.deepEqual(computersWithout(work!, computers).map(({ name }) => name), ["Old laptop"])
  // An older server would refuse a second login, so nothing offers one.
  const older = computersOf(machines.map(({ computer: _, ...machine }) => ({ ...machine, computer: undefined })))
  assert.deepEqual(computersWithout(home!, older), [])
  const said = (plan: typeof home) => whereabouts(spotsOf(plan!, computers as never))
  assert.equal(said(work), "Signed in on Linux tower and Build box. Not on Mac mini and Old laptop")
  assert.equal(said(plansOf([login("new", false, MINI)])[0]), "Not signed in on Mac mini, Linux tower and Build box, and Old laptop")
})

test("a new ChatGPT account goes from one computer to the next", async () => {
  rows = []
  const { helpers, seen, left } = person([
    ["Where do you want to sign in first?", "Linux tower and Build box"],
    ["Before you sign in", true],
    ["What should this account be called?", "Mine"],
    ["Sign in to ChatGPT", true],
    ["Signed in to ChatGPT", true],
    ["Sign in to ChatGPT", true],
    ["Signed in to ChatGPT", undefined],
  ])
  await openAccounts(helpers)
  assert.deepEqual(left, [])
  assert.deepEqual(asked, [
    ...["add tower Mine", "link new tower", "finish new tower"],
    ...["start new mini", "link new mini", "finish new mini"],
  ])
  assert.match(seen[4]!, /Your agents on Linux tower and Build box can use Mine now\..*On Mac mini, use the same account as on Linux tower and Build box\./s)
  // The one that is offline isn't offered, and nothing asks about an account that was compared.
  assert.match(seen.at(-1)!, /Your agents on Mac mini can use Mine now\./)
})

test("whoever stops on the second computer keeps the account on the first one", async () => {
  const { helpers, seen, left } = person([
    ["Your ChatGPT accounts", "Work"],
    ["Work", "Sign in on Mac mini"],
    ["Before you sign in", true],
    ["Sign in to ChatGPT", false],
  ])
  await openAccounts(helpers)
  assert.deepEqual(left, [])
  assert.match(seen[0]!, /Work \| Signed in on Linux tower and Build box\. Not on Mac mini and Old laptop/)
  assert.match(seen[1]!, /^Linux tower and Build box \| Signed in$.*^Sign in on Old laptop \| Can't be used$/ms)
  assert.deepEqual(asked, ["start work mini", "link work mini", "forget work mini"])
  assert.deepEqual(rows.map(({ on }) => on), [["tower", "box"]])
})

test("another account than on the first computer isn't taken for the same", async () => {
  answers = [{ error: "That is another ChatGPT account than on Linux tower, so nothing was saved here." }]
  const refused = person([
    ["Before you sign in", true],
    ["Sign in to ChatGPT", true],
    ["You may not be signed in to ChatGPT", undefined],
  ])
  assert.equal(await signInThere(refused.helpers, { id: "work", name: "Work" }, "mini"), undefined)
  assert.match(refused.seen.at(-1)!, /That is another ChatGPT account than on Linux tower/)

  // If nobody can tell, only the person can. Then a new session uses what they said.
  const unsure = { ...FITS, unsure: true } as Told
  const which = "You signed in as r…@example.com. Is that the account that you use as Work?"
  const begin: [string, boolean][] = [["Before you sign in", true], ["Sign in to ChatGPT", true]]
  const tries: [[string, string | undefined][], unknown, string[]][] = [
    [[[which, "Yes"]], { id: "work", name: "Work" }, ["same work mini"]],
    [[[which, "No, sign out here"]], undefined, ["remove work mini"]],
    [[[which, "Make it an account of its own"], ["What should this account be called?", "Private"]], { id: "own", name: "Private" }, ["own work mini Private"]],
    // Naming it isn't an answer yet if they stop there.
    [[[which, "Make it an account of its own"], ["What should this account be called?", undefined], [which, "Yes"]], { id: "work", name: "Work" }, ["same work mini"]],
    [[[which, undefined], ["You are signed in", undefined]], undefined, []],
  ]
  for (const [script, expected, then] of tries) {
    rows = [{ id: "work", name: "Work", on: ["tower", "box"], signedIn: true }]
    ;[asked, answers] = [[], [unsure]]
    const { helpers, left } = person([...begin, ...script])
    assert.deepEqual(await signInThere(helpers, { id: "work", name: "Work" }, "mini"), expected)
    assert.deepEqual(left, [])
    assert.deepEqual(asked, ["start work mini", "link work mini", "finish work mini", ...then])
  }
})

test("whoever didn't answer yet can do that later", async () => {
  rows.push({ id: "work", name: "Work", on: ["mini"], signedIn: true, more: { unsure: true } })
  const { helpers, seen, left } = person([
    ["Your ChatGPT accounts", "Work"],
    ["Work", "Mac mini"],
    ["You signed in. Is that the account that you use as Work?", "Yes"],
    ["You are signed in to Work", undefined],
  ])
  await openAccounts(helpers)
  assert.deepEqual(left, [])
  assert.deepEqual(asked, ["same work mini"])
  // Without "and" in between, nobody could tell which of them are one computer.
  assert.match(seen[0]!, /Signed in on Linux tower and Build box, and Mac mini\. Not on Old laptop/)
})

test("signing out of a Claude plan names the computer, and its page too", async () => {
  rows.push({ id: "work", name: "Work", on: ["mini"], signedIn: true })
  const { helpers, seen, left } = person([
    ["Your Claude plans", "Work"],
    ["Work", "Mac mini"],
    ["You are signed in to Work", true],
    ["Sign out of Work?", true],
  ])
  await openClaudePlans(helpers)
  assert.deepEqual(left, [])
  assert.match(seen[3]!, /Agents that use this plan on Mac mini stop/)
  assert.deepEqual(asked, ["remove work mini"])
  assert.equal(pageOf("a/b", "m&n"), "/ai/claude/a%2Fb?machine=m%26n")
})

/** What people do on the page meanwhile, which starts, signs in to and leaves computers by itself. */
const onPage = {
  begins: (on: string[], id = "new") => void rows.push({ id, name: "Mine", on, signedIn: false, more: { signingIn: true } }),
  signsIn: (machine: string) => void Object.assign(rows.find(({ on }) => on.includes(machine))!, { signedIn: true, more: {} }),
  leaves: (machine: string) => void (rows = rows.filter(({ on }) => !on.includes(machine))),
}
const says = async (seen: string[], what: string) => {
  for (const until = Date.now() + 15_000; !seen.some((one) => one.includes(what)); await sleep(50))
    assert.ok(Date.now() < until, `never said "${what}", but: ${seen.join("\n---\n")}`)
}
/** The address that they are told to open. */
const addressIn = (seen: string[]) => new URL(seen.find((one) => one.startsWith("Sign in to "))!.match(/http\S+/)![0])
const ADD: [string, string | boolean][] = [
  ["Where do you want to sign in first?", "Mac mini"],
  ["What should this plan be called?", "Mine"],
  ["Sign in to Mine", true],
]

test("the page leads through all computers for a new Claude plan, and OpenCode says how far it is", async () => {
  rows = []
  const { helpers, seen, all, left } = person([...ADD, ["Signed in to Claude", undefined]])
  const over = openClaudePlans(helpers)
  await says(all, "Waiting for you to sign in to Mine")
  // First the one that they chose, then the others. The one that is offline can't be used now.
  const address = addressIn(seen)
  assert.equal(address.pathname, "/ai/claude/new")
  assert.deepEqual([...address.searchParams], [["machine", "mini"], ["also", "mini"], ["also", "tower"]])
  assert.match(seen[2]!, /You sign in once on each computer\. The page then goes on with Linux tower and Build box, and you can stop at any point\./)
  onPage.begins(["tower", "box"])
  onPage.signsIn("mini")
  await says(all, "Your agents on Mac mini can use Mine now. The page goes on with Linux tower and Build box.")
  onPage.signsIn("tower")
  await over
  assert.deepEqual(left, [])
  assert.match(seen.at(-1)!, /^Signed in to Claude\nYour agents on Mac mini, and Linux tower and Build box can use Mine now\.$/)
  // Everything else begins on the page.
  assert.deepEqual(asked, ["add mini Mine"])
})

test("OpenCode notices who skips a computer or finishes later, also if nobody looks at it", async () => {
  rows = []
  const skips = person([...ADD, ["Signed in to Claude", undefined]])
  const skipped = openClaudePlans(skips.helpers)
  await says(skips.all, "Waiting for you")
  onPage.begins(["tower", "box"])
  onPage.leaves("mini")
  await sleep(2_500)
  onPage.signsIn("tower")
  await skipped
  assert.match(skips.seen.at(-1)!, /Your agents on Linux tower and Build box can use Mine now\. It isn't signed in on Mac mini yet\. Run \/swarm-claude to sign in there at any time\./)

  rows = []
  const { helpers, seen, left } = person(ADD, "Waiting for you")
  await openClaudePlans(helpers)
  onPage.begins(["tower", "box"])
  onPage.signsIn("mini")
  await says(seen, "The page goes on with")
  onPage.leaves("tower")
  await says(seen, "It isn't signed in on Linux tower and Build box yet.")
  assert.deepEqual(left, [])
  assert.deepEqual(rows.map(({ on }) => on), [["mini"]])
})

test("Alex signs in again to a Claude plan that isn't signed in any more, and reads first what that means", async () => {
  rows = [
    { id: "work", name: "Work", on: ["tower", "box"], signedIn: true },
    { id: "work", name: "Work", on: ["mini"], signedIn: false, more: { login: true, canSignIn: false } },
  ]
  const { helpers, all, left } = person([
    ["Your Claude plans", "Work"],
    ["Work", "Sign in on Mac mini"],
    ["You aren't signed in to Work", "Sign in"],
    ["Sign in to Work", true],
    ["Signed in to Claude", undefined],
  ])
  const over = openClaudePlans(helpers)
  await says(all, "Waiting for you to sign in to Work")
  // Nothing opens a browser here, as over SSH, so the address is there for any device. It is only for this computer.
  const before = all.find((one) => one.startsWith("Sign in to Work"))!
  const page = `${helpers.page()}/claude/work?machine=mini`
  assert.ok(before.includes(`You sign in on this page of your swarm, on any device:\n\n${page}\n\n`), before)
  for (const sentence of [
    "The plan has to be your own, and only you may use it.",
    "Everything that an agent reads for its work goes to Anthropic.",
    "The first time on a computer, Claude Code is downloaded, which takes a few minutes.",
  ])
    assert.ok(before.includes(sentence), before)
  onPage.signsIn("mini")
  await over
  assert.deepEqual(left, [])
  assert.match(all.at(-1)!, /Your agents on Mac mini can use Work now\./)
  assert.deepEqual(asked, ["start work mini"])
})

test("a sign-in to Claude that fails or takes too long says so, and Alex can try again", async () => {
  const mini = { id: "work", name: "Work", on: ["mini"], signedIn: false, more: { canSignIn: false } }
  rows = [mini]
  const { helpers, all, left } = person([
    ["Your Claude plans", "Work"],
    // This server doesn't have their other computers, so nothing asks which one.
    ["You aren't signed in to Work", "Sign in"],
    ["Sign in to Work", true],
    ["You aren't signed in to Work", true],
    ["Sign in to Work", true],
    ["You aren't signed in to Work", true],
    ["Sign in to Work", true],
    ["Signed in to Claude", undefined],
  ])
  machines = [MINI]
  const waits = async (times: number) => {
    for (const until = Date.now() + 15_000; all.filter((one) => one.startsWith("Waiting for you")).length < times; await sleep(50))
      assert.ok(Date.now() < until, all.join("\n---\n"))
  }
  waiting = { signingIn: true, canSignIn: false, preparing: 10 }
  const over = openClaudePlans(helpers)
  await waits(1)
  await sleep(100)
  waiting = { signingIn: true }
  Object.assign(rows[0]!, { more: { canSignIn: false, problem: "Claude Code couldn't be downloaded." } })
  await waits(2)
  assert.ok(all.some((one) => one.startsWith("You aren't signed in to Work\nClaude Code couldn't be downloaded.")), all.join("\n"))
  // The server only waits for so long.
  await sleep(100)
  Object.assign(rows[0]!, { more: { canSignIn: false } })
  await waits(3)
  assert.ok(all.some((one) => one.startsWith("You aren't signed in to Work\nThis sign-in took too long, or you cancelled it.")), all.join("\n"))
  onPage.signsIn("mini")
  await over
  assert.deepEqual(left, [])
  assert.deepEqual(asked, ["start work mini", "start work mini", "start work mini"])
})

test("an agent hears where the person has to sign in first, but can't do that", () => {
  const all: Choice[] = [
    { id: "work", name: "Work", machines: ["tower"] },
    { id: "work", name: "Work", machines: ["mini"], signInAt: "/ai/chatgpt/work" },
    { id: "max", name: "Max", machines: ["mini"], signInAt: "/ai/claude/max" },
    { id: "key", name: "Key" },
  ]
  assert.equal(connectionOn(TOWER, all, "work", true).id, "work")
  assert.throws(() => connectionOn(MINI, all, "Work", true), /“Work” isn't signed in on “Mac mini”\. The person can sign in with \/swarm-chatgpt\./)
  assert.throws(() => connectionOn(MINI, all, "Max", true), /The person can sign in with \/swarm-claude\./)
  // Without a name, only what works there counts.
  assert.equal(connectionOn(MINI, all, "", true).id, "key")
  // An agent that may not know the names doesn't learn that there is one.
  assert.throws(() => connectionOn(MINI, all, "Work", false), /Choose the AI connection by its exact name/)
})

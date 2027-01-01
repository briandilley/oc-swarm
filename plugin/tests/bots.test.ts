// The sessions of a person's bots in OpenCode, with a stand-in for Slack.

import assert from "node:assert/strict"
import { mkdir, readFile, writeFile } from "node:fs/promises"
import { dirname } from "node:path"
import { after, before, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { addBot } from "../../web/tests/a-bot.ts"
import { Slack } from "../../web/tests/slack.ts"
import { Swarm } from "../../web/tests/swarm.ts"
import { progress, start } from "../src/server.ts"
import { Cable } from "./cable.ts"
import { LocalAi } from "./local-ai.ts"
import { Computer } from "./terminal.ts"

const READS = "Everyone in the Slack thread reads what you write here."

let swarm: Swarm
let slack: Slack
let laptop: Computer
let machine = ""
let bot = ""
let cookie = ""
const ai = new LocalAi()

async function alex(method: string, path: string, body?: object) {
  const response = await fetch(`${swarm.url}/api${path}`, {
    method,
    headers: { cookie, "content-type": "application/json", "sec-fetch-site": "same-origin" },
    body: body && JSON.stringify(body),
  })
  const text = await response.text()
  assert.ok(response.ok, `${method} ${path}: ${response.status} ${text}`)
  cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie
  return text && JSON.parse(text)
}

async function until<T>(what: string, look: () => Promise<T | undefined | false> | T | undefined | false): Promise<T> {
  for (const deadline = Date.now() + 60_000; ; await sleep(200)) {
    const found = await look()
    if (found) return found
    if (Date.now() > deadline) throw new Error(`never: ${what}`)
  }
}

/** Waits until a thread shows something. */
const thread = (at: string, says: string) =>
  until(says, () => slack.in(at).some((text) => text.includes(says))).catch((error) => {
    throw new Error(`${error.message}, but:\n${slack.in(at).join("\n")}`)
  })

before(async () => {
  slack = await Slack.start()
  swarm = await Swarm.start(false, "plugin_bots")
  laptop = await Computer.start()
  await laptop.configure(await ai.start())
  await alex("POST", new URL(swarm.setupLink).pathname, { username: "alex", password: "correct horse battery" })
  // Now, because the first start prints the link for that.
  await swarm.restart({ SWARM_TEST_SLACK: slack.address })
  const [{ id: person }] = await alex("GET", "/people")
  const { id: host } = await alex("POST", "/hosts", { name: "Home server" })
  await alex("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
  machine = (await alex("GET", `/hosts/${host}`)).machines[0].id
  await alex("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
  await swarm.joinHost(host, (await alex("POST", `/hosts/${host}/code`)).code)
  await until("host", async () => (await alex("GET", `/hosts/${host}`)).online)
  await alex("PATCH", `/hosts/${host}/machines/${machine}`, {
    sandboxes: await swarm.sandboxes("alpine:3.20"),
    network: { network: "proxy" },
    shares: swarm.shares,
  })
  // Approved on a page that said nothing about bots yet.
  const started = await start({ server: swarm.url }, "laptop")
  await alex("POST", "/device-requests/answer", { code: started.code, approve: true, page: 9 })
  const answer = await progress({ server: swarm.url }, started.secret)
  assert.ok(answer.state === "approved")
  await mkdir(dirname(laptop.account), { recursive: true, mode: 0o700 })
  await writeFile(laptop.account, JSON.stringify({ server: swarm.url, username: "alex", token: answer.token }), { mode: 0o600 })
  await alex("PATCH", `/people/${person}`, { mayHaveBots: true })
  bot = await addBot(swarm, slack, alex, machine)
})

after(async () => {
  await laptop?.stop()
  await swarm?.stop()
  await slack?.stop()
  ai.stop()
})

test("Alex reads and writes in a thread of their bot from OpenCode, and knows before who reads that", async () => {
  const at = slack.write("U1", "<@UBOT> $ echo kept > notes.txt\nHello there", { channel: "C1" })
  await thread(at, "Done.")
  const terminal = await laptop.opencode()
  await terminal.command("/swarm")
  await terminal.shows("Sessions of your bots")
  assert.ok(!terminal.line().includes("Fern"))
  await terminal.pick("Approve this", "Search machines and sessions")
  await terminal.shows("such as using the sessions of your bots")
  await terminal.enter()
  const [, code] = await terminal.shows(/Your code is ([A-Z]{4}-[A-Z]{4})/)
  await alex("POST", "/device-requests/answer", { code, approve: true, page: 11 })
  // It goes on where it was.
  await terminal.shows("Search machines and sessions")
  await terminal.shows(/Fern: Checking the kernel/)
  await terminal.capture("bots-list")
  await terminal.pick("Fern", "Search machines and sessions")
  await terminal.shows("Hello there")
  await terminal.shows(READS)
  await terminal.capture("bots-session")
  assert.ok(!slack.in(at).some((text) => text.includes("from OpenCode")))

  await terminal.type("Thanks for that")
  await terminal.enter()
  await thread(at, "Alex wrote from OpenCode")
  await until("the answer", () => slack.in(at).filter((text) => text.includes("Thanks for that")).length === 2)
  await until("the answer here", () => terminal.count("Thanks for that") >= 2)
  // What someone writes in the thread is here too, with who it was.
  slack.write("U1", "And from Slack", { channel: "C1", thread: at })
  await terminal.shows(/\[.* wrote\] > And from Slack/)
  await terminal.shows(READS)

  // Its page has the rest.
  await terminal.command("/swarm-model")
  await terminal.shows("you choose it on its page")
  // The address goes on in the next line.
  await terminal.shows(`/bots/${bot.slice(0, 8)}`)
  await terminal.type("\x1b")
  await terminal.hides("you choose it on its page")
  await terminal.command("/swarm-without-asking")
  await terminal.shows("When the agents of a bot ask")
  await terminal.type("\x1b")
  await terminal.hides("When the agents of a bot ask")
  await terminal.command("/diff")
  await terminal.shows("doesn't open here")
  await terminal.command("/swarm-details")
  await terminal.shows("Bot: Fern in Slack")
  await terminal.capture("bots-details")
  assert.ok(!terminal.line().includes("/sandboxes/"))
  await terminal.type("\x1b")

  // The list beside a chat has it too.
  await terminal.command("/swarm-list")
  await terminal.shows(/Sessions of your bots.*Fern: Checking the kernel/)
  await terminal.close()
})

test("Alex answers and stops an agent of their bot in OpenCode, and the thread sees who it was", async () => {
  await alex("PATCH", `/bots/${bot}`, { commands: "always" })
  const terminal = await laptop.opencode()
  await terminal.command("/swarm")
  await terminal.pick("Fern", "Search machines and sessions")
  await terminal.shows(READS)
  const [{ id }] = (await alex("GET", "/bots/sessions")).sessions
  const at = swarm.database(`SELECT thread FROM bot_threads WHERE session_id = '${id}'`)
  slack.write("U1", "$ echo two\nTwo of them", { channel: "C1", thread: at })
  await terminal.shows("The remote agent asks")
  await terminal.shows("echo two")
  await terminal.capture("bots-question")
  // The thread calls people already, and only the bot's page changes when it asks.
  assert.ok(!terminal.line().includes("everything after it"))
  assert.ok(!terminal.line().includes("needs your answer"))
  await sleep(2_000)
  await terminal.enter()
  await thread(at, "Allowed once by <@U1>.")
  await thread(at, "Two of them")
  await terminal.shows("Two of them")
  assert.deepEqual(terminal.notifications().filter((text) => text.includes("needs your answer")), [])

  await alex("PATCH", `/bots/${bot}`, { commands: "never" })
  await terminal.shows(READS)
  await terminal.type("$ sleep 600")
  await terminal.enter()
  await thread(at, "1 step")
  await terminal.type("\x1b")
  await terminal.type("\x1b")
  await thread(at, "Stopped by <@U1>. Write here to go on.")

  // Whoever loses the bot sees nothing new, and nothing that they write arrives.
  await alex("PUT", `/all-bots/${bot}/stopped`, { stopped: true })
  await terminal.shows("This doesn't exist.")
  await terminal.capture("bots-lost")
  await terminal.type("Never of all")
  await terminal.enter()
  await terminal.shows(/Never of all.*This doesn't exist\..*This doesn't exist\./)
  await alex("PUT", `/all-bots/${bot}/stopped`, { stopped: false })
  await sleep(2_000)
  assert.ok(!slack.in(at).some((text) => text.includes("Never of all")))
  await terminal.close()
})

test("an Enter that was for the prompt opens nothing from a list that just came", async () => {
  const cable = await Cable.to(swarm.url)
  const account = await readFile(laptop.account, "utf8")
  await writeFile(laptop.account, JSON.stringify({ ...JSON.parse(account), server: cable.url }))
  const letGo = cable.holdAll("GET /api/device/bots/sessions ")
  const terminal = await laptop.opencode()
  try {
    await terminal.command("/swarm")
    await terminal.shows("Asking the swarm's server")
    // Alex types what they look for, and only then the list comes.
    await terminal.type("Fern")
    letGo()
    await terminal.shows("Search machines and sessions")
    await terminal.enter()
    await sleep(1_000)
    await terminal.shows("Search machines and sessions")
    assert.ok(!terminal.line().includes("Set up Linux containers first"))
    await terminal.pick("Fern", "Search machines and sessions")
    await terminal.shows(READS)
  } finally {
    await terminal.close()
    await writeFile(laptop.account, account)
    await cable.stop()
  }
})

test("neither the agent nor the thread gets what Alex stopped with Esc before it left", async () => {
  await alex("PATCH", `/bots/${bot}`, { commands: "never" })
  const [{ id }] = (await alex("GET", "/bots/sessions")).sessions
  const at = swarm.database(`SELECT thread FROM bot_threads WHERE session_id = '${id}'`)
  const cable = await Cable.to(swarm.url)
  const account = await readFile(laptop.account, "utf8")
  await writeFile(laptop.account, JSON.stringify({ ...JSON.parse(account), server: cable.url }))
  const terminal = await laptop.opencode()
  const write = async (text: string) => {
    await terminal.type(text)
    await terminal.enter()
  }
  const isAtWork = async () => (await alex("GET", "/bots/sessions")).sessions.some((one: { id: string; state: string }) => one.id === id && one.state === "working")
  try {
    await terminal.command("/swarm")
    await terminal.pick("Fern", "Search machines and sessions")
    await terminal.shows(READS)
    await write("$ sleep 601")
    await until("the work", isAtWork)
    await until("the command in the thread", () => slack.in(at).some((text) => text.includes("sleep 601")))
    // The first is on its way, and the second waits for it.
    const leaves = cable.hold(`POST /api/device/sessions/${id}/prompts`)
    await write("Penguins on their way")
    const letGo = await leaves
    await write("Walruses behind them")
    await terminal.shows("Walruses behind them")
    await terminal.escape()
    await terminal.escape()
    // OpenCode comes back to both at once, because its own Esc goes on with what waits.
    letGo()
    await terminal.shows("This wasn't sent, because it was stopped before: Penguins on their way")
    await terminal.shows("Not sent, because you stopped it before. Send it again if you still want that.")
    await terminal.capture("bots-not-sent")
    await write("Otters after that")
    await until("the answer in the thread", () => slack.in(at).filter((text) => text.includes("Otters after that")).length === 2)
    await sleep(5_000)
    const thread = slack.in(at).join("\n")
    const agent = swarm.database(`SELECT string_agg(entry::text, ' ') FROM session_entries WHERE session_id = '${id}'`)
    const waiting = swarm.database(`SELECT coalesce(string_agg(text, ' '), '') FROM session_prompts WHERE session_id = '${id}'`)
    assert.ok(agent.includes("Otters after that"))
    for (const text of ["Penguins", "Walruses"])
      for (const place of [thread, agent, waiting]) assert.ok(!place.includes(text), `${text} arrived:\n${place}`)
  } finally {
    await terminal.close()
    await writeFile(laptop.account, account)
    await cable.stop()
  }
})

test("Alex hears that an agent of their bot has worked for hours, and gets to its session from there", async () => {
  swarm.finishReply = () => {}
  const before = swarm.finishReply
  const at = slack.write("U1", "<@UBOT> Half ... of it", { channel: "C1" })
  await until("it began", () => swarm.finishReply !== before)
  const id = swarm.database(`SELECT session_id FROM bot_threads WHERE thread = '${at}'`)
  const terminal = await laptop.opencode()
  // OpenCode only notifies people who look at something else.
  await terminal.leave()
  swarm.hasWorked(4, id)
  await terminal.shows(/An agent has worked for 4 hours: Fern: .* on Linux containers ctrl\+y to see it/, 90_000)
  await terminal.capture("bots-long-work")
  const about = () => terminal.notifications().filter((text) => text.includes("worked for"))
  await until("the notification", () => about().length > 0)
  assert.match(about().join(), /^Fern: .* has worked for 4 hours$/)
  await terminal.control("y")
  await terminal.shows(READS)
  await terminal.hides("An agent has worked")
  await terminal.shows("Has worked for 4 hours.")
  swarm.finishReply()
  await thread(at, "Done.")
  await terminal.close()
})

test("a local agent doesn't get into the sessions of a bot", async () => {
  const [{ id }] = (await alex("GET", "/bots/sessions")).sessions
  const terminal = await laptop.opencode()
  for (const [tool, more] of [["remote_read", {}], ["remote_send", { prompt: "Never" }], ["remote_stop", {}]] as const) {
    ai.returned = ""
    await terminal.type(`${tool} ${JSON.stringify({ session: id, ...more })}`)
    await terminal.enter()
    await until(tool, () => ai.returned.includes("belongs to a bot"))
  }
  await terminal.close()
})

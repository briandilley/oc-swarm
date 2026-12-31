// Whether OpenCode calls our plugins where they need it, with the whole daemon. OpenCode takes a hook
// with any name, so one that it doesn't know any more is just never called, and nothing says so. The
// other tests of these plugins only imitate OpenCode, and couldn't notice.

import assert from "node:assert/strict"
import { mkdirSync, readdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { after, afterEach, before, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"
import { fileURLToPath } from "node:url"

import { KEY, PICTURE, says, until, Whole } from "./whole.mjs"

const DAEMON = fileURLToPath(new URL("../../target/sandbox/agent-daemon.mjs", import.meta.url))
/** More than fits into the model, so that OpenCode sums up the conversation. */
const TOO_MUCH = 127_500

const riley = new Whole()
before(async () => {
  await riley.open()
  await riley.start(DAEMON)
})
after(() => riley.close())
afterEach(() => {
  riley.answer = says
  riley.isGone = false
})

/** A new session, with the folder that it works in. */
function begin() {
  const session = crypto.randomUUID()
  const folder = join(riley.folders.workspace, session)
  mkdirSync(folder, { recursive: true })
  return { session, folder }
}
const use = (session, tool, input) => riley.turn(session, `tool: ${tool} ${JSON.stringify(input)}`)
const resultsOf = (entries) => entries.filter(({ type }) => type === "result").map(({ text }) => text).join("\n")
/** What agents asked the AI service since then, without titles. */
const askedSince = (count) => riley.asked.slice(count).filter(({ body }) => body.tools)

test("requests get the key as they leave, and nothing on the disk has it", async () => {
  const { session } = begin()
  await riley.turn(session, "Hello")
  assert.deepEqual([...new Set(riley.asked.map(({ key }) => key))], [`Bearer ${KEY}`])
  riley.answer = () => ({ refused: 401, text: `Wrong key: ${KEY}` })
  const entries = await riley.turn(session, "Again")
  assert.match(JSON.stringify(entries), /Wrong key: \[key removed\]/)
  for (const file of readdirSync(riley.home, { recursive: true, withFileTypes: true })) {
    const path = join(file.parentPath, file.name)
    if (file.isFile()) assert.ok(!readFileSync(path, "latin1").includes(KEY), path)
  }
})

test("agents hear what the workspace tells them", async () => {
  const { session, folder } = begin()
  writeFileSync(join(folder, "AGENTS.md"), "Always count the penguins.")
  const count = riley.asked.length
  await riley.turn(session, "Hello")
  assert.match(askedSince(count)[0].text, /Always count the penguins\./)
})

test("a link out of the folder of a session needs an answer, and a command only one", async () => {
  const [{ session, folder }, other] = [begin(), begin()]
  writeFileSync(join(other.folder, "note.txt"), "Milk")
  symlinkSync(other.folder, join(folder, "link"))
  riley.asks = []
  assert.match(resultsOf(await use(session, "read", { path: "link/note.txt" })), /Milk/)
  assert.deepEqual(riley.asks.map(({ input }) => input["outside its folder"]), [join(other.folder, "*")])
  riley.asks = []
  const command = { command: "cat note.txt", workdir: other.folder, description: "Reads it" }
  assert.match(resultsOf(await use(session, "shell", command)), /Milk/)
  assert.deepEqual(riley.asks.map(({ name, input }) => [name, input]), [["shell", command]])
})

test("agents ask their AI service nothing while the sandbox is gone", async () => {
  const { session } = begin()
  await riley.turn(session, "Hello")
  const id = await riley.send(session, 'tool: shell {"command":"sleep 1","description":"Waits"}')
  await until(() => riley.running.size, () => riley.log)
  const count = riley.asked.length
  riley.isGone = true
  await until(() => !riley.running.size)
  await sleep(3000)
  assert.equal(riley.asked.length, count)
  riley.isGone = false
  await until(() => {
    const entries = riley.entries.get(session)
    return entries.slice(entries.findIndex((one) => one.id === id)).some(({ type }) => type === "ended")
  }, () => riley.log)
  assert.equal(askedSince(count).length, 1)
})

test("a summary has no picture that the service refused, and counts for the model that made it", async () => {
  const { session, folder } = begin()
  const picture = PICTURE.toString("base64")
  writeFileSync(join(folder, "dot.png"), PICTURE)
  const count = riley.asked.length
  let used = 10
  riley.answer = (body) => {
    const text = JSON.stringify(body)
    if (JSON.stringify(body.messages.at(-1)).includes("MUST summarize the conversation")) return { text: "## Important Context\n- In short" }
    return text.includes(picture) ? { refused: 400, text: "This picture is broken" } : { ...says(body), used }
  }
  await riley.turn(session, "See this", [{ name: "dot.png", path: "dot.png", bytes: PICTURE.length }])
  used = TOO_MUCH
  await riley.turn(session, "Too much")
  used = 10
  await riley.turn(session, "After the summary")
  const requests = askedSince(count)
  assert.ok(requests[0].text.includes(picture))
  assert.ok(requests.at(-1).text.includes("In short"), "OpenCode didn't sum up the conversation")
  assert.deepEqual(requests.slice(1).filter(({ text }) => text.includes(picture)), [])

  const { body } = await riley.ask(`sessions/${session}/usage`, { counted: {} })
  assert.ok(body.used.length > 3, JSON.stringify(body))
  assert.deepEqual([...new Set(body.used.map(({ model }) => model))], ["small"])
})

test("what agents are told about where they work comes first, and stays", async () => {
  const { session, folder } = begin()
  writeFileSync(join(folder, "AGENTS.md"), "Always count the penguins.")
  const count = riley.asked.length
  let used = 10
  riley.answer = (body) => {
    const isSummary = JSON.stringify(body.messages.at(-1)).includes("MUST summarize the conversation")
    return isSummary ? { text: "## Important Context\n- In short" } : { ...says(body), used }
  }
  const told = "You work on the machine Workshop."
  await riley.turn(session, "Hello", [], { told })
  // Only a session's first prompt brings it.
  await riley.turn(session, "Again", [], { told: "You work on the moon." })
  used = TOO_MUCH
  const network = "The network has changed. You only reach approved sites."
  await riley.turn(session, "Too much", [], { network })
  used = 10
  await riley.turn(session, "After the summary")
  const requests = askedSince(count)
  const summary = requests.findIndex(({ body }) => JSON.stringify(body.messages).includes("In short"))
  assert.ok(summary > 0, "OpenCode didn't sum up the conversation")

  const start = ({ body }) => JSON.stringify(body.messages[0])
  assert.match(start(requests[0]), /repository's own instructions count more.*machine Workshop\..*count the penguins\./)
  // Otherwise the AI service would have to read everything anew.
  for (const request of requests.filter(({ body }) => !JSON.stringify(body.messages.at(-1)).includes("MUST summarize")))
    assert.equal(start(request), start(requests[0]))
  const said = requests.map(({ text }) => text.split(network).length - 1)
  assert.deepEqual(said.slice(0, 3), [0, 0, 1])
})

// The last one, because the daemon starts again in it.
test("what the end of the daemon interrupted doesn't go on by itself", async () => {
  const { session } = begin()
  await riley.turn(session, "Hello")
  riley.answer = () => ({ hangs: true })
  const count = riley.asked.length
  await riley.send(session, "Do it once")
  await until(() => askedSince(count).length, () => riley.log)
  await riley.end(true)
  riley.answer = says
  const [asked, known] = [riley.asked.length, riley.entries.get(session).length]
  await riley.start(DAEMON)
  await until(() => riley.entries.get(session).slice(known).some(({ type }) => type === "ended"), () => riley.log)
  assert.equal(riley.asked.length, asked)
  await riley.turn(session, "And now?")
  assert.match(askedSince(asked)[0].text, /You were interrupted here, and everything you had running was ended/)
})

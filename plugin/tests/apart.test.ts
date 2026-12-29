// Which calls of a local agent reach a remote session, without an OpenCode. `local-agents.test.ts` has a real one.

import assert from "node:assert/strict"
import { mkdtempSync, rmSync } from "node:fs"
import { mkdir, readdir, symlink } from "node:fs/promises"
import { tmpdir } from "node:os"
import { basename, dirname, join } from "node:path"
import { after, test } from "node:test"

const home = mkdtempSync(join(tmpdir(), "apart-"))
process.env.XDG_DATA_HOME = home
const { keepApart, NOT_YOURS, UNSURE } = await import("../src/apart.ts")
const { folderOf, machineAt } = await import("../src/native-session.ts")

const [REMOTE, LOCAL, BROKEN] = ["ses_remote", "ses_local", "ses_broken"]
/** A program chose this ID for a session on a machine. */
const CHOSEN = "ses of a program"
type Hook = (event: object) => Promise<void>
const hooks: Record<string, Hook> = {}
const context = {
  location: { directory: "/home/alex/project" },
  tool: { hook: async (name: string, hook: Hook) => void (hooks[name] = hook) },
}
const apart = keepApart(context as never, async (id) => {
  if (id === BROKEN || /^sessions:|x{300}/.test(id)) throw new Error("the database is busy")
  if (![REMOTE, LOCAL, CHOSEN].includes(id)) throw Object.assign(new Error("none"), { _tag: "SessionNotFoundError" })
  return id !== LOCAL
})

/** What OpenCode says about a call, with only the beginning of a long text. */
const call = (route: string, sent?: unknown, more: object = {}) => {
  const text = sent === undefined || typeof sent === "string" ? sent : JSON.stringify(sent)
  const body = text && text.length > 500 ? `${text.slice(0, 500)}…` : text
  const [method, url] = route.split(" ") as [string, string]
  const input = { method, url: `opencode://${url}`, ...(body && { body }), ...more }
  return apart.refusal({ action: "opencode_api", resources: [`${method} ${url.split("?")[0]}`], metadata: { input } })
}

const long = "x".repeat(600)

after(() => rmSync(home, { recursive: true }))

test("who has no remote session isn't refused anything because it's unclear", async () => {
  assert.equal(await call("POST /api/session", { title: long }), undefined)
  assert.equal(await call(`GET /api/session/${REMOTE}`), NOT_YOURS)
  await mkdir(folderOf("Linux containers"), { recursive: true })
  assert.equal(await call("POST /api/session", { title: long }), UNSURE)
})

test("nothing of the API reaches a remote session, also what isn't there yet", async () => {
  for (const route of [
    `GET /api/session/${REMOTE}/message`,
    `POST /api/session/${REMOTE}/form/frm_1/reply`,
    `POST /api/experimental/session/${REMOTE}/wait`,
    `GET /api/session/ses%5Fremote`,
    `GET /api/new/${REMOTE}/thing`,
    `GET /api/session?parentID=${REMOTE}`,
    `GET /api/experimental/job?sessionID=${REMOTE}`,
    `GET /api/session/${LOCAL}/compare/${REMOTE}`,
    `GET /api/session/${BROKEN}`,
    `GET /api/form?location[directory]=${encodeURIComponent(folderOf("Linux containers"))}`,
  ])
    assert.equal(await call(route), NOT_YOURS, route)
  assert.equal(await call("GET /api/form", undefined, { directory: folderOf("Linux containers") }), NOT_YOURS)
  assert.equal(await call("POST /api/session", { parentID: REMOTE }), NOT_YOURS)
  assert.equal(await call("POST /api/session", { location: { directory: folderOf("Linux containers") } }), NOT_YOURS)
  assert.equal(await call("POST /api/experimental/automation", { action: { to: { session: REMOTE } } }), NOT_YOURS)
})

test("what nobody can tell is refused", async () => {
  assert.equal(await call("POST /api/session", { title: long, parentID: REMOTE }), UNSURE)
  assert.equal(await call("POST /api/session"), UNSURE)
  assert.equal(await call("POST /api/session", "<42 bytes>"), UNSURE)
  assert.equal(await call("POST /api/experimental/automation/aut_1/run"), UNSURE)
  assert.equal(await call("PATCH /api/experimental/automation/aut_1", { name: "x" }), UNSURE)
  assert.equal(await call("GET /api/new?words=secret"), UNSURE)
  assert.equal(await call("GET /api/sessions/all"), UNSURE)
  assert.equal(await call("GET /api/session/%"), UNSURE)
  assert.equal(await call("GET /api/project/p1/sessions"), UNSURE)
  assert.equal(await call(`POST /api/session/${LOCAL}/merge`, { text: long, with: REMOTE }), UNSURE)
  assert.equal(await apart.refusal({ action: "opencode_api", resources: [] }), UNSURE)
})

test("everything else goes on as before", async () => {
  for (const route of ["GET /api/session?limit=5", "GET /api/session/active", "GET /api/agent", "GET /api/experimental/automation"])
    assert.equal(await call(route), undefined, route)
  // A session that is named is clear, however long the prompt is, and whatever it says.
  assert.equal(await call(`POST /api/session/${LOCAL}/prompt`, { text: `What is ${REMOTE}? ${long}` }), undefined)
  assert.equal(await call("POST /api/session", { title: "session cleanup", parentID: LOCAL }), undefined)
  assert.equal(await call("POST /api/experimental/generate/text", { prompt: long }), undefined)
  // OpenCode says itself that there is none.
  assert.equal(await call("GET /api/session/ses_gone/message"), undefined)
  assert.equal(await apart.refusal({ action: "shell", resources: [`echo ${REMOTE}`] }), undefined)
})

test("no tool gets a remote session, and only OpenCode's own ones no folder of a machine", async () => {
  await apart.before()
  const use = (input: unknown, namespace?: string) => hooks["execute.before"]!({ tool: "x", info: { options: { namespace } }, input })
  await assert.rejects(use({ sessionID: REMOTE, text: "Hi" }), { message: NOT_YOURS })
  await assert.rejects(use({ to: [{ session: REMOTE }] }), { message: NOT_YOURS })
  await assert.rejects(use({ directory: folderOf("Linux containers") }, "opencode.session"), { message: NOT_YOURS })
  await assert.rejects(use({ directory: ` ${folderOf("Linux containers")} ` }, "opencode.session"), { message: NOT_YOURS })
  await use({ sessionID: LOCAL, text: `See ${REMOTE}` }, "opencode.session")
  await use({ path: folderOf("Linux containers") })
  await use(undefined)
  // Also where OpenCode only asks for a permission.
  const asks = { action: "opencode_session_move", resources: ["/home/alex"], metadata: { input: { sessionID: REMOTE } } }
  assert.equal(await apart.refusal(asks), NOT_YOURS)
  assert.equal(await apart.refusal({ action: "opencode_session_create", resources: [folderOf("Linux containers")] }), NOT_YOURS)
})

test("a file can begin like the ID of a session, also if that can't be looked up", async () => {
  await apart.before()
  const write = (content: string) => hooks["execute.before"]!({ tool: "write", input: { path: "a.yml", content } })
  await write("sessions:\n  - one")
  await write(`sessions:${"y".repeat(200_000)}`)
  await write(`ses_${long}`)
  await assert.rejects(write(BROKEN), { message: NOT_YOURS })
  await assert.rejects(write(CHOSEN), { message: NOT_YOURS })
})

test("the folder of a machine is the same one, however it is written", async () => {
  const machine = folderOf("Linux containers")
  await mkdir(machine, { recursive: true })
  const link = join(home, "link")
  await symlink(dirname(machine), link)
  const [name, other] = ["Linux containers", join(home, "other")]
  assert.equal(await machineAt(machine), name)
  assert.equal(await machineAt(join(link, name)), name)
  assert.equal(await machineAt(`${machine}/../${name}/.`), name)
  // Also below it, where nothing is yet.
  for (const place of [machine, join(link, name), `${other}/../link/${name}`])
    assert.equal(await machineAt(join(place, "new/one")), name, place)
  assert.equal(await machineAt(join(link, "New machine")), "New machine")
  for (const place of [home, other, dirname(machine), link, `${machine}/../..`, `${dirname(machine)}-2/${name}`])
    assert.equal(await machineAt(place), undefined, place)
})

test("the folder of a machine is the same one in other letters, where the system says so", async (t) => {
  const machine = folderOf("Linux containers")
  const loud = join(dirname(home), basename(home).toUpperCase())
  if (!(await readdir(loud).catch(() => undefined))) return t.skip("this system tells letters apart")
  const name = "Linux containers"
  assert.equal(await machineAt(machine.replace(home, loud).replace(name, "LINUX Containers")), name)
  assert.equal(await machineAt(join(loud, "LINK", "linux containers")), name)
  // What isn't there yet has the letters that were given, and is still below it.
  assert.equal(await machineAt(join(loud, "LINK", "linux containers", "new/one")), name)
  assert.equal(await call("POST /api/session", { location: { directory: join(loud, "LINK/linux containers/new") } }), NOT_YOURS)
})

test("a search leaves out what is in remote sessions", async () => {
  await apart.after()
  const found = async (output: unknown, namespace = "opencode.session") => {
    const event = { status: "completed", info: { options: { namespace } }, result: { output, content: [{ type: "text", text: JSON.stringify(output) }] } }
    await hooks["execute.after"]!(event)
    return event.result
  }
  const [mine, theirs] = [{ sessionID: LOCAL, matches: [{ text: "one" }] }, { sessionID: REMOTE, matches: [{ text: "secret" }] }]
  const { output, content } = await found({ results: [mine, theirs], total: 2 })
  assert.deepEqual(output, { results: [mine], total: 2 })
  assert.deepEqual(content, [{ type: "text", text: JSON.stringify(output) }])
  assert.deepEqual((await found(theirs)).output, {})
  assert.deepEqual((await found({ results: [mine] })).output, { results: [mine] })
  // What other tools say is theirs.
  assert.deepEqual((await found([theirs], "other")).output, [theirs])
})

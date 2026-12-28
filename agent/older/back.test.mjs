// Whether people can go back to the OpenCode from before, and forward again, without losing any
// conversation. This is the only proof for `goesBackTo` in the label of the program.
//
// The older program is this daemon with the older OpenCode in this folder, whose packages nothing
// else uses. When the daemon gets a newer OpenCode, the one that it had moves here. `../try.mjs`
// brings a program that is already built instead.

import assert from "node:assert/strict"
import { execFileSync, spawnSync } from "node:child_process"
import { cpSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"
import { fileURLToPath } from "node:url"

import { labelOf } from "../label.mjs"
import { PATH, PICTURE, says, until, Whole } from "../tests/whole.mjs"

const repository = fileURLToPath(new URL("../../", import.meta.url))
const NEWER = join(repository, "target/sandbox/agent-daemon.mjs")
const top = realpathSync(mkdtempSync(join(tmpdir(), "older-")))
const OLDER = join(top, "target/sandbox/agent-daemon.mjs")
const GIVEN = process.env.SWARM_OLDER_PROGRAM
/** More than fits into the model, so that OpenCode sums up the conversation. */
const TOO_MUCH = 127_500

const riley = new Whole()

function buildOlder() {
  // The same source and the same build, but with the packages in this folder.
  for (const part of ["agent/src", "agent/build.mjs", "agent/label.mjs", "agent/threads.mjs", "agent/tsconfig.json", "plugin/src"])
    cpSync(join(repository, part), join(top, part), { recursive: true })
  cpSync(join(repository, "agent/older/package-lock.json"), join(top, "agent/package-lock.json"))
  symlinkSync(join(repository, "crates"), join(top, "crates"))
  symlinkSync(join(repository, "agent/older/node_modules"), join(top, "agent/node_modules"))
  for (const [program, ...words] of [["node_modules/.bin/tsc"], [process.execPath, "build.mjs", "--without-older"]])
    execFileSync(program, words, { cwd: join(top, "agent"), stdio: "inherit" })
}

before(async () => {
  // It writes files next to itself, so it gets a folder of its own.
  if (GIVEN) cpSync(GIVEN, OLDER)
  else buildOlder()
  await riley.open()
})

after(async () => {
  await riley.close()
  rmSync(top, { recursive: true, force: true })
})

/** Before each change, a check like the one that a host does. */
function check(program, name) {
  const home = join(top, name)
  cpSync(riley.home, home, { recursive: true })
  const { status, stdout, stderr } = spawnSync(process.execPath, [program, "check", home], { encoding: "utf8", env: { ...process.env, PATH } })
  assert.deepEqual({ status, stdout }, { status: 0, stdout: "works\n" }, stderr)
  rmSync(home, { recursive: true })
}

const heard = (text) => riley.asked.findLast(({ body }) => body.tools && body.messages.some((one) => one.role === "user" && JSON.stringify(one).includes(text)))

const isAboutSummary = ({ messages }) => JSON.stringify(messages.at(-1)).includes("MUST summarize the conversation")

/** Sessions with everything that people have in theirs, and what the AI service has to hear of each later. */
async function work(name) {
  const [full, long, stopped] = [0, 1, 2].map(() => crypto.randomUUID())

  mkdirSync(join(riley.folders.workspace, full), { recursive: true })
  writeFileSync(join(riley.folders.workspace, full, "dot.png"), PICTURE)
  await riley.turn(full, `See the picture of ${name}`, [{ name: "dot.png", path: "dot.png", bytes: PICTURE.length }])
  await riley.turn(full, `tool: write ${JSON.stringify({ path: "note.txt", content: `Note of ${name}` })}`)
  const read = await riley.turn(full, `tool: read ${JSON.stringify({ path: "note.txt" })}`)
  assert.ok(read.some(({ type, text }) => type === "result" && text.includes(`Note of ${name}`)), JSON.stringify(read))
  const ran = await riley.turn(full, `tool: shell ${JSON.stringify({ command: `echo "It's" ${name}`, description: "Says it" })}`)
  assert.ok(ran.some(({ type, text }) => type === "result" && text.includes(`It's ${name}`)), JSON.stringify(ran))
  const help = { agent: "general", description: "Helps", prompt: `Help with ${name}` }
  await riley.turn(full, `tool: subagent ${JSON.stringify(help)}`)
  await until(() => heard(`Help with ${name}`))

  await riley.turn(long, `Long ago in ${name}`)
  // OpenCode takes a summary only with one of its headings.
  const summary = `In short: ${name}`
  const sumUp = (body) => isAboutSummary(body) && { text: `## Important Context\n- ${summary}` }
  riley.answer = (body) => sumUp(body) || { ...says(body), used: TOO_MUCH }
  await riley.turn(long, `Too much for ${name}`)
  riley.answer = (body) => sumUp(body) || says(body)
  await riley.turn(long, `After the summary of ${name}`)
  assert.ok(heard(`After the summary of ${name}`)?.text.includes(summary), "OpenCode didn't sum up the conversation")

  await riley.turn(stopped, `Begin with ${name}`)
  riley.answer = () => ({ hangs: true })
  await riley.send(stopped, `In the middle of ${name}`)
  await until(() => heard(`In the middle of ${name}`))
  riley.answer = says

  return [
    [full, [`See the picture of ${name}`, PICTURE.toString("base64"), `Note of ${name}`, `It's ${name}`, `Help with ${name}`]],
    [long, [`In short: ${name}`, `After the summary of ${name}`]],
    [stopped, [`Begin with ${name}`, `In the middle of ${name}`]],
  ]
}

test("the label names exactly the version that this goes back to", () => {
  const [older, newer] = [labelOf(OLDER), labelOf(NEWER)]
  assert.notEqual(older.openCode, newer.openCode)
  assert.notEqual(older.source, newer.source)
  assert.deepEqual(newer.goesBackTo, [older.openCode])
  // Nobody tried any for the one that was built here.
  if (!GIVEN) assert.deepEqual(older.goesBackTo, [])
})

test("every session goes on after going back and forward again", async () => {
  /** Each session, and what the AI service has to hear of it. */
  const all = []
  for (const [name, program] of [["older one", OLDER], ["newer one", NEWER], ["older two", OLDER], ["newer two", NEWER]]) {
    if (all.length) check(program, name)
    await riley.start(program)
    for (const [index, [session, before]] of all.entries()) {
      const prompt = `Go on in ${name} with ${index}`
      const entries = await riley.turn(session, prompt)
      assert.deepEqual({ type: "ended" }, { type: entries.at(-1).type, ...(entries.at(-1).problem && { problem: entries.at(-1).problem }) })
      const { text } = heard(prompt)
      for (const one of before) assert.ok(text.includes(one), `${name} forgot "${one.slice(0, 40)}": ${text}`)
      before.push(prompt)
    }
    all.push(...(await work(name)))
    // In the middle of a turn.
    await riley.end(true)
  }

  // The server only asks for what is new after a change, so its copy has to be the same as all of it.
  const known = new Map([...riley.entries].map(([session, entries]) => [session, entries.map(({ n, type }) => `${n} ${type}`)]))
  riley.entries = new Map([...known.keys()].map((session) => [session, []]))
  await riley.start(NEWER)
  for (const [session, entries] of known) {
    await until(() => riley.entries.get(session).length >= entries.length)
    assert.deepEqual(riley.entries.get(session).slice(0, entries.length).map(({ n, type }) => `${n} ${type}`), entries)
  }
})

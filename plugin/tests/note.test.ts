import assert from "node:assert/strict"
import { test } from "node:test"

import { canClone, noteOf } from "../src/note.ts"
import type { OpenSession } from "../src/server.ts"

const REST = {
  state: "idle",
  aiConnectionId: "a",
  needsConnection: false,
  modelGone: false,
  problem: null,
  stoppedBecause: null,
  endedBecause: null,
  offline: false,
  behind: false,
  waiting: [],
} as unknown as OpenSession
const AROUND = {
  works: false,
  lost: false,
  stops: false,
  refused: undefined as string | undefined,
  slow: false,
  told: "",
  interrupted: false,
  lists: true,
  server: "https://swarm.test",
}
const note = (now: Partial<OpenSession>, around: Partial<typeof AROUND> = {}) =>
  noteOf({ ...REST, ...now }, { ...AROUND, ...around })

test("a session that is fine says nothing above the prompt", () => {
  assert.equal(note({}), undefined)
  assert.equal(note({ state: "working" }, { works: true }), undefined)
  // Every prompt starts like this for a moment.
  assert.equal(note({ state: "starting" }, { works: true }), undefined)
  assert.equal(noteOf(undefined, AROUND), undefined)
})

test("what keeps a session from going on comes with what helps, and its reason only once", () => {
  const problem = "The repository has no such branch."
  const failed = { state: "notCloned", problem } as const
  const again = "Run /swarm-clone to clone the repository again, or /swarm to start another session."
  assert.deepEqual(note(failed), { text: `${problem}\n${again}`, needed: true })
  assert.deepEqual(note(failed, { told: problem }), { text: again, needed: true })

  const stoppedBecause = "The AI connection of this session was disconnected. Choose another one to continue."
  const choose =
    "Choose one with /models, or add an account with /swarm-add-account.\nSign in again at https://swarm.test/ai"
  for (const gone of [{ needsConnection: true }, { aiConnectionId: null }, { modelGone: true }])
    assert.deepEqual(note({ ...gone, stoppedBecause }), { text: `${stoppedBecause}\n${choose}`, needed: true })
  // Without any model in that list, only a command helps where people can type a name.
  assert.equal(
    note({ needsConnection: true, stoppedBecause }, { lists: false })?.text,
    `${stoppedBecause}\n${choose.replace("/models", "/swarm-model")}`,
  )
  // A shared model that is gone is a problem, and not why it stopped.
  assert.equal(note({ modelGone: true, problem: "Gone." })?.text, `Gone.\n${choose}`)
  // Without an AI connection, cloning again can't help.
  assert.equal(note({ ...failed, needsConnection: true })?.text, `${problem}\n${choose}`)
  assert.deepEqual(
    [{}, failed, { ...failed, needsConnection: true }].map((now) => canClone({ ...REST, ...now })),
    [false, true, false],
  )

  const endedBecause = "Its sandbox was deleted, so this session can't continue."
  assert.deepEqual(note({ endedBecause, needsConnection: true }), {
    text: `${endedBecause}\nRun /swarm to start another session.`,
    needed: true,
  })
  assert.match(note({ endedBecause, behind: true })!.text, /The end of this conversation may be missing\.\nRun \/swarm/)
})

test("only one thing shows, and a lost connection comes first", () => {
  const offline = { offline: true, sandboxNote: "Asleep." }
  assert.match(note(offline)!.text, /^This machine is offline\. You see everything that arrived before\./)
  assert.match(note({ ...offline, behind: true })!.text, /^This machine is offline\. The agent may have done more/)
  assert.match(note({ behind: true })!.text, /^The newest part of this conversation is still on its way\.$/)
  assert.match(note(offline, { lost: true })!.text, /^The connection to the server was lost\. Trying again\. Agents keep working\.$/)
  assert.match(note({}, { lost: true, stops: true })!.text, /Trying again\. Your stop hasn't arrived yet\.$/)
  // Such as after someone deleted it. What this knew before is old.
  assert.deepEqual(note(offline, { refused: "Not found." }), { text: "Not found.", needed: true })
  // While an answer is open, this is what it waits for.
  const problem = "This machine is offline. The session continues once it is back."
  assert.equal(
    note({ state: "working", offline: true, problem }, { works: true })?.text,
    `${problem} Esc twice stops the agent.`,
  )
  assert.equal(note({ state: "cloning" }, { works: true })?.text, "Cloning the repository…")
  assert.equal(
    note({ state: "starting" }, { works: true, slow: true })?.text,
    "Getting the agent and its sandbox ready…",
  )
  // People can stop what has the place on the page of the session.
  const many = "You already run as many sandboxes on this machine as you may."
  const share = { id: "one", state: "starting", problem: `${many} To take it back, stop the session.`, waits: { for: "share" } } as const
  const waiting = [{}] as never
  assert.equal(
    note({ ...share, waiting }, { works: true })?.text,
    `${many} Esc twice takes your prompt back.\nhttps://swarm.test/sessions/one`,
  )
  assert.equal(
    note({ ...share, waiting, waits: { for: "room" } }, { works: true })?.text,
    `${many} Esc twice takes your prompt back.`,
  )
  // There is nothing to stop on these pages.
  const bot = { id: "b", service: "Slack" } as unknown as NonNullable<OpenSession["bot"]>
  assert.equal(note({ ...share, waiting, bot }, { works: true })?.text, `${many} Esc twice takes your prompt back.`)
  const away = { ...share, waiting, offline: true, problem: "This machine is offline." }
  assert.equal(note(away, { works: true })?.text, "This machine is offline. Esc twice takes your prompt back.")
  // A machine's script can take minutes, so its reason shows at once, with or without a prompt.
  const setup = "This machine is being set up. That can take several minutes."
  assert.equal(note({ state: "starting", problem: setup })?.text, setup)
  assert.equal(
    note({ state: "starting", problem: setup, waiting: [{}] as never }, { works: true })?.text,
    `${setup} Esc twice takes your prompt back.`,
  )
})

test("why an agent stopped shows unless the answer or the person said so", () => {
  const stoppedBecause = "The agent stopped because its machine restarted. Send a prompt to continue."
  assert.deepEqual(note({ stoppedBecause, sandboxNote: "Asleep." }), { text: stoppedBecause })
  assert.equal(note({ stoppedBecause }, { told: stoppedBecause }), undefined)
  const stoppedNote = "You stopped this agent. It goes on once you write to it."
  assert.equal(note({ stoppedNote })?.text, stoppedNote)
  assert.equal(
    note({ stoppedNote, background: "Still runs in the background: npm test" }, { interrupted: true })?.text,
    "Still runs in the background: npm test. Run /swarm-stop to end this.",
  )
  assert.equal(note({ sandboxNote: "Asleep.", endedPrograms: "These ended." })?.text, "Asleep. These ended.")
})

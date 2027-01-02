import assert from "node:assert/strict"
import { test } from "node:test"

import { detailsOf } from "../src/details.ts"
import type { OpenSession } from "../src/server.ts"

const SESSION = {
  id: "one",
  machineId: "m",
  machineName: "Linux containers",
  sandboxId: "s",
  aiConnectionId: "a",
  model: "test-model",
  repository: "https://git.test/shop",
  branch: "sale",
  state: "idle",
  problem: null,
  stoppedBecause: null,
  endedBecause: null,
  waiting: [],
} as unknown as OpenSession

test("the details of a session have what OpenCode doesn't show, and where the rest is", () => {
  const used = {
    input: 1_000,
    output: 200,
    reasoning: 0,
    cacheRead: 0,
    cacheWrite: 0,
    cost: 0.5,
    unpriced: false,
    plan: false,
  }
  const next = { aiConnectionId: "b", connection: "Private", model: "x", modelName: "Large" }
  assert.equal(
    detailsOf({ ...SESSION, used, next }, "https://swarm.test"),
    `State: Ready
Machine: Linux containers
Repository: https://git.test/shop
Branch: sale
Model: test-model
Next prompt: Large (Private)
Used so far: 1,200 tokens, an estimated $0.50

This session on the web, with what its agent was told about where it works:
https://swarm.test/sessions/one

Its sandbox, with files and terminals:
https://swarm.test/sandboxes/s

Your sandboxes on this machine:
https://swarm.test/machines/m`,
  )
})

test("the details say which versions of the swarm work together, and how to get the same", () => {
  const same = detailsOf(SESSION, "https://swarm.test", { server: "0.1.0", here: "0.1.0" })
  assert.match(same, /\nOpenCode Swarm: 0\.1\.0 on the server, 0\.1\.0 in this plugin\n/)
  assert.doesNotMatch(same, /run this/)
  const update = "/home/riley/oc-swarm/update 0.2.0 && opencode service restart"
  const other = detailsOf(SESSION, "https://swarm.test", { server: "0.2.0", here: "0.1.0", update })
  // Above the links, because a small terminal cuts off the end.
  const beforeLinks = (text: string) => text.slice(0, text.indexOf("\n\nThis session on the web"))
  assert.ok(beforeLinks(other).endsWith(`run this and then open OpenCode again:\n${update}`), other)
  const missed = detailsOf(SESSION, "https://swarm.test", { server: "0.2.0", here: "0.1.0", isMissed: true })
  assert.match(beforeLinks(missed), /OpenCode missed .+\. Run this and then open OpenCode again\. If a local agent is asking .+ Everything else goes on:\nopencode reload$/)
  // An older server doesn't say it.
  const missing = detailsOf(SESSION, "https://swarm.test", { server: "0.2.0", here: "0.1.0", isMissing: true })
  assert.match(missing, /0\.2\.0 on the server, 0\.1\.0 in this plugin\. npm doesn't have the server's version\n/)
  assert.match(detailsOf(SESSION, "https://swarm.test", { here: "0.1.0" }), /\nOpenCode Swarm: 0\.1\.0 in this plugin\n/)
})

test("the details say whether an agent asks first, and why if nobody chose that", () => {
  const commands = (more: Partial<OpenSession>) =>
    detailsOf({ ...SESSION, ...more }, "https://swarm.test").match(/^Commands: .*$/m)?.[0]
  assert.equal(commands({}), undefined)
  assert.equal(commands({ withoutAsking: true, asksBecause: null }), "Commands: Runs them without asking")
  assert.equal(commands({ withoutAsking: false, asksBecause: null }), "Commands: Asks first")
  assert.equal(commands({ withoutAsking: false, asksBecause: "It is turned off." }), "Commands: Asks first. It is turned off.")
})

test("the details leave out what isn't there, and say why a session can't go on", () => {
  const endedBecause = "Its sandbox was deleted, so this session can't continue."
  const gone = { ...SESSION, repository: null, branch: null, sandboxId: null, machineId: null, endedBecause }
  assert.equal(
    detailsOf(gone, "https://swarm.test"),
    `State: Ended. ${endedBecause}
Machine: Linux containers
Repository: None, it began with an empty folder
Model: test-model

This session on the web, with what its agent was told about where it works:
https://swarm.test/sessions/one`,
  )
})

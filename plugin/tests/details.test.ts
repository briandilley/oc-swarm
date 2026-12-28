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

This session on the web:
https://swarm.test/sessions/one

Its sandbox, with files and terminals:
https://swarm.test/sandboxes/s

Your sandboxes on this machine:
https://swarm.test/machines/m`,
  )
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

This session on the web:
https://swarm.test/sessions/one`,
  )
})

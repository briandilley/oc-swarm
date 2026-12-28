import assert from "node:assert/strict"
import { test } from "node:test"

import { aboutMachine } from "../src/swarm.ts"

test("the list says which machines keep less apart", () => {
  const machine = { id: "m", name: "Tower", system: "linux", state: "online", network: "normal", unavailable: null, personal: [] } as const
  const about = (direct?: boolean, own?: boolean) => aboutMachine({ ...machine, personal: [], direct }, own)
  assert.equal(about(), "Linux, Normal network")
  assert.equal(about(true), "Linux directly on the host, Normal network")
  // The person's sandbox is from before an administrator changed the machine.
  assert.equal(about(true, false), "Linux, Normal network")
  assert.equal(about(false, true), "Linux directly on the host, Normal network")
})

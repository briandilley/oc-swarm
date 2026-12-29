import assert from "node:assert/strict"
import { test } from "node:test"

import { HOUR, lastHour } from "../src/readings.ts"

test("keeps the readings of the last hour", () => {
  const now = Date.now()
  const readings = [now - HOUR - 1, now - HOUR, now].map((at) => ({ at, celsius: 21 }))
  assert.equal(lastHour(readings).length, 2)
})

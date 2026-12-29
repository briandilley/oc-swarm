import assert from "node:assert/strict"
import { test } from "node:test"

import { summary } from "../src/dashboard.ts"

test("says how warm it was", () => {
  const readings = [19, 24, 21].map((celsius) => ({ at: Date.now(), celsius }))
  assert.equal(summary(readings), "Between 19 and 24 °C")
})

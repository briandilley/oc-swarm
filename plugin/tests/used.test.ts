import assert from "node:assert/strict"
import { test } from "node:test"

import { inWords } from "../src/used.ts"

test("what agents used says why it has no cost", () => {
  const used = { input: 900, output: 100, reasoning: 0, cacheRead: 0, cacheWrite: 0, cost: null, unpriced: false, plan: false }
  assert.equal(inWords(used), "1,000 tokens of shared local models")
  assert.equal(inWords({ ...used, plan: true }), "1,000 tokens of an AI plan")
  assert.equal(inWords({ ...used, unpriced: true }), "1,000 tokens. No cost is known")
  assert.equal(inWords({ ...used, plan: true, unpriced: true }), "1,000 tokens. No cost is known")
  assert.equal(inWords({ ...used, cost: 2, unpriced: true }), "1,000 tokens, an estimated $2.00 without models that have no known price")
  assert.equal(inWords({ ...used, input: 0, output: 0 }), "0 tokens")
})

import assert from "node:assert/strict"
import { test } from "node:test"

import { aboutStart } from "../src/new-session.ts"

const SERVER = "https://swarm.test"
const shop = { address: "https://git.test/shop", branch: "sale" }

test("before a session starts, people read what its agent won't get from their computer", () => {
  const missing = ["Changes in 1 file that aren't committed", "1 commit that isn't pushed to sale"]
  const text = aboutStart(shop, { repository: shop, missing }, SERVER)
  assert.match(text, /^Repository: https:\/\/git\.test\/shop\nBranch: sale\n\n/)
  assert.match(
    text,
    /won't get this from your computer:\n- Changes in 1 file .*\n- 1 commit that isn't pushed to sale\nThis goes by/,
  )
  assert.match(text, /A private repository only works if you connected GitHub: https:\/\/swarm\.test\/git\n/)
  assert.match(text, /can reach each other's files .* new sandbox: https:\/\/swarm\.test\/sessions\/new$/)
  assert.match(aboutStart(shop, { repository: shop, missing: [] }, SERVER), /Everything here is committed and pushed/)
  assert.doesNotMatch(text, /without asking/)
  assert.match(aboutStart(shop, undefined, SERVER, true), /The agent works without asking, as you chose for new sessions\./)
})

test("before a session starts, nothing is said about a repository that isn't the one here", () => {
  const local = { repository: shop, missing: ["New files that aren't committed"] }
  const other = aboutStart({ address: "https://git.test/other", branch: "" }, local, SERVER)
  assert.match(other, /Branch: The repository's usual one/)
  assert.doesNotMatch(other, /New files|Everything here/)
  const problem = "This folder's repository isn't offered, because it has no remote."
  const empty = aboutStart({ address: "", branch: "" }, { problem, missing: [] }, SERVER)
  assert.match(
    empty,
    /^The agent starts with an empty folder\. .*\n\nThis folder's repository isn't offered, because it has no remote\.\n\n/,
  )
  assert.doesNotMatch(empty, /Repository:|GitHub/)
})

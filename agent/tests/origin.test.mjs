// Whether a package has to come from where it says, with the real statements of the older OpenCode.

import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { test } from "node:test"
import { gunzipSync } from "node:zlib"

import { originOf } from "../origin.mjs"

const older = (name) => readFileSync(new URL(`../older/${name}`, import.meta.url))
const { packages } = JSON.parse(older("package-lock.json"))
const statements = JSON.parse(gunzipSync(older("statements.json.gz")))

const packageOf = (name) => {
  const { version, integrity } = packages[`node_modules/${name}`]
  return { name, number: version, integrity }
}
const core = packageOf("@opencode/core")
/** The statements about it, with one change. */
const changed = (change, name = core.name) => {
  const copy = structuredClone(statements[name])
  change(copy.attestations.find(({ predicateType }) => predicateType.includes("slsa.dev")).bundle, copy)
  return copy
}

test("all packages of a release say which workflow built them", () => {
  assert.ok(Object.keys(statements).length > 5)
  for (const [name, about] of Object.entries(statements))
    assert.match(originOf(packageOf(name), about), /^https:\/\/github\.com\/anomalyco\/opencode\/\.github\/workflows\/release\.yml@refs\//)
})

test("a statement only counts for its own package", () => {
  assert.throws(() => originOf(core, statements["@opencode/sdk"]), /about something else/)
  assert.throws(() => originOf({ ...core, number: "2.7.0" }, statements[core.name]), /about something else/)
  const { integrity } = packageOf("@opencode/sdk")
  assert.throws(() => originOf({ ...core, integrity }, statements[core.name]), /about something else/)
})

test("a statement that someone changed or made up doesn't count", () => {
  const rewrite = (bundle) => {
    const payload = Buffer.from(bundle.dsseEnvelope.payload, "base64").toString("utf8")
    assert.ok(payload.includes("anomalyco"))
    bundle.dsseEnvelope.payload = Buffer.from(payload.replaceAll("anomalyco", "somebody1")).toString("base64")
  }
  const other = changed(() => {}, "@opencode/sdk").attestations.at(-1).bundle
  for (const [what, change] of [
    ["its text", rewrite],
    ["its signature", (bundle) => (bundle.dsseEnvelope.signatures = other.dsseEnvelope.signatures)],
    ["its certificate", (bundle) => (bundle.verificationMaterial.certificate = other.verificationMaterial.certificate)],
    ["its place in the log", (bundle) => (bundle.verificationMaterial.tlogEntries = other.verificationMaterial.tlogEntries)],
    ["no place in the log", (bundle) => (bundle.verificationMaterial.tlogEntries = [])],
    ["none", (_, all) => all.attestations.pop()],
    ["two", (_, all) => all.attestations.push(all.attestations.at(-1))],
  ])
    assert.throws(() => originOf(core, changed(change)), undefined, what)
})

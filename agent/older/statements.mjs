// Gets what the registry says about where the packages of this older OpenCode were built, for tests
// that have no internet. Run it by hand after another version has moved here:
//
//   node older/statements.mjs

import { readFileSync, writeFileSync } from "node:fs"
import { gzipSync } from "node:zlib"

const read = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8")).packages
const [older, ours] = [read("package-lock.json"), read("../package-lock.json")]
const all = {}
for (const [place, { version, integrity }] of Object.entries(older)) {
  const name = /^node_modules\/(@opencode\/[^/]+)$/.exec(place)?.[1]
  if (!name || ours[place]?.integrity === integrity) continue
  const answer = await fetch(`https://registry.npmjs.org/-/npm/v1/attestations/${name.replace("/", "%2f")}@${version}`)
  if (!answer.ok) throw new Error(`${name} ${version}: the registry answered with ${answer.status}`)
  all[name] = await answer.json()
}
writeFileSync(new URL("statements.json.gz", import.meta.url), gzipSync(JSON.stringify(all), { level: 9 }))
console.log(Object.keys(all).join("\n"))

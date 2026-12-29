// Gets Anthropic's package for tests, the same one that a worker gets, and checks it too. Its
// license doesn't let us keep a copy in this repository.

import { createHash } from "node:crypto"
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { gunzipSync } from "node:zlib"

const here = (path) => fileURLToPath(new URL(path, import.meta.url))

const worker = readFileSync(here("../../crates/worker/src/claude.rs"), "utf8")
const setting = (name) => new RegExp(`const ${name}: &str =\\s*"([^"]+)"`).exec(worker)[1]

/** Returns the path of the part that the daemon uses. It can come through another registry, such as the server's. */
export async function getPackage(registry) {
  const [address, sum, part] = ["PACKAGE", "PACKAGE_SUM", "PART"].map(setting)
  const folder = here("../node_modules/.cache")
  const path = `${folder}/${sum}.mjs`
  if (existsSync(path)) return path
  const answer = await fetch(registry ? new URL(new URL(address).pathname, registry) : address)
  if (!answer.ok) throw new Error(`the registry answered with ${answer.status}`)
  const packed = Buffer.from(await answer.arrayBuffer())
  if (createHash("sha256").update(packed).digest("hex") !== sum) throw new Error("this is another package")
  mkdirSync(folder, { recursive: true })
  writeFileSync(`${path}.new`, find(gunzipSync(packed), part))
  renameSync(`${path}.new`, path)
  return path
}

/** One file of a tar archive. */
function find(archive, name) {
  const text = (at, length) => archive.toString("latin1", at, at + length).replace(/\0.*/s, "")
  for (let at = 0; text(at, 100); ) {
    const size = parseInt(text(at + 124, 12), 8)
    if (text(at, 100) === name) return archive.subarray(at + 512, at + 512 + size)
    at += 512 + Math.ceil(size / 512) * 512
  }
  throw new Error(`${name} isn't in there`)
}

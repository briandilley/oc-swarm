// What a built program says about itself in its first line, so that nobody has to run it to know.
// Builds of the same source differ between systems, so a checksum can't tell versions apart.

import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"

const read = (path) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8")
const PACKAGES = ["core", "plugin", "sdk"]

/** The only group of this in a file. */
function find(path, what) {
  const [found, more] = read(path).matchAll(new RegExp(what, "g"))
  if (!found || more) throw new Error(`${path} should have this exactly once: ${what}`)
  return found[1]
}

function versionOf(folder) {
  const versions = new Set(PACKAGES.map((name) => JSON.parse(read(`${folder}/node_modules/@opencode/${name}/package.json`)).version))
  if (versions.size !== 1) throw new Error(`OpenCode's packages have different versions: ${[...versions].join(", ")}`)
  return [...versions][0]
}

/** The version that `older/back.test.mjs` goes back to, which is the only one that anybody tried. */
const older = () => (existsSync(new URL("older/package.json", import.meta.url)) ? [JSON.parse(read("older/package.json")).dependencies["@opencode/core"]] : [])

const CLAUDE = "../crates/worker/src/claude.rs"

export function label() {
  const protocol = Number(find("../crates/protocol/src/lib.rs", "PROTOCOL_VERSION: u32 = (\\d+);"))
  return {
    openCode: versionOf("."),
    protocol,
    // Nobody tried it with older ones.
    oldestWorker: protocol,
    goesBackTo: older(),
    // The worker has these, and downloads both.
    claude: {
      version: find(CLAUDE, 'const VERSION: &str = "([\\d.]+)";'),
      sums: Object.fromEntries(["linux-x64-musl", "linux-arm64-musl"].map((system) => [system, find(CLAUDE, `"${system}",\\s*"([0-9a-f]{64})"`)])),
    },
    claudePackage: {
      version: find(CLAUDE, "claude-agent-sdk-([\\d.]+)\\.tgz"),
      sum: find(CLAUDE, 'const PACKAGE_SUM: &str = "([0-9a-f]{64})";'),
    },
  }
}

const START = "// swarm-agent "
export const labelLine = () => `${START}${JSON.stringify(label())}\n`

/** The label of a built program. */
export function labelOf(program) {
  const text = readFileSync(program, "utf8")
  if (!text.startsWith(START)) throw new Error("This program has no label.")
  return JSON.parse(text.slice(START.length, text.indexOf("\n")))
}

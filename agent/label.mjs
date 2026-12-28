// What a built program says about itself in its first line, so that nobody has to run it to know.
// Builds of the same source differ between systems, so a checksum of the program can't tell whether
// two are the same. `source` can.

import { createHash } from "node:crypto"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"

/**
 * The protocol of the oldest worker that can run this daemon. It doesn't rise with
 * `PROTOCOL_VERSION`, or people would have to update every worker by hand before a new OpenCode.
 *
 * Raise it only when the daemon needs something from its worker, or from the helper in a sandbox,
 * that older ones don't have. `oldest/` has what this one offers, and `tests/oldest.test.mjs` runs
 * the daemon with only that.
 */
const OLDEST_WORKER = 42
/** What decides how the program is built, besides everything that gets into it. */
const BUILD = ["build.mjs", "label.mjs", "threads.mjs", "tsconfig.json", "package-lock.json"]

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
function older() {
  // Without this, the program would say that there is no way back, and nobody would notice.
  if (!existsSync(new URL("older/package.json", import.meta.url)))
    throw new Error("agent/older/package.json is missing, which says what people can go back to. If nobody tried any version, build with --without-older.")
  return [JSON.parse(read("older/package.json")).dependencies["@opencode/core"]]
}

const sumOf = (contents) => createHash("sha256").update(contents).digest("hex")

/** The same on every system and in every folder, because it leaves out names and what npm installs. */
const sourceOf = (label, files) =>
  sumOf([JSON.stringify(label), ...[...BUILD, ...files].map((file) => sumOf(readFileSync(new URL(file, import.meta.url)))).sort()].join("\n"))

const CLAUDE = "../crates/worker/src/claude.rs"

/** `files` are all that got into the program, from this folder. Those of packages are in the lock file. */
function label(files, hasOlder) {
  const all = {
    openCode: versionOf("."),
    protocol: Number(find("../crates/protocol/src/lib.rs", "PROTOCOL_VERSION: u32 = (\\d+);")),
    oldestWorker: OLDEST_WORKER,
    goesBackTo: hasOlder ? older() : [],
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
  return { ...all, source: sourceOf(all, files) }
}

const START = "// swarm-agent "
export const labelLine = (files, hasOlder) => `${START}${JSON.stringify(label(files, hasOlder))}\n`

/** The label of a built program. */
export function labelOf(program) {
  const text = readFileSync(program, "utf8")
  if (!text.startsWith(START)) throw new Error("This program has no label.")
  return JSON.parse(text.slice(START.length, text.indexOf("\n")))
}

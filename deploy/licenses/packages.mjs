// Prints the licenses of the npm packages that a program of ours has in it, with their texts. Most ask for that
// when someone passes them on, as we do with the images and the hosts' program:
//   node packages.mjs <folder with package-lock.json and node_modules>
import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"

// Whoever adds one has to read what it asks for. Anthropic's, for example, doesn't let us pass a package on.
const KNOWN = new Set([
  "0BSD", "AFL-2.1", "Apache-2.0", "BlueOak-1.0.0", "BSD-2-Clause", "BSD-3-Clause", "CC-BY-3.0", "CC0-1.0", "ISC",
  "LGPL-2.1-or-later", "MIT", "Unlicense", "Zlib",
])
const folder = process.argv[2]
const { packages } = JSON.parse(readFileSync(join(folder, "package-lock.json"), "utf8"))
const texts = new Map()
const names = new Set()
for (const [path, { dev, license = "", version }] of Object.entries(packages)) {
  if (!path || dev) continue
  let files
  try {
    files = readdirSync(join(folder, path))
  } catch {
    continue // Only for other computers, so it isn't in the program either.
  }
  const name = `${path.split("node_modules/").at(-1)} ${version}`
  if (names.has(name)) continue
  const parts = license.replace(/[()]/g, "").split(/ (?:AND|OR) /)
  if (!parts.every((part) => KNOWN.has(part))) {
    console.error(`Nobody has checked whether the license of ${name} lets us pass it on: ${license || "it names none"}.`)
    console.error("Read it, and then change deploy/licenses/packages.mjs.")
    process.exit(1)
  }
  names.add(name)
  const { repository, homepage } = JSON.parse(readFileSync(join(folder, path, "package.json"), "utf8"))
  console.log(`${name}: ${license}, ${repository?.url ?? repository ?? homepage ?? "https://www.npmjs.com/"}`)
  const found = files.filter((file) => /^(licen[cs]e|copying|notice|copyright)(\W|$)/i.test(file)).map((file) => join(folder, path, file))
  // OpenCode's packages come without it.
  if (found.length === 0 && name.startsWith("@opencode/")) found.push(join(import.meta.dirname, "opencode.txt"))
  for (const file of found) {
    const text = readFileSync(file, "utf8").trim()
    texts.set(text, [...(texts.get(text) ?? []), name])
  }
}
for (const [text, of] of texts) console.log(`\n${"-".repeat(80)}\n${of.join(", ")}\n\n${text}`)

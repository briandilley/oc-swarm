// Makes the file that npm gives to people, from the plugin's source:
//   node plugin/npm/pack.mjs 0.1.0-beta.4 <commit> <folder>
// .github/workflows/build.yml runs it. It publishes nothing, and runs nothing of any package. Only Git's tags know the
// number, so it gets into the package here and nowhere else.
import { execFileSync } from "node:child_process"
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"

const [version, commit, to] = process.argv.slice(2)
if (!/^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(version ?? "") || !/^[0-9a-f]{40}$/.test(commit ?? "") || !to) {
  console.error("See the first lines of plugin/npm/pack.mjs.")
  process.exit(1)
}
const source = join(import.meta.dirname, "..")
const folder = resolve(to)
const work = mkdtempSync(join(tmpdir(), "oc-swarm-npm-"))
try {
  // Everything else there is only for the source. It stays as it is for people who have the plugin from Git, also its
  // name, and `private` keeps anyone from publishing it by accident.
  const { type, engines, exports } = JSON.parse(readFileSync(join(source, "package.json"), "utf8"))
  const about = {
    name: "oc-swarm",
    version,
    description: "Work with agents on your own machines from OpenCode. The plugin of OpenCode Swarm",
    keywords: ["opencode", "opencode-plugin", "agents", "ai", "sandbox", "self-hosted"],
    homepage: "https://ocswarm.com/",
    bugs: "https://github.com/briandilley/oc-swarm/issues",
    license: "MIT",
    // npm compares this with the repository that the workflow runs in.
    repository: { type: "git", url: "git+https://github.com/briandilley/oc-swarm.git", directory: "plugin" },
    // With this, the plugin sees that a stable version is the same as the beta that it was.
    gitHead: commit,
    type,
    engines,
    exports,
  }
  writeFileSync(join(work, "package.json"), `${JSON.stringify(about, null, 2)}\n`)
  for (const part of ["README.md", "src"]) cpSync(join(source, part), join(work, part), { recursive: true })
  cpSync(join(source, "../LICENSE"), join(work, "LICENSE"))
  mkdirSync(folder, { recursive: true })
  execFileSync("npm", ["pack", "--silent", "--ignore-scripts", "--pack-destination", folder], { cwd: work, stdio: "inherit" })
} finally {
  rmSync(work, { recursive: true, force: true })
}

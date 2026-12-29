// Finds what a change can break in the documentation without anyone noticing: links and pictures that lead nowhere,
// and commands and settings that no guide names.
import { existsSync, readdirSync, readFileSync } from "node:fs"
import { dirname, join, normalize } from "node:path"

process.chdir(join(import.meta.dirname, ".."))
const problems = []
const read = (file) => readFileSync(file, "utf8")
const guides = readdirSync("docs/guide").map((name) => `docs/guide/${name}`)
const withoutCode = (text) => text.replace(/^ *```.*?^ *```/gms, "")

/** What GitHub makes of a heading. */
const anchor = (heading) =>
  heading
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/[`*]/g, "")
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\-_ ]/gu, "")
    .replaceAll(" ", "-")
const anchorsOf = (file) => new Set([...withoutCode(read(file)).matchAll(/^#+ (.+)$/gm)].map(([, heading]) => anchor(heading)))

for (const file of ["README.md", "CONTRIBUTING.md", ...guides]) {
  const text = withoutCode(read(file))
  for (const [, link] of text.matchAll(/(?:\]\(|src=")([^)"\s]+)[)"]/g)) {
    if (/^[a-z]+:/.test(link)) continue
    const [path, part] = link.split("#")
    const to = path ? normalize(join(dirname(file), path)) : file
    if (!existsSync(to)) problems.push(`${file}: ${link} doesn't exist`)
    else if (part && !anchorsOf(to).has(part)) problems.push(`${file}: ${link} has no such heading`)
  }
}

const [OURS, SITE] = ["https://github.com/briandilley/oc-swarm/blob/main/", "https://ocswarm.com/"]
/** Where `site/build` takes a file of the website from. */
const sourceOf = (path) =>
  path.startsWith("pictures/") ? `docs/${path}` : path === "icon.svg" ? "web/public/icon.svg" : `site/${path || "index.html"}`

for (const file of ["site/index.html", "site/404.html"]) {
  for (const [, kind, link] of read(file).matchAll(/ (href|src|srcset|content)="([^"]*)"/g)) {
    if (kind === "content" && !link.startsWith(SITE)) continue
    const ours = link.startsWith(OURS)
    const [path, part] = link.replace(OURS, "").replace(SITE, "").replace(/^\//, "").split("#")
    if (/^[a-z]+:/.test(path)) {
      if (kind !== "href") problems.push(`${file}: ${link} comes from another server`)
      continue
    }
    const to = ours ? path : sourceOf(path)
    if (!existsSync(to)) problems.push(`${file}: ${link} doesn't exist`)
    else if (part && !(ours ? anchorsOf(to).has(part) : read(to).includes(` id="${part}"`)))
      problems.push(`${file}: ${link} has no such heading`)
  }
}

for (const [, path] of read("site/style.css").matchAll(/url\("([^"]+)"\)/g))
  if (!existsSync(`site/${path}`)) problems.push(`site/style.css: ${path} doesn't exist`)

const all = guides.map(read).join("\n")
const commands = new Set([...read("plugin/src/tui.tsx").matchAll(/"(swarm(?:-[a-z]+)*)"/g)].map(([, name]) => name))
const settings = new Set([...read("deploy/start").matchAll(/\$\{(SWARM_[A-Z_]+)(?=[:}-])/g)].map(([, name]) => name))
/** What `deploy/start` only sets for itself. */
const own = ["SWARM_PREVIEW_RANGE"]
for (const name of commands) if (!all.includes(`/${name}\``)) problems.push(`No guide names the command /${name}`)
for (const name of settings) if (!all.includes(name) && !own.includes(name)) problems.push(`No guide names the setting ${name}`)

for (const problem of problems) console.error(problem)
process.exitCode = problems.length ? 1 : 0

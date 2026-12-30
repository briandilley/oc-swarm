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

// The comparison is on the website and in a guide, both written by hand.
const COMPARED = "docs/guide/compared.md"
const tidy = (text) => text.replace(/\s+/g, " ").trim()
/** A cell of the website as the guide writes it. */
const asGuide = (html) =>
  tidy(
    html
      .replace(/<a href="([^"]*)">(.*?)<\/a>/gs, (_, link, text) => `[${text}](${link.replace(`${OURS}docs/guide/`, "").replace(OURS, "../../")})`)
      .replace(/<\/?strong>/g, "**")
      .replace(/<[^>]*>/g, ""),
  )
const section = /<section id="compare">.*?<\/section>/s.exec(read("site/index.html"))?.[0] ?? ""
const onWebsite = [...section.matchAll(/<tr>(.*?)<\/tr>/gs)].map(([, row]) =>
  [...row.matchAll(/<(t[hd])([^>]*)>(.*?)<\/\1>/gs)].map(([, , more, cell]) => (more.includes('"row"') ? `**${asGuide(cell)}**` : asGuide(cell))),
)
const inGuide = read(COMPARED)
  .split("\n")
  .filter((line) => line.startsWith("|") && !line.startsWith("| ---"))
  .map((line) => line.split("|").slice(1, -1).map(tidy))
if (!onWebsite.length || onWebsite.length !== inGuide.length) problems.push(`site/index.html: "Compare" has other rows than ${COMPARED}`)
else
  onWebsite.forEach((row, n) => {
    for (let column = 0; column < Math.max(row.length, inGuide[n].length); column++)
      if (row[column] !== inGuide[n][column])
        problems.push(`site/index.html: "Compare" says "${row[column]}", and ${COMPARED} says "${inGuide[n][column]}"`)
  })
const checkedOn = (text) => /Checked on (\d+ \w+ \d{4})/.exec(text)?.[1]
if (!checkedOn(section) || checkedOn(section) !== checkedOn(read(COMPARED)))
  problems.push(`site/index.html: "Compare" has another date than ${COMPARED}`)
// On a phone, each answer has the name of its product from the styles, and a button chooses the product.
;(onWebsite[0] ?? []).slice(1).forEach((name, n) => {
  if (!read("site/style.css").includes(`.compare td:nth-child(${n + 2})::before { content: "${name}"; }`))
    problems.push(`site/style.css: no name for the answers of ${name} in "Compare"`)
  if (n && !new RegExp(`value="${n + 2}"[^>]*>${name}</label>`).test(section)) problems.push(`site/index.html: "Compare" has no button for ${name}`)
})

for (const [, path] of read("site/style.css").matchAll(/url\("([^"]+)"\)/g))
  if (!existsSync(`site/${path}`)) problems.push(`site/style.css: ${path} doesn't exist`)

const all = guides.map(read).join("\n")
const commands = new Set([...read("plugin/src/tui.tsx").matchAll(/"(swarm(?:-[a-z]+)*)"/g)].map(([, name]) => name))
const settings = new Set([...read("deploy/start").matchAll(/\$\{(SWARM_[A-Z_]+)(?=[:}-])/g)].map(([, name]) => name))
/** What `deploy/start` only sets for itself. */
const own = ["SWARM_PHONES_TRIED", "SWARM_PREVIEW_RANGE"]
for (const name of commands) if (!all.includes(`/${name}\``)) problems.push(`No guide names the command /${name}`)
for (const name of settings) if (!all.includes(name) && !own.includes(name)) problems.push(`No guide names the setting ${name}`)

for (const problem of problems) console.error(problem)
process.exitCode = problems.length ? 1 : 0

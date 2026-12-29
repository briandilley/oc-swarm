// What GitHub shows of a repository to anyone without a login, as `site/install.sh` and `oc-swarm update` read it. Both the
// tests of the install command and ./check-install answer with this.

/** The names of everything in the repository, as Git asks for them. Others can choose the names of their pull requests. */
export const refs = (tags) =>
  [
    "001e# service=git-upload-pack",
    `00000000${"a".repeat(40)} HEAD\0multi_ack thin-pack`,
    ...["refs/heads/v9.0.0", "refs/pull/7/head", ...tags.flatMap((tag) => [`refs/tags/v${tag}`, `refs/tags/v${tag}^{}`])].map(
      (name) => `003f${"a".repeat(40)} ${name}`,
    ),
    "0000",
  ].join("\n")

const link = (version) => `<link rel="alternate" type="text/html" href="https://github.com/briandilley/oc-swarm/releases/tag/v${version}"/>`
const escaped = (text) => text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll('"', "&quot;")

/** The ten newest versions, also those that only have a tag yet. The notes have titles that anyone can choose. */
export const feed = (versions) =>
  `<?xml version="1.0" encoding="UTF-8"?>
<feed>
  <link type="text/html" rel="alternate" href="https://github.com/briandilley/oc-swarm/releases"/>
${versions
  .slice(0, 10)
  .map((version) => `  <entry>\n    ${link(version)}\n    <title>OpenCode Swarm ${version}</title>\n    <content type="html">\n    ${escaped(link("9.9.9-beta.9"))}\n</content>\n  </entry>\n`)
  .join("")}</feed>
`

/** What one address has, or nothing. `file` gives what belongs to a version, by the name of the file. */
export function page(path, repository, { tags, versions, file }) {
  if (path === `${repository}.git/info/refs?service=git-upload-pack`) return refs(tags)
  if (path === `${repository}/releases.atom`) return feed(versions)
  const start = `${repository}/releases/download/v`
  const [version, name, more] = path.startsWith(start) ? path.slice(start.length).split("/") : []
  return name && more === undefined ? file(version, name) : undefined
}

/** What api.github.com says about the same repository, for `oc-swarm update`. `versions` are those that are out, with the
 * newest first, and each has the commits of all older ones. */
export function api(path, repository, versions) {
  const start = `/repos${repository}/`
  if (!path.startsWith(start)) return undefined
  const [what, ...rest] = path.slice(start.length).split("?")[0].split("/")
  const tagOf = ({ name }) => Buffer.from(name.padEnd(20).slice(0, 20)).toString("hex")
  const answer = (value) => value && JSON.stringify(value)
  if (what === "releases" && rest[0] === "latest") {
    const stable = versions.find(({ name }) => !name.includes("-"))
    return answer(stable && { tag_name: `v${stable.name}`, draft: false, prerelease: false })
  }
  if (what === "releases" && rest.length === 0)
    return answer(
      versions.map(({ name }, older) => ({
        tag_name: `v${name}`,
        draft: false,
        immutable: true,
        prerelease: name.includes("-"),
        published_at: new Date(Date.UTC(2026, 11, 29) - older * 3600_000).toISOString().replace(".000", ""),
      })),
    )
  if (what === "git" && rest[0] === "ref") {
    const found = versions.find(({ name }) => rest.join("/") === `ref/tags/v${name}`)
    return answer(found && { ref: `refs/tags/v${found.name}`, object: { sha: tagOf(found), type: "tag" } })
  }
  if (what === "git" && rest[0] === "tags") {
    const found = versions.find((version) => tagOf(version) === rest[1])
    return answer(found && { tag: `v${found.name}`, message: found.message, object: { sha: found.commit, type: "commit" } })
  }
  if (what === "compare") {
    const [from, to] = rest[0].split("...").map((commit) => versions.findIndex((version) => version.commit === commit))
    if (from === undefined || to === undefined || from < 0 || to < 0) return undefined
    return answer({ status: from === to ? "identical" : to < from ? "ahead" : "behind" })
  }
}

/** Changes what someone gets, in one of the ways in which it goes wrong. Says whether it has answered. */
export function spoil(how, bytes, answer) {
  if (how === "busy") {
    answer.writeHead(503).end("Busy")
  } else if (how === "changed") {
    answer.end(Buffer.concat([bytes.subarray(0, -1), Buffer.from([bytes.at(-1) ^ 1])]))
  } else if (how === "short") {
    answer.end(bytes.subarray(0, bytes.length >> 1))
  } else if (how === "cut") {
    answer.writeHead(200, { "content-length": bytes.length })
    answer.write(bytes.subarray(0, bytes.length >> 1), () => answer.destroy())
  } else {
    return false
  }
  return true
}

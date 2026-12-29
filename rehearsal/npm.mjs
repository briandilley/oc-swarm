// What npm's registry says about the plugin, for ./check-install. `versions` are all that are out, with the newest first, and
// `read` gives a file of one: its package `plugin.tgz`, and `package.json` from in there.
import { createHash } from "node:crypto"

const NAME = "oc-swarm"

export function npm(path, versions, read) {
  const file = new RegExp(`^/${NAME}/-/${NAME}-([^/]+)\\.tgz$`).exec(path)?.[1]
  if (file) return versions.includes(file) ? read(file, "plugin.tgz") : undefined
  if (path !== `/${NAME}`) return undefined
  const about = versions.map((version) => {
    const integrity = `sha512-${createHash("sha512").update(read(version, "plugin.tgz")).digest("base64")}`
    const dist = { tarball: `https://registry.npmjs.org/${NAME}/-/${NAME}-${version}.tgz`, integrity }
    return [version, { ...JSON.parse(read(version, "package.json")), dist }]
  })
  // As plugin/npm/publish.mjs does it.
  const stable = versions.find((version) => !version.includes("-"))
  const tags = stable ? { latest: stable, beta: versions.find((version) => version.includes("-")) } : { latest: versions[0] }
  return JSON.stringify({ name: NAME, "dist-tags": tags, versions: Object.fromEntries(about) })
}

// A stand-in for npm's registry, for the plugin's own package. It keeps versions and tags as npm does, and is as strict:
// whoever changes something has to be signed in, and has to approve it again in a browser. A run of GitHub's gets in with
// a token of its own, if the package trusts its workflow. By itself, it runs with:
//   node plugin/tests/registry.ts <port>
// It says then which link someone has to open.

import { execFileSync } from "node:child_process"
import { createHash, randomUUID } from "node:crypto"
import { readFileSync } from "node:fs"
import { createServer, type IncomingMessage, type ServerResponse } from "node:http"
import type { AddressInfo } from "node:net"

type Manifest = { name: string; version: string; gitHead?: string; dist: { tarball: string; integrity: string } }
type Kept = { tags: Record<string, string>; versions: Record<string, Manifest>; files: Map<string, Buffer>; settings: object[] }
/** What a run of GitHub's says about itself. */
export type Claims = { repository: string; workflow: string; environment: string }
type Trusted = { id: string; type: string; permissions: string[]; claims: { repository: string; workflow_ref: { file: string }; environment?: string } }

const integrityOf = (data: Buffer) => `sha512-${createHash("sha512").update(data).digest("base64")}`

export class Registry {
  url = ""
  readonly packages = new Map<string, Kept>()
  readonly trusted: Trusted[] = []
  readonly requests: string[] = []
  /** Links that nobody has opened yet. */
  readonly links: string[] = []
  onLink = (_link: string) => {}
  /** What GitHub says about the run that asks it for a token. */
  claims: Claims = { repository: "briandilley/oc-swarm", workflow: "publish.yml", environment: "beta" }
  /** How long npm works on a new version before anyone sees it, in milliseconds. */
  takes = 0
  private readonly pending = new Set<string>()
  private readonly approved = new Map<string, boolean>()
  private readonly people = new Set<string>()
  private readonly codes = new Set<string>()
  private readonly runs = new Map<string, Trusted>()
  private readonly server = createServer((request, response) =>
    void this.serve(request, response).catch((error) => response.writeHead(500).end(String(error))),
  )

  static async start(port = 0, host = "127.0.0.1") {
    const one = new Registry()
    await new Promise<void>((ready) => one.server.listen(port, host, ready))
    one.url = `http://127.0.0.1:${(one.server.address() as AddressInfo).port}`
    return one
  }

  stop() {
    this.server.closeAllConnections()
    this.server.close()
  }

  /** Has this version, as if someone had published it with these tags. */
  add(file: string, ...tags: string[]) {
    const manifest = JSON.parse(execFileSync("tar", ["-xzOf", file, "package/package.json"], { encoding: "utf8" })) as Manifest
    const data = readFileSync(file)
    this.keep(manifest, data, Object.fromEntries(tags.map((tag) => [tag, manifest.version])))
  }

  private keep(manifest: Manifest, data: Buffer, tags: Record<string, string>) {
    const { name, version } = manifest
    // Whatever its tags are, npm calls the first version the latest.
    const kept: Kept = this.packages.get(name) ?? { tags: { latest: version }, versions: {}, files: new Map(), settings: [] }
    kept.versions[version] = { ...manifest, dist: { ...manifest.dist, integrity: integrityOf(data) } }
    kept.files.set(`${name}-${version}.tgz`, data)
    Object.assign(kept.tags, tags)
    this.packages.set(name, kept)
  }

  /** The run's own token from GitHub, which npm takes instead of someone's sign-in. */
  static tokenOf = (claims: Claims) =>
    ["{}", JSON.stringify(claims), "signature"].map((part) => Buffer.from(part).toString("base64url")).join(".")

  private async serve(request: IncomingMessage, response: ServerResponse) {
    const parts: Buffer[] = []
    for await (const part of request) parts.push(part)
    const read = () => JSON.parse(Buffer.concat(parts).toString())
    const { method = "" } = request
    const { pathname } = new URL(request.url!, this.url)
    const path = decodeURIComponent(pathname)
    this.requests.push(`${method} ${path}`)
    const say = (status: number, body: object, headers = {}) =>
      response.writeHead(status, { "content-type": "application/json", ...headers }).end(JSON.stringify(body))
    const missing = () => say(404, { error: "Not found" })
    const base = `http://${request.headers.host}`

    const link = () => {
      const id = randomUUID()
      this.approved.set(id, false)
      const page = `${base}/approve/${id}`
      this.links.push(page)
      this.onLink(page)
      return { page, done: `${base}/done/${id}` }
    }
    if (method === "POST" && path === "/-/v1/login") {
      const { page, done } = link()
      return say(200, { loginUrl: page, doneUrl: done })
    }
    const [, kind, id = ""] = /^\/(approve|done)\/([\w-]+)$/.exec(path) ?? []
    if (kind && !this.approved.has(id)) return missing()
    if (kind === "approve") {
      this.approved.set(id, true)
      this.links.splice(0, this.links.length, ...this.links.filter((one) => !one.endsWith(id)))
      return say(200, { approved: true })
    }
    if (kind === "done") {
      if (!this.approved.get(id)) return say(202, {}, { "retry-after": "1" })
      const token = `npm_${randomUUID().replaceAll("-", "")}`
      // The same page signs someone in and approves one change. npm uses what it gets for what it asked.
      this.people.add(token)
      this.codes.add(token)
      return say(200, { token })
    }

    // GitHub's part, which gives a run its own token.
    if (path === "/github-token") return say(200, { value: Registry.tokenOf(this.claims) })
    const token = /^Bearer (.+)$/.exec(request.headers.authorization ?? "")?.[1] ?? ""
    const [, wanted] = /^\/-\/npm\/v1\/oidc\/token\/exchange\/package\/(.+)$/.exec(path) ?? []
    if (wanted) {
      const claims = JSON.parse(Buffer.from(token.split(".")[1] ?? "", "base64url").toString()) as Claims
      const by = this.trusted.find(
        ({ claims: its }) =>
          its.repository === claims.repository && its.workflow_ref.file === claims.workflow && (its.environment ?? claims.environment) === claims.environment,
      )
      if (!by || !this.packages.has(wanted)) return say(404, { message: "OIDC token exchange error - package not found" })
      const short = `npm_${randomUUID().replaceAll("-", "")}`
      this.runs.set(short, by)
      return say(201, { token: short })
    }

    /** Whether they may change something. If not, this has answered already. */
    const may = (permission: string) => {
      const run = this.runs.get(token)
      if (run?.permissions.includes(permission)) return true
      if (run) return void say(403, { error: `This trusted publisher may not do that: ${permission}` })
      if (!this.people.has(token)) return void say(401, { error: "You must be logged in" })
      if (this.codes.delete(String(request.headers["npm-otp"] ?? ""))) return true
      const { page, done } = link()
      say(401, { error: "This operation requires a one-time password", authUrl: page, doneUrl: done }, { "www-authenticate": "OTP" })
    }

    if (method === "DELETE" && path.startsWith("/-/user/token/")) return this.people.delete(path.slice(14)) ? say(200, {}) : missing()
    if (path === "/-/whoami") return this.people.has(token) ? say(200, { username: "alex" }) : say(401, {})
    const [, name = "", what, tag] = /^\/-\/package\/([^/]+)\/(dist-tags|trust|access|visibility)(?:\/(.+))?$/.exec(path) ?? []
    if (what) {
      const kept = this.packages.get(name)
      if (!kept) return missing()
      if (what === "visibility") return say(200, { public: true })
      if (method === "GET") return what === "trust" ? say(200, this.trusted) : say(200, kept.tags)
      if (!may(what === "dist-tags" ? "manageDistTags" : what)) return
      if (what === "trust") {
        const added = (read() as Omit<Trusted, "id">[]).map((one) => ({ id: randomUUID(), ...one }))
        this.trusted.push(...added)
        return say(201, added)
      }
      if (what === "access") return kept.settings.push(read()), say(200, {})
      kept.tags[tag!] = read()
      return say(201, {})
    }

    const [, from = "", file = ""] = /^\/([^/]+)\/-\/([^/]+)$/.exec(path) ?? []
    const found = this.packages.get(from)?.files.get(file)
    if (found) return void response.writeHead(200, { "content-type": "application/octet-stream" }).end(found)
    const about = path.slice(1)
    if (!about || about.includes("/")) return missing()
    const kept = this.packages.get(about)
    if (method === "GET") {
      if (!kept) return missing()
      const versions = Object.entries(kept.versions).map(([version, one]) => {
        const dist = { ...one.dist, tarball: `${base}/${about}/-/${about}-${version}.tgz` }
        return [version, { ...one, dist }]
      })
      return say(200, { _id: about, name: about, "dist-tags": kept.tags, versions: Object.fromEntries(versions) })
    }
    if (method !== "PUT") return missing()
    if (!may("createPackage")) return
    const body = read() as { "dist-tags": Record<string, string>; versions: Record<string, Manifest>; _attachments: Record<string, { data: string }> }
    const [version, manifest] = Object.entries(body.versions)[0]!
    if (kept?.versions[version] || this.pending.has(version)) return say(403, { error: "You cannot publish over the previously published versions" })
    const data = Buffer.from(body._attachments[`${about}-${version}.tgz`]!.data, "base64")
    if (manifest.dist.integrity !== integrityOf(data)) return say(400, { error: "Damaged" })
    this.pending.add(version)
    setTimeout(() => this.keep(manifest, data, body["dist-tags"]), this.takes)
    return say(200, { success: true })
  }
}

if (process.argv[1] === import.meta.filename) {
  const registry = await Registry.start(Number(process.argv[2] ?? 0), process.argv[3])
  registry.onLink = (link) => console.log(`Someone has to open ${link}`)
  console.log(`npm's stand-in is at ${registry.url}`)
}

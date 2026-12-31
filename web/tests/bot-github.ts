import { generateKeyPairSync } from "node:crypto"
import { createServer, type Server } from "node:http"
import type { AddressInfo } from "node:net"

const APP = "fern-abc123"

/** As much of GitHub as the page of a bot needs. `crates/server/tests/support/bot_github.rs` has the rest. */
export class BotGitHub {
  private server?: Server
  private app = { redirect_url: "", callback_urls: [""], setup_url: "" }
  private readonly key = generateKeyPairSync("rsa", {
    modulusLength: 2048,
    privateKeyEncoding: { type: "pkcs1", format: "pem" },
    publicKeyEncoding: { type: "pkcs1", format: "pem" },
  }).privateKey
  private installed = false
  address = ""
  repositories = [
    { id: 1, full_name: "greenhouse-team/shop", private: true, default_branch: "main" },
    { id: 2, full_name: "greenhouse-team/site", private: false, default_branch: "main" },
    { id: 3, full_name: "greenhouse-team/salaries", private: true, default_branch: "main" },
  ]

  static async start() {
    const gitHub = new BotGitHub()
    const server = createServer(async (request, response) => {
      const url = new URL(request.url!, gitHub.address)
      let body = ""
      for await (const piece of request) body += piece
      const answer = gitHub.answer(`${request.method} ${url.pathname}`, url.searchParams, body)
      if (typeof answer === "string") return void response.writeHead(200, { "content-type": "text/html" }).end(answer)
      const [status, json] = answer
      response.writeHead(status, { "content-type": "application/json" }).end(status === 204 ? undefined : JSON.stringify(json))
    })
    await new Promise<void>((listening) => server.listen(0, "127.0.0.1", listening))
    gitHub.server = server
    gitHub.address = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`
    return gitHub
  }

  async stop() {
    this.server?.closeAllConnections()
    await new Promise((closed) => this.server?.close(closed))
  }

  /** A page of GitHub's for people, or the status and JSON for the server. */
  private answer(what: string, query: URLSearchParams, body: string): string | [number, object] {
    const page = (title: string, to: string) =>
      `<!doctype html><title>${title}</title><h1>${title}</h1><a href="${to.replaceAll("&", "&amp;")}">Go on</a>`
    const state = query.get("state")
    switch (what) {
      case "POST /organizations/greenhouse-team/settings/apps/new":
        this.app = JSON.parse(new URLSearchParams(body).get("manifest")!)
        return page("Create GitHub App", `${this.app.redirect_url}?code=made&state=${state}`)
      case "POST /api/app-manifests/made/conversions": {
        const owner = { login: "greenhouse-team", type: "Organization" }
        return [201, { id: 1, slug: APP, client_id: "Iv1", client_secret: "secret", pem: this.key, owner }]
      }
      case `GET /apps/${APP}/installations/new`:
        this.installed = true
        return page("Install", `${this.app.setup_url}?installation_id=7&setup_action=install`)
      case "GET /login/oauth/authorize":
        return page("Authorize", `${query.get("redirect_uri")}?code=allowed&state=${state}`)
      case "POST /login/oauth/access_token":
        return [200, { access_token: "ghu_1", refresh_token: "ghr_1", expires_in: 28_800 }]
      case "DELETE /api/applications/Iv1/grant":
        return [204, {}]
      case "GET /api/user":
      case "GET /api/user/583":
        return [200, { id: 583, login: "alex-example", name: null }]
      case "GET /api/app/installations":
        return [200, this.installed ? [{ id: 7, suspended_at: null }] : []]
      case "POST /api/app/installations/7/access_tokens":
        return [201, { token: "ghs_1" }]
      case "GET /api/installation/repositories":
        return [200, { total_count: this.repositories.length, repositories: this.repositories }]
    }
    // Who the app's commits are from.
    if (what.endsWith(`/${APP}%5Bbot%5D`)) return [200, { id: 4242 }]
    const asked = what.match(/^GET \/api\/repos\/(.+)\/collaborators\/alex-example\/permission$/)?.[1]
    // This one isn't for them, so not even its name may show.
    if (asked) return [200, { permission: asked.endsWith("/salaries") ? "none" : "write", user: { id: 583 } }]
    return [404, {}]
  }
}

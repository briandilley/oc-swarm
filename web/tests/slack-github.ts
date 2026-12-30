import { generateKeyPairSync } from "node:crypto"
import { createServer, type Server } from "node:http"
import type { AddressInfo } from "node:net"

/** As much of GitHub as the page of the Slack bot needs. `crates/server/tests/support/slack_github.rs` has the rest. */
export class SlackGitHub {
  private server?: Server
  address = ""
  /** Whether it answers what the server asks. */
  isAway = false

  static async start() {
    const github = new SlackGitHub()
    const { privateKey } = generateKeyPairSync("rsa", {
      modulusLength: 2048,
      publicKeyEncoding: { type: "pkcs1", format: "pem" },
      privateKeyEncoding: { type: "pkcs1", format: "pem" },
    })
    const repositories = ["shop", "notes", "website"].map((name, at) => ({
      id: at + 1,
      full_name: `greenhouse-team/${name}`,
      private: name !== "website",
      default_branch: "main",
    }))
    const answers: Record<string, unknown> = {
      "/api/app-manifests/once/conversions": {
        slug: "swarm-bot-abc",
        client_id: "Iv23PLANTED",
        pem: privateKey,
        owner: { login: "greenhouse-team", type: "Organization" },
      },
      "/api/app/installations": [{ id: 7, suspended_at: null }],
      "/api/app/installations/7/access_tokens": { token: "ghs_PLANTED" },
      "/api/installation/repositories": { total_count: repositories.length, repositories },
    }
    let home = ""
    const server = createServer(async (request, response) => {
      const url = new URL(request.url!, github.address)
      let body = ""
      for await (const part of request) body += part
      const go = (to: string) => response.writeHead(303, { location: to }).end()
      if (url.pathname === "/organizations/greenhouse-team/settings/apps/new") {
        const manifest = JSON.parse(new URLSearchParams(body).get("manifest")!)
        home = manifest.setup_url
        return go(`${manifest.redirect_url}?code=once&state=${url.searchParams.get("state")}`)
      }
      if (url.pathname === "/apps/swarm-bot-abc/installations/new") return go(home)
      const answer = github.isAway ? undefined : answers[url.pathname]
      response.writeHead(answer ? 200 : 404, { "content-type": "application/json" }).end(JSON.stringify(answer ?? {}))
    })
    await new Promise<void>((listening) => server.listen(0, "127.0.0.1", listening))
    github.server = server
    github.address = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`
    return github
  }

  async stop() {
    this.server?.closeAllConnections()
    await new Promise((closed) => this.server?.close(closed))
  }
}

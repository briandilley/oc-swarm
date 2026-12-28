import { execFileSync } from "node:child_process"
import { createHash, generateKeyPairSync, sign } from "node:crypto"
import { mkdtemp, readFile, rm } from "node:fs/promises"
import type { IncomingMessage, ServerResponse } from "node:http"
import { createServer, type Server } from "node:https"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { text } from "node:stream/consumers"

export const CLIENT = { id: "swarm-client", secret: "provider-SECRET-0123456789" }

/** Stands in for a service such as Authentik, with a page where someone chooses their account. A real browser goes
 * there and back, because only that shows which cookies it sends along. */
export class Provider {
  private readonly key = generateKeyPairSync("ec", { namedCurve: "P-256" })
  private readonly codes = new Map<string, { account: string; sent: Record<string, string> }>()
  private readonly accounts = ["riley.home", "alex.home", "sam.home"]
  private folder = ""
  private server?: Server
  /** Exactly as it calls itself. */
  address = ""
  /** What Alex pastes to trust it. */
  certificate = ""
  /** What it says about when it asked someone for their password, in seconds. Null if it doesn't. */
  askedAt: () => number | null = () => Date.now() / 1000
  /** Whether it answers the swarm with something that makes no sense. */
  isBroken = false

  /** `name` is this computer too, but another site for browsers than the other name of it. */
  static async start(name: "127.0.0.1" | "localhost") {
    const provider = new Provider()
    provider.folder = await mkdtemp(join(tmpdir(), "swarm-provider-"))
    const [key, certificate] = [join(provider.folder, "key.pem"), join(provider.folder, "certificate.pem")]
    // Vouches for itself, like many programs make one. Ends soon enough for the page to say so.
    const made = ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-subj", "/CN=authentik.internal", "-days", "20", "-out", certificate]
    execFileSync("openssl", made, { stdio: "ignore" })
    provider.certificate = await readFile(certificate, "utf8")
    const server = createServer({ key: await readFile(key), cert: provider.certificate }, (request, response) => {
      provider.answer(request, response).catch((error) => {
        console.error(error)
        response.writeHead(500).end()
      })
    })
    await new Promise<void>((listening) => server.listen(0, "127.0.0.1", listening))
    provider.server = server
    provider.address = `https://${name}:${(server.address() as AddressInfo).port}/`
    return provider
  }

  async stop() {
    this.server?.closeAllConnections()
    await new Promise((closed) => this.server?.close(closed))
    await rm(this.folder, { recursive: true, force: true })
  }

  private async answer(request: IncomingMessage, response: ServerResponse) {
    const { pathname, searchParams } = new URL(request.url!, this.address)
    const json = (body: unknown, status = 200) =>
      response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body))
    const part = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url")
    switch (`${request.method} ${pathname}`) {
      case "GET /.well-known/openid-configuration":
        return json({
          issuer: this.address,
          authorization_endpoint: `${this.address}authorize`,
          token_endpoint: `${this.address}token`,
          jwks_uri: `${this.address}keys`,
          response_types_supported: ["code"],
          id_token_signing_alg_values_supported: ["ES256"],
          token_endpoint_auth_methods_supported: ["client_secret_basic"],
        })
      case "GET /keys":
        return json({ keys: [{ ...this.key.publicKey.export({ format: "jwk" }), kid: "one", alg: "ES256", use: "sig" }] })
      case "GET /authorize": {
        const buttons = [...this.accounts, "Cancel"].map((name) => `<button name="account" value="${name}">${name}</button>`)
        // Sends a form to itself first, like most of them.
        return response
          .writeHead(200, { "content-type": "text/html" })
          .end(`<title>Authentik</title><h1>Sign in at Authentik</h1><form method="post">${buttons.join(" ")}</form>`)
      }
      case "POST /authorize": {
        const sent = Object.fromEntries(searchParams)
        const account = new URLSearchParams(await text(request)).get("account")!
        const back = new URL(sent.redirect_uri!)
        back.searchParams.set("state", sent.state!)
        if (account === "Cancel") back.searchParams.set("error", "access_denied")
        else {
          const code = `code-${this.codes.size}`
          this.codes.set(code, { account, sent })
          back.searchParams.set("code", code)
        }
        return response.writeHead(302, { location: back.href }).end()
      }
      case "POST /token": {
        const form = new URLSearchParams(await text(request))
        const kept = this.codes.get(form.get("code") ?? "")
        const challenge = createHash("sha256").update(form.get("code_verifier") ?? "").digest("base64url")
        const known = `Basic ${Buffer.from(`${CLIENT.id}:${CLIENT.secret}`).toString("base64")}`
        if (this.isBroken) return json({}, 500)
        if (request.headers.authorization !== known || kept?.sent.code_challenge !== challenge) return json({ error: "invalid_grant" }, 400)
        const now = Math.floor(Date.now() / 1000)
        const askedAt = this.askedAt()
        const claims = {
          iss: this.address,
          aud: CLIENT.id,
          sub: `id-of-${kept.account}`,
          preferred_username: kept.account,
          nonce: kept.sent.nonce,
          iat: now,
          exp: now + 300,
          ...(askedAt !== null && { auth_time: Math.floor(askedAt) }),
        }
        const signed = `${part({ alg: "ES256", kid: "one" })}.${part(claims)}`
        const signature = sign("sha256", Buffer.from(signed), { key: this.key.privateKey, dsaEncoding: "ieee-p1363" })
        return json({ access_token: "unused", token_type: "Bearer", id_token: `${signed}.${signature.toString("base64url")}` })
      }
    }
    response.writeHead(404).end()
  }
}


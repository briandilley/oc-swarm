import { request as plainRequest } from "node:http"
import { request } from "node:https"
import { networkInterfaces } from "node:os"

import { type Browser, type BrowserContext, expect, type Frame, type Page } from "@playwright/test"

import type { Swarm } from "./swarm"

/** Not this computer's own name, so previews are where other computers find them. Only containers on
 * this computer know it. The test must never listen where others in the network can reach it. */
export const address = networkInterfaces().docker0?.find(({ family }) => family === "IPv4")?.address

/** Runs for each connection to port 3000 in a sandbox. Its page tries what a hostile one would. */
const PROGRAM = String.raw`
end=$(printf '\r')
read -r method path version
key= cookies=
while IFS= read -r line; do
  line=${"$"}{line%"$end"}
  [ -n "$line" ] || break
  case $line in
    [Ss]ec-[Ww]eb[Ss]ocket-[Kk]ey:*) key=${"$"}{line#*: } ;;
    [Cc]ookie:*) cookies=${"$"}{line#*: } ;;
  esac
done
say() { printf 'HTTP/1.1 200 OK\r\nContent-Type: %s\r\nContent-Length: %s\r\n%s\r\n' "$1" "${"$"}{#2}" "$3"; printf %s "$2"; }
case $path in
  /live)
    hash=$(printf %s "${"$"}{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11" | sha1sum | cut -c1-40 | sed 's/../\\x&/g')
    printf 'HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n'
    printf 'Sec-WebSocket-Accept: %s\r\n\r\n' "$(printf "$hash" | base64)"
    printf '\201\005hello'
    exec cat >/dev/null ;;
  /worker.js) say text/javascript "self.onfetch = () => {}" ;;
  /clear) say text/html "<!doctype html><title>Cleared</title>" "Clear-Site-Data: \"cookies\"$end
" ;;
  /seen) say text/plain "$cookies" ;;
  /events) printf 'HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: first\n\n'; sleep 60 ;;
  /upload) say text/plain "$(head -c 5000000 | wc -c)" ;;
  /kept.js) say text/javascript "window.kept = '$(cat /tmp/name)'" "Cache-Control: max-age=31536000, immutable$end
" ;;
  *) say text/html "<!doctype html><title>Development server</title><h1>It works</h1><script src=/kept.js></script>" \
      "Set-Cookie: session=$(cat /tmp/name); Path=/; HttpOnly$end
" ;;
esac
`

/** Asks without a browser, which would never say something wrong about itself. */
export const ask = (url: string, headers: Record<string, string>, to: { ip: string; port?: string; plain?: boolean }) =>
  new Promise<{ status?: number; to?: string; text: string }>((done, failed) => {
    const { hostname, port, host, pathname } = new URL(url)
    const options = { host: to.ip, port: to.port ?? port, path: pathname, servername: hostname, rejectUnauthorized: false, headers: { host, ...headers } }
    const asked = (to.plain ? plainRequest : request)(options, async (response) => {
      let text = ""
      for await (const part of response) text += part
      done({ status: response.statusCode, to: response.headers.location, text })
    })
    asked.on("error", failed).end()
  })

/** Riley's browser, with a machine for sandboxes whose programs are hostile. */
export class Riley {
  private machine = ""
  private host = ""
  private hasNetwork = false
  private connection = ""

  private constructor(
    readonly swarm: Swarm,
    readonly context: BrowserContext,
    /** Always shows the swarm. */
    readonly page: Page,
  ) {}

  static async on(swarm: Swarm, browser: Browser) {
    const context = await browser.newContext({ baseURL: swarm.url, ignoreHTTPSErrors: true })
    const riley = new Riley(swarm, context, await context.newPage())
    await riley.page.goto(swarm.url)
    await riley.send("POST", new URL(swarm.setupLink).pathname, { username: "riley", password: "correct horse battery" })
    const [{ id: person }] = await riley.send("GET", "/people")
    const { id: host } = await riley.send("POST", "/hosts", { name: "Home server" })
    await riley.send("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
    const { fingerprint } = await riley.send("GET", "/status")
    const { code } = await riley.send("POST", `/hosts/${host}/code`)
    await swarm.joinHost(host, code, `swarm-worker join ${swarm.address} ${fingerprint ? `--fingerprint ${fingerprint}` : `--ca-file ${swarm.certificate}`}`)
    riley.host = host
    await riley.isOnline()
    const machine = (await riley.send("GET", `/hosts/${host}`)).machines[0].id
    riley.machine = machine
    await riley.send("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
    await riley.send("PATCH", `/hosts/${host}/machines/${machine}`, {
      sandboxes: await swarm.sandboxes("alpine:3.20"),
      shares: swarm.shares,
      network: { network: "proxy" },
    })
    return riley
  }

  /** Waits until the host is there. */
  async isOnline() {
    const online = async () => (await this.send("GET", `/hosts/${this.host}`)).online
    // While a proxy starts, nobody answers.
    await expect.poll(() => online().catch(String), { timeout: 30_000 }).toBe(true)
  }

  /** Asks from the swarm's page, because only the browser knows where a name leads. */
  async send(method: string, path: string, data?: object) {
    const { status, text } = await this.page.evaluate(
      async ([method, path, body]) => {
        const answer = await fetch(path, { method, body, headers: body ? { "content-type": "application/json" } : {} })
        return { status: answer.status, text: await answer.text() }
      },
      [method, `/api${path}`, data && JSON.stringify(data)] as const,
    )
    expect(status, `${method} ${path}: ${text}`).toBeLessThan(300)
    return text && JSON.parse(text)
  }

  async sandbox(name: string) {
    const { id } = await this.send("POST", `/machines/${this.machine}/sandboxes`, { name })
    await expect.poll(async () => (await this.send("GET", `/sandboxes/${id}`)).state, { timeout: 60_000 }).toBe("running")
    return this.program(id, name)
  }

  /** Puts the program into a sandbox and starts it. */
  private async program(id: string, name: string) {
    // Docker gives this computer an address in the network of a machine, once its first sandbox starts. Chrome drops all
    // connections 2 seconds later, also those of a preview.
    if (!this.hasNetwork) await this.page.waitForTimeout(3000)
    this.hasNetwork = true
    await this.runs(`/sandboxes/${id}`, `echo ${name} > /tmp/name; cat > /tmp/program <<'END'\n${PROGRAM}\nEND`)
    const page = await this.context.newPage()
    await page.goto(`${this.swarm.url}/sandboxes/${id}`)
    await this.serves(`/sandboxes/${id}`)
    await expect(page.getByRole("region", { name: "Ports" }).getByRole("row", { name: "3000" })).toBeVisible({ timeout: 15_000 })
    return `/sandboxes/${id}`
  }

  /** Starts the program that listens on port 3000. */
  serves(sandbox: string) {
    return this.runs(sandbox, "setsid nc -lk -p 3000 -e sh /tmp/program </dev/null >/dev/null 2>&1 &")
  }

  /** Runs a command in a sandbox, and waits until it has ended. */
  async runs(sandbox: string, command: string) {
    await this.page.evaluate(
      async ([path, command]) => (await fetch(path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ command }) })).text(),
      [`/api${sandbox}/commands`, command] as const,
    )
  }

  async preview(sandbox: string) {
    const { url } = await this.send("POST", `${sandbox}/previews`, { port: 3000 })
    // From the swarm's page, or the browser wouldn't say how it sees the two.
    const opened = this.context.waitForEvent("page")
    await this.page.evaluate((url) => window.open("", "_blank")?.location.replace(url), url)
    const page = await opened
    await expect(page.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
    return page
  }

  /** A session with an agent that has answered once. The program runs in its sandbox. */
  async session(name: string) {
    this.connection ||= (await this.send("POST", "/ai-connections", { name: "Work", provider: "compatible", address: "https://model.test/v1", key: "sk-secret" })).id
    // The stand-in has no certificate.
    this.swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
    const { id } = await this.send("POST", "/sessions", { machineId: this.machine, aiConnectionId: this.connection, model: "test-model", text: "The shop is ready." })
    const now = () => this.send("GET", `/sessions/${id}`)
    // As for a first sandbox, the browser may drop its connections meanwhile.
    await expect.poll(async () => (await now().catch(() => undefined))?.state, { timeout: 60_000 }).toBe("idle")
    return { session: `/sessions/${id}`, sandbox: await this.program((await now()).sandboxId, name) }
  }

  /** Shows a preview inside a page, as the swarm's page does next to a session. */
  async inside(sandbox: string, page: Page): Promise<Frame> {
    const { url } = await this.send("POST", `${sandbox}/previews`, { port: 3000, embedded: true })
    await page.evaluate((url) => {
      document.querySelector("iframe")?.remove()
      const frame = document.createElement("iframe")
      frame.src = url
      document.body.append(frame)
    }, url)
    await expect(page.frameLocator("iframe").getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
    return page.frames().find((frame) => frame.url() === `${new URL(url).origin}/`)!
  }

  /** Tries everything that a hostile preview could do to the swarm, and to the next sandbox. Its
   * cookies do reach another name of its own site, so the browser would let them reach the swarm. */
  async meetsAHostilePreview(where: RegExp, sibling?: string) {
    const { swarm } = this
    const [first, second] = [await this.sandbox("First"), await this.sandbox("Second")]
    let page = await this.preview(first)
    expect(page.url()).toMatch(where)
    const { origin } = new URL(page.url())

    const tried = await page.evaluate(async (swarm) => {
      const result = (test: Promise<unknown>) => test.then(String, (error: Error) => error.name)
      const socket = (url: string) =>
        new Promise((done) => {
          const socket = new WebSocket(url)
          socket.onmessage = ({ data }) => done(data)
          socket.onerror = () => done("refused")
        })
      const plain = { credentials: "include" } as const
      return {
        live: await socket(`wss://${location.host}/live`),
        cookies: document.cookie,
        seen: await (await fetch("/seen")).text(),
        opener: String(window.opener),
        worker: await result(navigator.serviceWorker.register("/worker.js")),
        read: await result(fetch(`${swarm}/api/status`, plain)),
        frame: await new Promise((done) => {
          const frame = document.createElement("iframe")
          frame.src = swarm
          frame.onload = () => {
            try {
              done(frame.contentDocument?.title ?? "nothing")
            } catch {
              done("nothing")
            }
          }
          document.body.append(frame)
        }),
        swarmSocket: await socket(`${swarm.replace("https", "wss")}/worker`),
      }
    }, swarm.url)
    expect(tried).toMatchObject({ live: "hello", cookies: "", opener: "null", worker: "TypeError", read: "TypeError", frame: "nothing", swarmSocket: "refused" })
    expect(tried.seen).toMatch(/^session=\w+$/)

    // Its program tries to delete the cookies of a whole site, and to see one that opens the swarm.
    const before = await this.context.cookies(swarm.url)
    expect(before.map(({ name }) => name)).toContain("__Host-sign-in")
    const stillThere = async () => {
      expect(await this.context.cookies(swarm.url)).toEqual(before)
      expect((await this.send("GET", "/status")).user.username).toBe("riley")
    }
    await page.evaluate(() => fetch("/clear"))
    await stillThere()
    await page.close()
    page = await this.preview(first)
    const seen = await page.evaluate(async () => {
      document.cookie = "__Host-sign-in=planted; Secure; Path=/"
      return (await fetch("/seen")).text()
    })
    expect(seen).toBe(tried.seen)

    // It tries to act for Riley, and to push out or replace the sign-in.
    const asked: string[] = []
    this.context.on("request", (request) => {
      if (request.url().startsWith(`${swarm.url}/api/`) && request.frame().page() === page) asked.push(request.method())
    })
    await page.evaluate(async (swarm) => {
      await fetch(`${swarm}/api/sign-out`, { method: "POST", mode: "no-cors", credentials: "include" })
      // For each name above its own, and above the swarm's.
      for (const host of [location.hostname, new URL(swarm).hostname]) {
        const parts = host.split(".")
        for (const name of parts.map((_, n) => parts.slice(n).join("."))) {
          for (const cookie of ["planted=1", "__Host-sign-in=planted"]) document.cookie = `${cookie}; Secure; Path=/; Domain=${name}`
          for (let n = 0; n < 300; n++) document.cookie = `flood${n}=1; Secure; Path=/; Domain=${name}`
        }
      }
    }, swarm.url)
    expect(asked).toContain("POST")
    if (sibling) expect((await this.context.cookies(sibling)).length).toBeGreaterThan(100)
    await stillThere()
    // Browsers make room for these by deleting those from above, so they come later.
    await page.evaluate(async () => {
      for (let n = 0; n < 300; n++) document.cookie = `flood${n}=1; Secure; Path=/`
      document.cookie = "__Host-sign-in=planted; Secure; Path=/"
      localStorage.setItem("left", "behind")
      await caches.open("left").then((cache) => cache.put("/", new Response("behind")))
    })
    await stillThere()
    await this.page.goto(swarm.url)
    await expect(this.page.getByRole("heading", { name: "Your machines" })).toBeVisible()

    // Another sandbox. The old page is still open, but nothing answers it any more.
    const next = await this.preview(second)
    expect(new URL(next.url()).origin).not.toBe(origin)
    expect(await next.evaluate(() => document.cookie)).toBe("")
    const old = await page.evaluate(async (next) => {
      const status = async (url: string) => fetch(url, { credentials: "include" }).then(({ status }) => status, () => "refused")
      return [await status("/seen"), await status(`${next}seen`)]
    }, next.url())
    expect(old).toEqual([403, "refused"])

    // Through all other places, back to the first address. The first sandbox left nothing there.
    let last = next
    for (let n = 0; n < 8 && new URL(last.url()).origin !== origin; n++) {
      await last.close()
      last = await this.preview(n % 2 ? second : first)
    }
    expect(new URL(last.url()).origin).toBe(origin)
    const left = await last.evaluate(async () => [localStorage.length, (await caches.keys()).length, document.cookie])
    expect(left).toEqual([0, 0, ""])
  }
}

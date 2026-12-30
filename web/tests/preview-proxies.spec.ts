import { type IncomingMessage } from "node:http"
import { request } from "node:https"
import { json } from "node:stream/consumers"

import { type Browser, chromium, expect, test } from "@playwright/test"

import { PhonesContainer } from "./phones-container"
import { fromReadme, Proxy, PORTS, replace } from "./proxy"
import { address, ask, Riley } from "./riley"
import { Swarm } from "./swarm"

/** As in the guide. */
const names = { swarm: "swarm.example", previews: "swarm-previews.example", proxied: PORTS.join() }

/** It makes certificates itself, but can't get real ones. The last block is only for the worker, which
 * doesn't know the names. */
const CADDY = `{
  local_certs
  skip_install_trust
  admin off
  default_sni 127.0.0.1
}
${fromReadme("caddyfile")}
127.0.0.1 {
  tls /certificate.pem /key.pem
  reverse_proxy SERVER
}`

const NGINX = replace(fromReadme("nginx"), { "/path/to/cert.pem": "/certificate.pem", "/path/to/key.pem": "/key.pem" })
const HOST = "proxy_set_header Host $http_host;"
const UPGRADE = ["proxy_set_header Upgrade $http_upgrade;", "proxy_set_header Connection $connection_upgrade;"]
/** Hosts can still connect, or there would be nothing to show. */
const WITHOUT_WEB_SOCKETS = replace(NGINX, {
  [UPGRADE[0]!]: "",
  [UPGRADE[1]!]: "",
  "location / {": `location = /worker { ${UPGRADE.join(" ")} ${HOST} proxy_pass http://SERVER; }\n  location / {`,
})

const kinds = [
  { kind: "Caddy", image: "caddy:2-alpine", file: "/etc/caddy/Caddyfile", settings: CADDY },
  { kind: "nginx", image: "nginx:alpine", file: "/etc/nginx/conf.d/default.conf", settings: NGINX },
]

for (const { kind, image, file, settings } of kinds) {
  test.describe(`behind ${kind}`, () => {
    test.describe.configure({ mode: "serial" })
    let swarm: Swarm
    let proxy: Proxy
    let browser: Browser
    let riley: Riley
    let sandbox = ""

    test.beforeAll(async () => {
      swarm = await Swarm.start(true, `proxy_${kind.toLowerCase()}`, address ?? "127.0.0.1", names)
      proxy = await Proxy.choosePorts()
      await proxy.run(swarm, image, file, settings)
      browser = await chromium.launch({ args: [proxy.rules(names.swarm, names.previews)] })
      swarm.address = `https://127.0.0.1:${proxy.ports.get(443)}`
      await expect.poll(() => ask(`${swarm.address}/ready`, {}, { ip: "127.0.0.1" }).then(({ status }) => status, String), { timeout: 20_000 }).toBe(200)
      riley = await Riley.on(swarm, browser)
      sandbox = await riley.sandbox("Shop")
    })

    test.afterAll(async () => {
      await browser?.close()
      proxy?.stop()
      await swarm?.stop()
    })

    /** Until the page asks whether to really open it. */
    const choosePort = async (port: number) => {
      const page = await riley.context.newPage()
      await page.goto(`${swarm.url}${sandbox}`)
      await page.getByLabel("Another port").fill(`${port}`)
      await page.getByRole("region", { name: "Ports" }).getByRole("button", { name: "Open", exact: true }).click()
      return page
    }

    test("a preview works like without one", async () => {
      const page = await choosePort(3000)
      const dialog = page.getByRole("dialog")
      const opened = riley.context.waitForEvent("page")
      await page.waitForTimeout(400) // The dialog finds out about WebSockets.
      await expect(dialog.getByText("Pages may not update")).toHaveCount(0)
      await dialog.getByRole("button", { name: "Open preview" }).click()
      const tab = await opened
      await expect(tab.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
      expect(tab.url()).toMatch(/^https:\/\/swarm-previews\.example:2808[0-7]\/$/)
      const seen = await tab.evaluate(async () => {
        const socket = new WebSocket(`wss://${location.host}/live`)
        const live = await new Promise((done) => {
          socket.onmessage = ({ data }) => done(data)
          socket.onerror = () => done("refused")
        })
        // The program doesn't end this one for a minute.
        const events = (await fetch("/events")).body!.getReader()
        const first = new TextDecoder().decode((await events.read()).value)
        await events.cancel()
        const upload = await fetch("/upload", { method: "POST", body: new Uint8Array(5_000_000) })
        return { live, first, upload: (await upload.text()).trim() }
      })
      expect(seen).toEqual({ live: "hello", first: "data: first\n\n", upload: "5000000" })
      await tab.close()
      // The same next to a session.
      await page.goto(swarm.url)
      const inside = await riley.inside(sandbox, page)
      const works = await inside.evaluate(async () => {
        const socket = new WebSocket(`wss://${location.host}/live`)
        const live = new Promise((done) => {
          socket.onmessage = ({ data }) => done(data)
          socket.onerror = () => done("refused")
        })
        return [(await fetch("/seen")).status, await live]
      })
      expect(works).toEqual([200, "hello"])
      await page.close()
    })

    test("a port of the sandbox reaches a device", async () => {
      const started = await riley.send("POST", "/device/start", { name: "Laptop" })
      await riley.send("POST", "/device-requests/answer", { code: started.code, approve: true })
      const { token } = await riley.send("POST", "/device/token", { secret: started.secret })
      const headers = { authorization: `Bearer ${token}` }
      const { id } = await riley.page.evaluate(
        async ([path, headers]) => (await fetch(path, { method: "POST", headers: { ...headers, "content-type": "application/json" }, body: '{"port":3000}' })).json(),
        [`/api/device${sandbox}/forwards`, headers] as const,
      )
      const answer = await new Promise<string>((done, failed) => {
        const upgrade = { ...headers, connection: "Upgrade", upgrade: "swarm-forward" }
        const asked = request(`${swarm.address}/api/device/forwards/${id}/connection`, { rejectUnauthorized: false, headers: upgrade })
        asked.on("upgrade", (_, socket, head) => {
          let text = head.toString()
          socket.on("data", (part) => (text += part)).on("close", () => done(text))
          socket.write("GET /seen HTTP/1.1\r\nCookie: a=1\r\n\r\n")
        })
        asked.on("response", ({ statusCode }) => failed(new Error(`${statusCode}`))).on("error", failed).end()
      })
      expect(answer).toMatch(/^HTTP\/1\.1 200 OK\r\n[^]*a=1$/)
    })

    test("a hostile preview can't use the swarm or see the next sandbox", async () => {
      await riley.meetsAHostilePreview(/^https:\/\/swarm-previews\.example:2808[0-7]\/$/)
    })

    test("asking the server past the proxy gets nobody further", async () => {
      const page = await riley.preview(sandbox)
      const { origin, port } = new URL(page.url())
      const other = `https://${names.previews}:${PORTS.find((one) => `${one}` !== port)}`
      const cookie = async (url: string) => (await riley.context.cookies(url)).filter(({ name }) => name.startsWith("__Host-")).map(({ name, value }) => `${name}=${value}`)
      const [signIn, both] = [await cookie(swarm.url), await cookie(origin)]
      const inside = both.filter((one) => one.startsWith("__Host-preview-inside="))
      const preview = both.filter((one) => !inside.includes(one))
      expect([signIn.length, preview.length, inside.length]).toEqual([1, 1, 1])
      const server = { ip: address ?? "127.0.0.1", port: `${swarm.port}`, plain: true }
      const all: Record<string, number | undefined> = {}
      for (const [host, url] of Object.entries({ swarm: swarm.url, preview: origin, other })) {
        for (const [who, cookies] of Object.entries({ nobody: [], riley: signIn, viewer: preview, inside, both: [...signIn, ...preview] })) {
          for (const path of ["/seen", "/api/people"]) {
            const headers = { cookie: cookies.join("; ") }
            const through = { ip: "127.0.0.1", port: `${proxy.ports.get(Number(new URL(url).port || 443))}` }
            const [past, usual] = [await ask(`${url}${path}`, headers, server), await ask(`${url}${path}`, headers, through)]
            expect(past, `${host} ${who} ${path}`).toEqual(usual)
            if (path !== "/seen" || host !== "swarm") all[`${host} ${path} ${who}`] = past.status
          }
        }
      }
      // Only the right cookie at the right host. The one for the swarm's page needs a browser that says where it asks from.
      const opens = Object.entries(all).filter(([, status]) => status === 200)
      expect(opens.map(([what]) => what)).toEqual([
        "swarm /api/people riley",
        "swarm /api/people both",
        "preview /seen viewer",
        "preview /api/people viewer",
        "preview /seen both",
        "preview /api/people both",
      ])
      await page.close()
    })

    test("a phone gets in, hears of events at once, and its sign-out ends them", async () => {
      const container = await PhonesContainer.start()
      try {
        await swarm.restart({ SWARM_PHONES: container.socket })
        await riley.isOnline()
        const through = { host: "127.0.0.1", port: proxy.ports.get(443), servername: names.swarm, rejectUnauthorized: false }
        const phone = (path: string, headers: Record<string, string>) =>
          new Promise<IncomingMessage>((answer, failed) =>
            request({ ...through, path, headers: { host: names.swarm, accept: "application/json", ...headers } }, answer).on("error", failed).end(),
          )
        const { code, urls } = await riley.send("POST", "/phones/code", { onThisPhone: true })
        expect(urls).toEqual([swarm.url])
        const { token } = (await json(await phone(`/auth/connect/${code}`, {}))) as { token: string }
        const signIn = (token: string) => ({ authorization: `Basic ${Buffer.from(`opencode:${token}`).toString("base64")}` })
        const headers = signIn(token)
        expect((await phone("/api/event", signIn(`${token}x`))).statusCode).toBe(401)

        const events = await phone("/api/event", headers)
        expect(events.statusCode).toBe(200)
        const heard = events[Symbol.asyncIterator]()
        const next = async () => String((await heard.next()).value)
        expect(await next()).toBe("data: 1\n\n")
        // A proxy that waits for more would keep this one.
        container.say("data: 2\n\n")
        expect(await next()).toBe("data: 2\n\n")
        const all = await riley.send("GET", "/sign-ins")
        await riley.send("DELETE", `/sign-ins/${all.find((one: { phone?: boolean }) => one.phone).id}`)
        await expect(next()).rejects.toThrow()
        expect((await phone("/api/event", headers)).statusCode).toBe(401)
      } finally {
        await swarm.restart({})
        await riley.isOnline()
        await container.stop()
      }
    })

    if (kind !== "nginx") return

    test("a proxy that hides the host or the port says so", async () => {
      for (const host of ["", "proxy_set_header Host $host;", `proxy_set_header Host ${names.swarm};`]) {
        await proxy.run(swarm, image, file, replace(NGINX, { [HOST]: host }))
        await riley.isOnline()
        const page = await riley.context.newPage()
        await page.goto(`${swarm.url}${sandbox}`)
        const { url } = await riley.send("POST", `${sandbox}/previews`, { port: 3000 })
        const opened = riley.context.waitForEvent("page")
        await page.evaluate((url) => window.open("", "_blank")?.location.replace(url), url)
        const tab = await opened
        await expect(tab.getByText("It has to pass on the Host header unchanged, with the port."), host).toBeVisible()
        expect(tab.url()).toBe(url)
        await tab.screenshot({ path: "test-results/preview-proxy-host.png" })
        // Without its link, the server can take this for the swarm. Nobody can sign in there.
        const { origin } = new URL(url)
        await tab.goto(origin)
        if (host.includes("$host")) await expect(tab.getByText("There is no preview here.")).toBeVisible()
        else {
          await tab.getByLabel("Username").fill("riley")
          await tab.getByLabel("Password", { exact: true }).fill("correct horse battery")
          await tab.getByRole("button", { name: "Sign in", exact: true }).click()
          await expect(tab.getByText(`Open the swarm at ${swarm.url}/ instead.`)).toBeVisible()
        }
        expect((await riley.context.cookies(origin)).map(({ name }) => name)).not.toContain("__Host-sign-in")
        await tab.close()
        await page.close()
      }
    })

    test("a proxy without WebSockets says so before a preview opens", async () => {
      await proxy.run(swarm, image, file, WITHOUT_WEB_SOCKETS)
      await riley.isOnline()
      const page = await choosePort(8000)
      const dialog = page.getByRole("dialog")
      await expect(dialog.getByText("Pages may not update by themselves")).toBeVisible()
      await expect(dialog.getByText("or a proxy on the way does")).toBeVisible()
      await page.waitForTimeout(400) // It fades in.
      await page.screenshot({ path: "test-results/preview-no-web-sockets.png" })
      await page.close()
    })
  })
}

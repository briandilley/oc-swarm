import { request } from "node:https"

import { type Browser, chromium, expect, test } from "@playwright/test"

import { Proxy, PORTS } from "./proxy"
import { address, ask, Riley } from "./riley"
import { Swarm } from "./swarm"

const names = { swarm: "alex-swarm.duckdns.org", previews: "alex-previews.duckdns.org", proxied: PORTS.join() }

/** The second block is only for the worker, which doesn't know the names. */
const CADDY = `{
  local_certs
  skip_install_trust
  admin off
  default_sni 127.0.0.1
}
${names.swarm}, ${PORTS.map((port) => `${names.previews}:${port}`).join(", ")} {
  tls /certificate.pem /key.pem
  reverse_proxy SERVER
}
127.0.0.1 {
  tls /certificate.pem /key.pem
  reverse_proxy SERVER
}`

const UPGRADE = "proxy_set_header Upgrade $http_upgrade; proxy_set_header Connection $connection_upgrade;"
const nginx = (host: string, upgrade = UPGRADE) => `
map $http_upgrade $connection_upgrade { default upgrade; '' close; }
server {
  listen 443 ssl;
  listen 28080-28087 ssl;
  server_name ${names.swarm} ${names.previews};
  ssl_certificate /certificate.pem;
  ssl_certificate_key /key.pem;
  client_max_body_size 0;
  proxy_http_version 1.1;
  proxy_buffering off;
  proxy_read_timeout 1h;
  ${host}
  location / { ${upgrade} ${upgrade && host} proxy_pass http://SERVER; }
  location = /worker { ${UPGRADE} proxy_pass http://SERVER; }
}`
const HOST = "proxy_set_header Host $http_host;"

const kinds = [
  { kind: "Caddy", image: "caddy:2-alpine", file: "/etc/caddy/Caddyfile", settings: CADDY },
  { kind: "nginx", image: "nginx:alpine", file: "/etc/nginx/conf.d/default.conf", settings: nginx(HOST) },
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
      expect(tab.url()).toMatch(/^https:\/\/alex-previews\.duckdns\.org:2808[0-7]\/$/)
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
      await riley.meetsAHostilePreview(/^https:\/\/alex-previews\.duckdns\.org:2808[0-7]\/$/)
    })

    test("asking the server past the proxy gets nobody further", async () => {
      const page = await riley.preview(sandbox)
      const { origin, port } = new URL(page.url())
      const other = `https://${names.previews}:${PORTS.find((one) => `${one}` !== port)}`
      const cookie = async (url: string) => (await riley.context.cookies(url)).filter(({ name }) => name.startsWith("__Host-")).map(({ name, value }) => `${name}=${value}`)
      const [signIn, preview] = [await cookie(swarm.url), await cookie(origin)]
      expect([signIn.length, preview.length]).toEqual([1, 1])
      const server = { ip: address ?? "127.0.0.1", port: `${swarm.port}`, plain: true }
      const all: Record<string, number | undefined> = {}
      for (const [host, url] of Object.entries({ swarm: swarm.url, preview: origin, other })) {
        for (const [who, cookies] of Object.entries({ nobody: [], riley: signIn, viewer: preview, both: [...signIn, ...preview] })) {
          for (const path of ["/seen", "/api/people"]) {
            const headers = { cookie: cookies.join("; ") }
            const through = { ip: "127.0.0.1", port: `${proxy.ports.get(Number(new URL(url).port || 443))}` }
            const [past, usual] = [await ask(`${url}${path}`, headers, server), await ask(`${url}${path}`, headers, through)]
            expect(past, `${host} ${who} ${path}`).toEqual(usual)
            if (path !== "/seen" || host !== "swarm") all[`${host} ${path} ${who}`] = past.status
          }
        }
      }
      // Only the right cookie at the right host.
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

    if (kind !== "nginx") return

    test("a proxy that hides the host or the port says so", async () => {
      for (const host of ["", "proxy_set_header Host $host;", `proxy_set_header Host ${names.swarm};`]) {
        await proxy.run(swarm, image, file, nginx(host))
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
      await proxy.run(swarm, image, file, nginx(HOST, ""))
      await riley.isOnline()
      const page = await choosePort(8000)
      await expect(page.getByRole("dialog").getByText("Pages may not update by themselves")).toBeVisible()
      await page.close()
    })
  })
}

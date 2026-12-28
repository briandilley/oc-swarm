import { request } from "node:https"

import { expect, test } from "@playwright/test"

import { address, Riley } from "./riley"
import { Swarm } from "./swarm"

/** As at a service for dynamic DNS, where only a list says that two names aren't one site. */
const names = { swarm: "alex-swarm.duckdns.org", previews: "alex-previews.duckdns.org" }
const ip = address ?? "127.0.0.1"

test.describe.configure({ mode: "serial" })
// Only the browser knows these names, and it finds no others.
const known = [...Object.values(names), "other.alex-previews.duckdns.org"].map((name) => `MAP ${name} ${ip}`)
test.use({ launchOptions: { args: [`--host-resolver-rules=${known}, MAP * ~NOTFOUND`] } })

let swarm: Swarm
let riley: Riley

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(true, "preview_names", ip, names)
  riley = await Riley.on(swarm, browser)
})

test.afterAll(() => swarm?.stop())

/** Asks the server without a browser, which would never say something wrong about itself. */
const ask = (url: string, headers: Record<string, string>) =>
  new Promise<{ status?: number; to?: string; text: string }>((done, failed) => {
    const { hostname, port, pathname } = new URL(url)
    const options = { host: ip, port, path: pathname, servername: hostname, rejectUnauthorized: false, headers: { host: `${hostname}:${port}`, ...headers } }
    const asked = request(options, async (response) => {
      let text = ""
      for await (const part of response) text += part
      done({ status: response.statusCode, to: response.headers.location, text })
    })
    asked.on("error", failed).end()
  })

test("a hostile preview at a name of its own can't use the swarm or see the next sandbox", async () => {
  await riley.meetsAHostilePreview(/^https:\/\/alex-previews\.duckdns\.org:\d+\/$/, "https://other.alex-previews.duckdns.org")
})

test("a preview only opens if the browser says that it keeps it apart", async () => {
  const sandbox = await riley.sandbox("Apart")
  const { url } = await riley.send("POST", `${sandbox}/previews`, { port: 3000 })
  for (const [site, reason] of [
    ["same-site", "takes alex-previews.duckdns.org and the swarm for the same site"],
    ["same-origin", "takes alex-previews.duckdns.org and the swarm for the same site"],
    ["none", "with the button on the sandbox's page"],
    [undefined, "didn't say whether it keeps alex-previews.duckdns.org apart"],
  ]) {
    const { status, text } = await ask(url, site ? { "sec-fetch-site": site } : {})
    expect([status, text], site).toEqual([403, expect.stringContaining(reason!)])
  }
  // A real browser, from a page at another name of the previews' site.
  const other = "https://other.alex-previews.duckdns.org/"
  await riley.context.route(other, (route) => route.fulfill({ contentType: "text/html", body: `<a href="${url}">Open</a>` }))
  const page = await riley.context.newPage()
  await page.goto(other)
  await page.getByRole("link", { name: "Open" }).click()
  await expect(page.getByText("the swarm for the same site")).toBeVisible()
  await page.screenshot({ path: "test-results/preview-same-site.png" })
  await page.close()
  // None of them used up the link.
  expect((await ask(url, { "sec-fetch-site": "cross-site" })).status).toBe(200)
})

test("the swarm answers nobody at the previews' name, but at its other addresses", async () => {
  const { port } = new URL(swarm.url)
  const browser = { "sec-fetch-mode": "cors", "sec-fetch-site": "same-origin" }
  for (const host of [names.previews, "other.alex-previews.duckdns.org"]) {
    for (const headers of [browser, {}]) expect((await ask(`https://${host}:${port}/api/status`, headers)).status, host).toBe(403)
    const led = await ask(`https://${host}:${port}/hosts`, { "sec-fetch-mode": "navigate" })
    expect([led.status, led.to]).toEqual([303, `${swarm.url}/hosts`])
  }
  // Also if a proxy hides the name that the browser went to.
  const { origin } = new URL(swarm.address)
  expect((await ask(`${origin}/api/status`, { ...browser, origin: `https://${names.previews}:28080` })).status).toBe(403)
  // If the domain fails, people still get in.
  expect((await ask(`${origin}/api/status`, { ...browser, origin })).status).toBe(200)
  const page = await riley.context.newPage()
  await page.goto(`https://${names.previews}:${port}/`)
  expect(new URL(page.url()).origin).toBe(swarm.url)
  await page.close()
})

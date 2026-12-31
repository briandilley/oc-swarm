import { expect, test } from "@playwright/test"

import { address, ask, Riley } from "./riley"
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
    const { status, text } = await ask(url, site ? { "sec-fetch-site": site } : {}, { ip })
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
  expect((await ask(url, { "sec-fetch-site": "cross-site" }, { ip })).status).toBe(200)
})

test("only the swarm's page shows a preview at a name inside it", async () => {
  const sandbox = await riley.sandbox("Inside")
  const page = await riley.context.newPage()
  await page.goto(swarm.url)
  const { origin } = new URL((await riley.inside(sandbox, page)).url())
  expect(origin).toMatch(/^https:\/\/alex-previews\.duckdns\.org:\d+$/)
  // Not even another page of the previews' site.
  const other = "https://other.alex-previews.duckdns.org/"
  await riley.context.route(other, (route) => route.fulfill({ contentType: "text/html", body: `<iframe src="${origin}/"></iframe>` }))
  // Chromium asks before a page reaches a private address. Only the server is left to refuse.
  await riley.context.grantPermissions(["local-network-access"], { origin: new URL(other).origin })
  const answered = riley.context.waitForEvent("response", (response) => response.url() === `${origin}/`)
  await page.goto(other)
  expect((await answered).status()).toBe(403)
  await page.waitForTimeout(500)
  await expect(page.frameLocator("iframe").getByText("It works")).toHaveCount(0)
  await page.close()
})

test("the swarm answers nobody at the previews' name, but at its other addresses", async () => {
  const { port } = new URL(swarm.url)
  const browser = { "sec-fetch-mode": "cors", "sec-fetch-site": "same-origin" }
  for (const host of [names.previews, "other.alex-previews.duckdns.org"]) {
    for (const headers of [browser, {}]) expect((await ask(`https://${host}:${port}/api/status`, headers, { ip })).status, host).toBe(403)
    const led = await ask(`https://${host}:${port}/hosts`, { "sec-fetch-mode": "navigate" }, { ip })
    expect([led.status, led.to]).toEqual([303, `${swarm.url}/hosts`])
  }
  // Also if a proxy hides the name that the browser went to.
  const { origin } = new URL(swarm.address)
  expect((await ask(`${origin}/api/status`, { ...browser, origin: `https://${names.previews}:28080` }, { ip })).status).toBe(403)
  // If the domain fails, people still get in.
  expect((await ask(`${origin}/api/status`, { ...browser, origin }, { ip })).status).toBe(200)
  const page = await riley.context.newPage()
  await page.goto(`https://${names.previews}:${port}/`)
  expect(new URL(page.url()).origin).toBe(swarm.url)
  await page.close()
})

test("the sandbox's page says so if the browser doesn't get to the preview", async () => {
  const sandbox = await riley.sandbox("Lost")
  const page = await riley.context.newPage()
  await page.goto(`${swarm.url}${sandbox}`)
  const ports = page.getByRole("region", { name: "Ports" })
  const lost = ports.getByText("Your browser didn't get to the preview")
  const dialog = page.getByRole("dialog")
  await ports.getByRole("button", { name: "Open port 3000" }).click()
  await expect(dialog.getByText("whoever runs it could read along")).toBeVisible()
  // Both have certificates that browsers know.
  await expect(dialog.getByText("may warn you about its certificate")).toHaveCount(0)
  // As if a firewall kept these ports closed.
  const previews = `https://${names.previews}:*/**`
  await riley.context.route(previews, (route) => route.abort("connectionrefused"))
  const opened = riley.context.waitForEvent("page")
  await dialog.getByRole("button", { name: "Open preview" }).click()
  const broken = await opened
  await expect(lost).toBeVisible({ timeout: 20_000 })
  await expect(ports.getByText(/Nothing arrived at https:\/\/alex-previews\.duckdns\.org:\d+\. .* let the ports \d+ to \d+ through\./)).toBeVisible()
  await page.screenshot({ path: "test-results/preview-unreachable.png", fullPage: true })
  await broken.close()

  await riley.context.unroute(previews)
  const again = riley.context.waitForEvent("page")
  await ports.getByRole("button", { name: "Show port 3000" }).click()
  await expect((await again).getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
  await expect(lost).toHaveCount(0)
  // Also after the time in which it could have said so.
  await page.waitForTimeout(11_000)
  await expect(lost).toHaveCount(0)
  await (await again).close()
  await page.close()
})

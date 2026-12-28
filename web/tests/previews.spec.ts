import { type BrowserContext, expect, test } from "@playwright/test"

import { address, Riley } from "./riley"
import { Swarm } from "./swarm"

test.describe.configure({ mode: "serial" })

let swarm: Swarm
let riley: Riley
let context: BrowserContext

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(true, "previews", address ?? "localhost")
  riley = await Riley.on(swarm, browser)
  context = riley.context
})

test.afterAll(() => swarm?.stop())

test("Riley opens and closes a preview on the sandbox's page", async () => {
  const shop = await riley.sandbox("Shop")
  const page = await context.newPage()
  await page.goto(`${swarm.url}${shop}`)
  const ports = page.getByRole("region", { name: "Ports" })
  const dialog = page.getByRole("dialog")
  await ports.getByRole("button", { name: "Open port 3000" }).click()
  await expect(dialog.getByText("A preview can reach devices in your home network more easily than a website can.")).toBeVisible()
  await expect(dialog.getByText("whoever runs it could read along")).toBeVisible()
  await page.waitForTimeout(400) // The dialog fades in, and finds out about WebSockets.
  await expect(dialog.getByText("Pages may not update")).toHaveCount(0)
  await page.screenshot({ path: "test-results/preview-warning.png" })
  const open = async (name: string, from = dialog) => {
    const opened = context.waitForEvent("page")
    await from.getByRole("button", { name, exact: true }).click()
    const tab = await opened
    await expect(tab.getByRole("heading", { name: "It works" })).toBeVisible({ timeout: 15_000 })
    expect(await tab.evaluate(() => window.opener)).toBe(null)
    return tab
  }
  const tab = await open("Open preview")
  await expect(dialog).toHaveCount(0)
  await expect(ports.getByText("Open", { exact: true }).first()).toBeVisible()
  // Showing it again is the same preview, without another question.
  const again = await open("Show port 3000", ports)
  expect(again.url()).toBe(tab.url())
  await again.close()

  // A port where nothing listens yet.
  await ports.getByLabel("Another port").fill("8000")
  await ports.getByRole("button", { name: "Open", exact: true }).click()
  const opened = context.waitForEvent("page")
  await dialog.getByRole("button", { name: "Open preview" }).click()
  const early = await opened
  await expect(early.getByText("Nothing answers on port 8000.")).toBeVisible({ timeout: 15_000 })
  await expect(ports.getByRole("row", { name: "8000" })).toContainText("keeps trying")
  await page.screenshot({ path: "test-results/previews-open.png", fullPage: true })

  await ports.getByRole("button", { name: "Close port 3000" }).click()
  await expect(ports.getByRole("button", { name: "Open port 3000" })).toBeVisible()
  await tab.reload()
  await expect(tab.getByText("This preview is closed.")).toBeVisible()

  // Another sandbox says which previews it closes. This is as wide as a phone.
  const blog = await riley.sandbox("Blog")
  await page.setViewportSize({ width: 375, height: 700 })
  await page.goto(`${swarm.url}${blog}`)
  await ports.getByRole("button", { name: "Open port 3000" }).click()
  await expect(dialog.getByText("This closes your previews of Shop")).toBeVisible()
  await page.waitForTimeout(400)
  await page.screenshot({ path: "test-results/preview-other-phone.png" })
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await (await open("Open preview")).close()
  await expect(early.getByText("This preview is closed.")).toBeVisible({ timeout: 15_000 })
  await page.screenshot({ path: "test-results/previews-phone.png", fullPage: true })

  // A browser that opens no tab and refuses WebSockets, as older phones may.
  await page.addInitScript(() => {
    window.open = () => null
    window.WebSocket = class {
      constructor() {
        throw new Error("no WebSocket")
      }
    } as unknown as typeof WebSocket
  })
  await page.reload()
  await ports.getByLabel("Another port").fill("8001")
  await ports.getByRole("button", { name: "Open", exact: true }).click()
  await expect(dialog.getByText("Pages may not update by themselves")).toBeVisible()
  await dialog.getByRole("button", { name: "Open preview" }).click()
  const linked = context.waitForEvent("page")
  await ports.getByRole("link", { name: "Open the preview" }).click()
  await expect((await linked).getByText("Nothing answers on port 8001.")).toBeVisible({ timeout: 15_000 })
  for (const one of context.pages()) if (one !== riley.page) await one.close()
})

test("a hostile preview can't use the swarm or see the next sandbox", async () => {
  await riley.meetsAHostilePreview(address ? /^https:\/\/\[::ffff:[0-9a-f:]+\]:\d+\/$/ : /^https:\/\/127\.0\.0\.1:\d+\/$/)
})

test("the browser asks each sandbox for its own files", async () => {
  const [first, second] = [await riley.sandbox("Third"), await riley.sandbox("Fourth")]
  for (let n = 0; n < 9; n++) {
    const page = await riley.preview(n % 2 ? second : first)
    // Its script comes after the text that the preview shows first.
    const kept = await page.waitForFunction(() => (window as unknown as { kept?: string }).kept).then((kept) => kept.jsonValue())
    const [, seen] = (await page.evaluate(async () => (await fetch("/seen")).text())).split("=")
    // Each has the name of its sandbox. An old copy would have the other one.
    expect([kept, seen]).toEqual(n % 2 ? ["Fourth", "Fourth"] : ["Third", "Third"])
    await page.close()
  }
})

import { expect, type Page, test } from "@playwright/test"

import type { HostPrograms, PartOfCheck, TriedVersion } from "../src/api"
import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"
const NAMES = ["packages", "fits", "basics", "sandbox", "claude", "chatgpt", "back"] as const

test.describe.configure({ mode: "serial" })

let swarm: Swarm
let alex: Page
const problems: string[] = []

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(false, "versions")
  const context = await browser.newContext({ baseURL: swarm.url })
  alex = await context.newPage()
  alex.on("pageerror", (error) => problems.push(error.message))
  alex.on("console", (message) => {
    if (message.type() === "error" && !message.text().startsWith("Failed to load resource")) problems.push(message.text())
  })
  await alex.goto(swarm.setupLink)
  await alex.getByLabel("Username").fill("alex")
  await alex.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await alex.getByLabel("Repeat password").fill(PASSWORD)
  await button("Create administrator").click()
  await expect(alex.getByRole("heading", { name: "Your machines" })).toBeVisible()
})

test.afterAll(() => swarm?.stop())

test.afterEach(() => expect(problems).toEqual([]))

const button = (name: string) => alex.getByRole("button", { name, exact: true })
const section = () => alex.getByRole("region", { name: "Newer versions" })
const dialog = () => alex.getByRole("dialog")

/** On a computer and on a phone, where nothing may be wider than the screen. */
async function picture(name: string) {
  await alex.waitForTimeout(300)
  await alex.screenshot({ path: `test-results/${name}.png`, fullPage: true, animations: "disabled" })
  const size = alex.viewportSize()!
  await alex.setViewportSize({ width: 375, height: 700 })
  await alex.waitForTimeout(300)
  expect(await alex.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await alex.screenshot({ path: `test-results/${name}-phone.png`, fullPage: true, animations: "disabled" })
  await alex.setViewportSize(size)
}

test("without the internet, the page says what doesn't work", async () => {
  await alex.goto("/hosts/opencode")
  await expect(section().getByText("The server hasn't looked for newer releases yet.")).toBeVisible()
  // This server has no builder either.
  await expect(section().getByText("its builder isn't running")).toBeVisible()
  await expect(button("Try another version")).toBeDisabled()
  await expect(section().getByRole("alert")).toHaveCount(0)

  await button("Look for newer versions").click()
  const alert = section().getByRole("alert")
  await expect(alert).toContainText("The server can't reach registry.npmjs.org.")
  await expect(alert).toContainText("Everything else works without it.")
  await expect(section().getByText("The server hasn't looked")).toHaveCount(0)
  await picture("versions-no-internet")

  const daily = section().getByRole("switch", { name: "Look once a day" })
  await expect(daily).not.toBeChecked()
  // Mantine lays its own switch over the real one. It changes once the server has saved it.
  await daily.click({ force: true })
  await expect(daily).toBeChecked()
  await alex.reload()
  await expect(daily).toBeChecked()
  await alex.goto("/audit")
  await expect(alex.getByRole("row", { name: /alex Turned on looking for new versions of OpenCode/ })).toBeVisible()
})

test("Alex tries a version, and sees what came out", async () => {
  const parts = (failed: PartOfCheck["part"][], running?: PartOfCheck["part"]): PartOfCheck[] => {
    const at = running ? NAMES.indexOf(running) : NAMES.length
    return NAMES.map((part, n) => ({ part, state: n === at ? "running" : n > at ? "waiting" : failed.includes(part) ? "failed" : "passed" }))
  }
  const newest = { version: "2.7.2", publishedAt: "2026-12-25T10:00:00Z", fitsClaude: true }
  const shown: HostPrograms = {
    openCode: "2.6.7",
    program: "ab12",
    goesBackTo: ["2.6.4"],
    mark: "as shown",
    hosts: [],
    newer: { tested: "2.6.7", looks: true, lookedAt: "2026-12-28T10:00:00Z", problem: "", newest },
    tries: { builder: "ready", restarts: false, running: null, last: null },
  }
  await alex.route("**/api/programs", (route) => route.fulfill({ json: shown }))
  const sent: unknown[] = []
  let refusal = ""
  await alex.route("**/api/programs/try", (route) => {
    sent.push(route.request().postDataJSON())
    if (refusal) return route.fulfill({ status: 422, json: { error: refusal } })
    shown.tries.builder = "working"
    shown.tries.running = { id: "one", version: "2.7.2", by: "alex", startedAt: "2026-12-28T10:00:00Z", parts: parts([], "claude") }
    return route.fulfill({ status: 204 })
  })
  await alex.route("**/api/programs/try/one", (route) => {
    sent.push(route.request().method())
    return route.fulfill({ status: 204 })
  })
  await alex.goto("/hosts/opencode")

  // Nothing begins before the warning.
  await expect(section().getByText("OpenCode 2.7.2 is out")).toBeVisible()
  await picture("versions-newer")
  await button("Try 2.7.2").click()
  await expect(dialog().getByText("Agents may stop working, or work in another way than you expect.")).toBeVisible()
  await expect(dialog().getByText("No host gets it by itself.")).toBeVisible()
  await picture("versions-warning")
  await dialog().getByRole("button", { name: "Cancel" }).click()
  expect(sent).toEqual([])

  // A number that can't be tried says why where it was entered.
  refusal = "There is no OpenCode 2.9.9."
  await button("Try another version").click()
  await expect(dialog().getByText("Agents may stop working")).toBeVisible()
  await dialog().getByLabel("Version of OpenCode").fill("2.9.9")
  await dialog().getByRole("button", { name: "Build and check" }).click()
  await expect(dialog().getByText("There is no OpenCode 2.9.9.")).toBeVisible()
  await alex.keyboard.press("Escape")
  await expect(dialog()).toHaveCount(0)
  refusal = ""

  await button("Try 2.7.2").click()
  await dialog().getByRole("button", { name: "Build and check" }).click()
  await expect(section().getByText("Building and checking OpenCode 2.7.2")).toBeVisible()
  expect(sent).toEqual([{ version: "2.9.9" }, { version: "2.7.2" }])
  const list = section().getByRole("list", { name: "Parts of the check" })
  await expect(list.getByRole("listitem")).toHaveText([/packages.*: Works/, /own part.*: Works/, /asks before.*: Works/, /sandboxes.*: Works/, /Claude plans: Now/, /ChatGPT plans: Waits/, /go back to OpenCode 2\.6\.7: Waits/])
  await expect(button("Try 2.7.2")).toBeDisabled()
  await picture("versions-running")
  await button("Stop").click()
  await expect.poll(() => sent.at(-1)).toBe("DELETE")

  const ends = async (last: Partial<TriedVersion>) => {
    shown.tries = { builder: "ready", restarts: false, running: null, last: { version: "2.7.2", state: "passed", parts: parts([]), problem: "", endedAt: "2026-12-28T10:05:00Z", program: null, ...last } }
    await alex.reload()
    return section().getByRole("alert")
  }
  await expect(await ends({ program: "cd34" })).toContainText("OpenCode 2.7.2 passed the check")
  await expect(button("Build 2.7.2 again")).toBeEnabled()
  await expect(button("Try 2.7.2")).toHaveCount(0)
  await picture("versions-passed")

  // The builder starts again after each try. That isn't a problem, unless it takes too long.
  shown.tries.builder = "missing"
  shown.tries.restarts = true
  await alex.reload()
  await expect(button("Build 2.7.2 again")).toBeEnabled()
  await expect(section().getByText("its builder isn't running")).toHaveCount(0)
  shown.tries.restarts = false
  await alex.reload()
  await expect(section().getByText('restart the container "builder"')).toBeVisible()
  await expect(button("Build 2.7.2 again")).toBeDisabled()

  // It names what stops for whom, and that Alex can't know who that is.
  const plans = await ends({ program: "cd34", parts: parts(["claude", "chatgpt"]) })
  await expect(plans).toContainText("OpenCode 2.7.2 doesn't work with Claude and ChatGPT plans")
  await expect(plans).toContainText("Agents with a Claude or ChatGPT plan stop working on every host that gets 2.7.2. You can't see here who uses such a plan")
  await expect(plans).toContainText("Works with Claude plans: Failed")
  await picture("versions-plans")

  const refused = await ends({ state: "refused", problem: "It doesn't work with sandboxes, keys or subagents.", parts: parts(["sandbox"], "claude").map((one) => (one.state === "running" ? { ...one, state: "waiting" } : one)) })
  await expect(refused).toContainText("OpenCode 2.7.2 can't be used")
  await expect(refused).toContainText("No host got it, and none can.")
  await expect(refused).toContainText("Works with Claude plans: Not checked")
  await picture("versions-refused")

  await expect(await ends({ state: "unfinished", problem: "The server can't reach registry.npmjs.org.", parts: [] })).toContainText("That says nothing about this version.")
  await expect(await ends({ state: "stopped", parts: [] })).toContainText("was stopped")
  newest.fitsClaude = false
  shown.tries.last = null
  await alex.reload()
  await expect(section().getByText("it can only come with an update of the swarm")).toBeVisible()
  await expect(button("Try 2.7.2")).toHaveCount(0)
})

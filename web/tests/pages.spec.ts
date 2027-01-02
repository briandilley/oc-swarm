import { randomUUID } from "node:crypto"
import { readFile, rm, truncate, writeFile } from "node:fs/promises"
import { type AddressInfo, connect, createServer, type Socket } from "node:net"

import { type Browser, type BrowserContextOptions, expect, type FileChooser, type Locator, type Page, test } from "@playwright/test"

import { Models } from "../../plugin/tests/model-server.ts"
import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

// Each test continues where the last one stopped, as two people set up their home.
test.describe.configure({ mode: "serial" })

let swarm: Swarm
let alex: Page
let riley: Page
const problems: string[] = []

/** Someone's own browser, which reports anything the pages get wrong. */
async function open(browser: Browser, options: BrowserContextOptions = {}) {
  const context = await browser.newContext({ baseURL: swarm.url, ...options })
  const page = await context.newPage()
  page.on("pageerror", (error) => problems.push(error.message))
  page.on("console", (message) => {
    // The browser logs every refused request, and some here are meant to be refused.
    if (message.type() === "error" && !message.text().startsWith("Failed to load resource")) problems.push(message.text())
  })
  return page
}

/** A way to the server that can break, like the one of a phone that leaves its Wi-Fi. */
async function breakable() {
  const sockets = new Set<Socket>()
  let isBroken = false
  const proxy = createServer((from) => {
    if (isBroken) return from.destroy()
    const to = connect(Number(new URL(swarm.url).port), "127.0.0.1")
    const pass = (one: Socket, other: Socket) => {
      sockets.add(one)
      one.on("close", () => sockets.delete(one))
      one.on("error", () => other.destroy())
      one.pipe(other)
    }
    pass(from, to)
    pass(to, from)
  })
  await new Promise<void>((done) => proxy.listen(0, "127.0.0.1", done))
  const cut = () => {
    isBroken = true
    for (const socket of sockets) socket.destroy()
  }
  return {
    server: `http://127.0.0.1:${(proxy.address() as AddressInfo).port}`,
    cut,
    repair: () => (isBroken = false),
    close: () => {
      cut()
      proxy.close()
    },
  }
}

const dialog = (page: Page) => page.getByRole("dialog")
/** Presses a button on the page itself, once any dialog has closed. */
async function press(page: Page, name: string) {
  await expect(dialog(page)).toHaveCount(0)
  await page.getByRole("button", { name, exact: true }).click()
}
const choose = (within: Locator, name: string) => within.getByRole("button", { name, exact: true }).click()
const go = (page: Page, name: string) =>
  page.getByRole("navigation").getByRole("link", { name, exact: true }).click()
const heading = (page: Page, name: string) => expect(page.getByRole("heading", { name, level: 1 })).toBeVisible()

/** Fills in and sends the form in the open dialog. */
async function fill(page: Page, label: string, value: string, button: string, role?: "textbox") {
  const field = role ? dialog(page).getByRole(role, { name: label }) : dialog(page).getByLabel(label)
  await field.fill(value)
  await dialog(page).getByRole("button", { name: button }).click()
}

/** Alex changes the settings of "Linux containers" without the pages. */
async function changeMachine(change: object) {
  const changed = await alex.evaluate(async (change) => {
    const [host] = await (await fetch("/api/hosts")).json()
    const { machines } = await (await fetch(`/api/hosts/${host.id}`)).json()
    const machine = machines.find(({ name }: { name: string }) => name === "Linux containers")
    const headers = { "content-type": "application/json" }
    const path = `/api/hosts/${host.id}/machines/${machine.id}`
    return (await fetch(path, { method: "PATCH", headers, body: JSON.stringify(change) })).status
  }, change)
  expect(changed).toBe(204)
}

async function choosePassword(page: Page, button: string) {
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await page.getByLabel("Repeat password").fill(PASSWORD)
  await press(page, button)
}

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start()
  alex = await open(browser)
  riley = await open(browser)
})

test.afterAll(() => swarm?.stop())

test.afterEach(() => expect(problems).toEqual([]))

test("Alex sets up the server and signs in", async () => {
  await alex.goto("/hosts")
  await heading(alex, "This server isn't set up yet")

  await alex.goto(swarm.setupLink)
  await alex.getByLabel("Username").fill("alex")
  await alex.getByLabel("Password", { exact: true }).fill("too short")
  await alex.getByLabel("Repeat password").fill("too short")
  await press(alex, "Create administrator")
  await expect(alex.getByText("Use at least 12 characters.")).toBeVisible()
  await choosePassword(alex, "Create administrator")
  await heading(alex, "Your machines")

  await press(alex, "Account: alex")
  await expect(alex.getByRole("menu").getByText("OpenCode Swarm development")).toBeVisible()
  await alex.getByRole("menuitem", { name: "Sign out" }).click()
  await heading(alex, "Sign in")
  await alex.getByLabel("Username").fill("alex")
  await alex.getByLabel("Password", { exact: true }).fill("wrong horse battery")
  await press(alex, "Sign in")
  await expect(alex.getByRole("alert")).toHaveText("That username and password don't match.")
  await alex.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await press(alex, "Sign in")
  await heading(alex, "Your machines")
})

test("Alex joins a host and adds machines", async () => {
  await go(alex, "Hosts")
  await press(alex, "Add host")
  await fill(alex, "Name", "Home server", "Add host")
  await heading(alex, "Home server")
  await expect(alex.getByText("Not joined yet")).toBeVisible()

  // A version that everybody can get, which the server of these tests isn't.
  const install = "curl -fsSL https://ocswarm.com/install.sh | sh -s -- 0.1.0"
  await alex.route("**/api/hosts/*/code", async (route) => {
    const response = await route.fetch()
    await route.fulfill({ response, json: { ...(await response.json()), install } })
  })
  await press(alex, "Create a code")
  await expect(dialog(alex).getByText(install)).toBeVisible()
  await expect(dialog(alex).getByText(`oc-swarm host ${swarm.url}`)).toBeVisible()
  await expect(dialog(alex).getByText("./deploy/host")).toBeHidden()
  await dialog(alex).getByRole("button", { name: "From a copy of the source" }).click()
  await expect(dialog(alex).getByText(`./deploy/host ${swarm.url}`)).toBeVisible()
  await dialog(alex).getByRole("button", { name: "Done" }).click()
  await alex.unroute("**/api/hosts/*/code")

  await press(alex, "Create a code")
  await expect(dialog(alex).getByText("git clone https://github.com/briandilley/oc-swarm.git")).toBeVisible()
  await expect(dialog(alex).getByText(`./deploy/host ${swarm.url}`)).toBeVisible()
  await expect(dialog(alex).getByText("swarm-worker join")).toBeHidden()
  const code = await dialog(alex).locator("pre").nth(2).innerText()
  await dialog(alex).getByRole("button", { name: "Done" }).click()
  await swarm.joinHost(new URL(alex.url()).pathname.split("/").at(-1)!, code)
  // Without reloading.
  await expect(alex.getByText("Online", { exact: true })).toBeVisible({ timeout: 15_000 })

  const resources = alex.getByRole("region", { name: "Resources" })
  await expect(resources.getByText(/^\d+ cores? · \d+%$/)).toBeVisible({ timeout: 10_000 })
  await expect(resources.getByRole("progressbar", { name: "Memory" })).toBeVisible()
  await expect(resources.getByRole("progressbar", { name: "Disk /", exact: true })).toBeVisible()

  await press(alex, "Add machine")
  await fill(alex, "Name", "Linux containers", "Add machine")
  await expect(alex.getByRole("link", { name: "Linux containers" })).toBeVisible()
  await press(alex, "Add machine")
  await fill(alex, "Name", "linux containers", "Add machine")
  await expect(dialog(alex).getByText("There is already a machine called linux containers.")).toBeVisible()
  // Only what this host can run.
  await dialog(alex).getByRole("combobox", { name: "System" }).click()
  await expect(alex.getByRole("option")).toHaveText(process.platform === "darwin" ? ["Linux", "macOS"] : ["Linux"])
  await alex.getByRole("option", { name: "Linux" }).click()
  await alex.keyboard.press("Escape")
  await expect(dialog(alex)).toHaveCount(0)

  await press(alex, "Change")
  await fill(alex, "Seconds", "5", "Save")
  await expect(dialog(alex).getByText("Choose an outage limit between")).toBeVisible()
  await fill(alex, "Seconds", "300", "Save")
  await expect(alex.getByText("Outage limit: 300 seconds")).toBeVisible()
  await press(alex, "Change when unused sandboxes sleep")
  await fill(alex, "Minutes without use", "2", "Save")
  await expect(dialog(alex).getByText("Choose between 5 minutes and 7 days")).toBeVisible()
  await alex.waitForTimeout(300)
  await alex.screenshot({ path: "test-results/sleep-settings.png" })
  await fill(alex, "Minutes without use", "45", "Save")
  await expect(alex.getByText("Unused sandboxes sleep after 45 minutes")).toBeVisible()
  await expect(alex.getByText("People can keep theirs running for up to 8 hours.")).toBeVisible()
})

test("Alex changes what agents are told", async () => {
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "What agents are told", exact: true }).click()
  await heading(alex, "What agents are told")
  const text = alex.getByRole("textbox", { name: "Text" })
  const example = alex.getByRole("region", { name: "What an agent gets" })
  await expect(text).toHaveValue(/^You're working in OpenCode Swarm, on the machine \{machine\}\./)
  await expect(example).toContainText("on the machine Workshop. Your commands run in a sandbox: a Debian 13 container with 2 cores")
  await expect(alex.getByText(/^About \d+ tokens, which go along/)).toBeVisible()
  await expect(alex.getByRole("region", { name: "What the swarm fills in" }).getByText("{folder}")).toBeVisible()
  await alex.screenshot({ path: "test-results/agent-text.png", fullPage: true })

  // A mistake shows before anyone saves it.
  await text.fill("Greet the penguins on {machin}.")
  await expect(alex.getByText("The swarm doesn't know {machin}.")).toBeVisible()
  await press(alex, "Save")
  await expect(alex.getByText("The swarm doesn't know {machin}.")).toBeVisible()
  await text.fill("Greet the penguins on {machine}.")
  await expect(example).toContainText("Greet the penguins on Workshop.")
  await press(alex, "Save")
  await expect(alex.getByRole("button", { name: "Go back to the standard one" })).toBeVisible()

  // A machine uses that until it gets its own, which starts as a copy.
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "Home server" }).click()
  await alex.getByRole("link", { name: "Linux containers" }).click()
  const settings = alex.getByRole("region", { name: "Settings" })
  await expect(settings.getByText("The text of the swarm.")).toBeVisible()
  await alex.getByRole("link", { name: "Show what agents are told" }).click()
  await expect(alex.getByRole("region", { name: "The text of the swarm" })).toContainText("Greet the penguins on {machine}.")
  await press(alex, "Write its own")
  await expect(text).toHaveValue("Greet the penguins on {machine}.")
  await expect(example).toContainText("Greet the penguins on Linux containers.")
  await text.fill("Greet the bears.")
  await press(alex, "Save")
  await expect(alex.getByRole("button", { name: "Use the text of the swarm" })).toBeVisible()

  // Another version of the swarm brings a new standard text, and changes neither of them.
  swarm.database("UPDATE installation SET agent_text_standard = 'old'")
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "What agents are told", exact: true }).click()
  await expect(alex.getByText("The standard text has changed since")).toBeVisible()
  await expect(text).toHaveValue("Greet the penguins on {machine}.")
  await press(alex, "Show the standard one")
  await expect(alex.getByRole("alert").getByText("Your folder")).toBeVisible()
  await alex.waitForTimeout(300)
  await alex.screenshot({ path: "test-results/agent-text-newer.png", fullPage: true })
  // What someone typed meanwhile stays, here and while the page saves.
  await text.fill("Greet the whales.")
  await press(alex, "Keep mine")
  await expect(alex.getByText("The standard text has changed since")).toHaveCount(0)
  await expect(text).toHaveValue("Greet the whales.")
  await alex.route("**/api/agent-text", async (route) => {
    if (route.request().method() === "PUT") await new Promise((resolve) => setTimeout(resolve, 500))
    await route.continue()
  })
  await press(alex, "Save")
  await text.fill("Greet the whales twice.")
  await expect.poll(() => swarm.database("SELECT agent_text FROM installation").trim()).toBe("Greet the whales.")
  await alex.waitForTimeout(1000)
  await expect(text).toHaveValue("Greet the whales twice.")
  await alex.unroute("**/api/agent-text")
  await press(alex, "Save")
  await expect(alex.getByRole("button", { name: "Save", exact: true })).toBeDisabled()
  await expect(text).toHaveValue("Greet the whales twice.")

  // Both go back.
  await press(alex, "Go back to the standard one")
  await choose(dialog(alex), "Go back to the standard one")
  await expect(text).toHaveValue(/^You're working in OpenCode Swarm/)
  const machines = alex.getByRole("region", { name: "Machines with their own text" })
  await machines.getByRole("link", { name: "Linux containers" }).click()
  await expect(text).toHaveValue("Greet the bears.")
  await press(alex, "Use the text of the swarm")
  await choose(dialog(alex), "Use the text of the swarm")
  await expect(alex.getByRole("region", { name: "The text of the swarm" })).toContainText("You're working in OpenCode Swarm")
})

test("Alex sees which OpenCode each host runs", async () => {
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "OpenCode", exact: true }).click()
  await heading(alex, "OpenCode on your hosts")
  // This server has none.
  await expect(alex.getByText("This server came without OpenCode")).toBeVisible()
  await expect(alex.getByRole("link", { name: "Home server" })).toBeVisible()

  const host = (name: string, state: string | null, more = {}) => ({ id: name, name, online: true, openCode: "2.6.4", state, percent: 0, problem: "", cantStart: "", chosen: false, change: null, goesBackTo: null, canRetry: state?.startsWith("failed") ?? false, untested: null, ...more })
  const neither = "It ended before it was ready. Going back didn't work either. This host doesn't have enough free disk space to try it on a copy first."
  const hosts = [
    host("attic", "current", { openCode: "2.6.7" }),
    host("basement", "fetching", { percent: 40 }),
    host("cellar", "failed", { problem: "answer a prompt" }),
    host("den", "changing", { openCode: "2.6.7", chosen: true, goesBackTo: "2.6.4" }),
    host("entrance", "failedForSome", { openCode: "2.6.7", chosen: true, goesBackTo: "2.6.4", problem: "The check took too long." }),
    host("garage", "waiting", { online: false }),
    host("hall", "ready", { change: { state: "changing", percent: 0, problem: "" } }),
    host("kitchen", "waiting", { problem: "There is too little space on the disk." }),
    host("office", "ready"),
    host("old-laptop", "tooOld", { openCode: null }),
    host("safe", "refuses", { online: false }),
    host("shed", null),
    host("studio", "refuses", { problem: "go on with an older session", cantStart: "go on with an older session" }),
    host("tower", "ready", { cantStart: neither, canRetry: true }),
    host("workshop", "failedForSome", { openCode: "2.6.7", chosen: true, problem: neither, cantStart: neither }),
  ]
  let ways = ["2.6.4"]
  // What is newer than that has a test of its own, in versions.spec.ts.
  const newer = { newer: { tested: "2.6.7", looks: false, lookedAt: null, problem: "", newest: null }, tries: { builder: "ready", running: null, last: null } }
  await alex.route("**/api/programs", (route) => route.fulfill({ json: { openCode: "2.6.7", program: "ab12", goesBackTo: ways, mark: "as shown", hosts, ...newer } }))
  let problem: string | null = "Something changed in the meantime."
  const chosen: unknown[] = []
  await alex.route("**/api/programs/use", (route) => {
    chosen.push(route.request().postDataJSON())
    return problem ? route.fulfill({ status: 409, json: { error: problem } }) : route.fulfill({ status: 204 })
  })
  await alex.reload()
  await expect(alex.getByText("This server came with OpenCode 2.6.7.")).toBeVisible()
  for (const [name, text] of [
    ["attic", "OpenCode 2.6.7 Up to date"],
    ["basement", "OpenCode 2.6.4 Fetching it: 40%"],
    ["cellar", "agents keep the one that they have. The check failed at this step: answer a prompt."],
    ["den", "OpenCode 2.6.7 Some agents are still at work. They change once they are done."],
    ["entrance", "It didn't work with the files of some agents. They keep the one that they have. The check took too long."],
    ["garage", "Offline. It goes on once the host is back."],
    ["hall", "OpenCode 2.6.4 Changes to OpenCode 2.6.4. Some agents are still at work."],
    ["kitchen", "Waits, and tries again by itself. There is too little space on the disk."],
    ["office", "Ready."],
    ["old-laptop", "Unknown Update the worker on this host once."],
    ["safe", "Update it by hand, together with its worker."],
    ["shed", "The host hasn't said yet."],
    ["studio", "without SWARM_ONLY_OWN_AGENT=1 to allow them again. The check failed at this step: go on with an older session."],
    ["tower", `agents don't run it yet. Some agents can't start here at all. Their conversations are still there. ${neither}`],
    ["workshop", `OpenCode 2.6.7 Some agents can't start here at all. Their conversations are still there. ${neither}`],
  ] as const)
    await expect(alex.getByRole("row", { name: new RegExp(`^${name} .*${text.replaceAll(".", "\\.")}`) })).toBeVisible()
  await alex.screenshot({ path: "test-results/opencode-on-hosts.png", fullPage: true })
  const size = alex.viewportSize()
  await alex.setViewportSize({ width: 375, height: 700 })
  await expect(alex.getByRole("button", { name: "Go back to 2.6.4 on den and entrance" })).toBeVisible()
  await alex.waitForTimeout(300)
  expect(await alex.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await expect(alex.getByRole("row", { name: /^cellar OpenCode 2\.6\.4 It didn't work/ })).toBeVisible()
  const why = await alex.getByText("The check failed at this step: answer a prompt.").boundingBox()
  expect(why && why.x + why.width).toBeLessThanOrEqual(375)
  await alex.screenshot({ path: "test-results/opencode-on-hosts-phone.png", fullPage: true })
  if (size) await alex.setViewportSize(size)

  const others: string[] = []
  await alex.route("**/api/hosts/*/program/retry", (route) => {
    others.push(new URL(route.request().url()).pathname)
    return route.fulfill({ status: 204 })
  })
  await alex.route("**/api/programs/back", (route) => {
    others.push(JSON.stringify(route.request().postDataJSON()))
    return route.fulfill({ status: 204 })
  })
  await expect(alex.getByRole("button", { name: "Try again" })).toHaveCount(4)
  await press(alex, "Try again on cellar")
  await expect.poll(() => others).toEqual(["/api/hosts/cellar/program/retry"])
  await press(alex, "Go back to 2.6.4 on den and entrance")
  await expect(dialog(alex).getByText("All conversations stay, also those from after the update.")).toContainText("This is for: den, entrance.")
  await alex.screenshot({ path: "test-results/go-back.png", animations: "disabled" })
  await choose(dialog(alex), "Go back")
  await expect.poll(() => others.slice(1)).toEqual([JSON.stringify({ mark: "as shown" })])
  await alex.unroute("**/api/hosts/*/program/retry")
  await alex.unroute("**/api/programs/back")

  // For all of them, and only after a question. It sends what the page showed.
  await press(alex, "Update all hosts")
  await expect(dialog(alex).getByText("Agents finish what they do first")).toBeVisible()
  await expect(dialog(alex).getByText("You can't go back")).toHaveCount(0)
  await alex.screenshot({ path: "test-results/update-all-hosts.png", animations: "disabled" })
  await choose(dialog(alex), "Update all hosts")
  await expect(alex.getByRole("alert").filter({ hasText: "Something changed in the meantime." }).first()).toBeVisible()
  problem = null
  // A version that can't go back says so before.
  ways = []
  await alex.reload()
  await press(alex, "Update all hosts")
  await expect(dialog(alex).getByText("You can't go back afterward on: basement, cellar,")).toBeVisible()
  for (const one of hosts) if (one.state !== "refuses") one.chosen = true
  await choose(dialog(alex), "Update all hosts")
  await expect(alex.getByRole("button", { name: "Update all hosts" })).toHaveCount(0)
  expect(chosen).toEqual([{ program: "ab12", mark: "as shown" }, { program: "ab12", mark: "as shown" }])
  await alex.unroute("**/api/programs/use")
  await alex.unroute("**/api/programs")

  // A newer version of the swarm often has the same OpenCode. Then the version says nothing.
  const same = { openCode: "2.6.7", goesBackTo: "2.6.7" }
  const alike = [
    host("attic", "ready", { openCode: "2.6.7" }),
    host("den", "current", { ...same, chosen: true }),
    host("hall", "ready", { openCode: "2.6.7", change: { state: "changing", percent: 0, problem: "" } }),
  ]
  await alex.route("**/api/programs", (route) => route.fulfill({ json: { openCode: "2.6.7", program: "ab12", goesBackTo: ["2.6.4"], mark: "as shown", hosts: alike, ...newer } }))
  await alex.reload()
  const row = (name: string) => alex.getByRole("row", { name: new RegExp(`^${name} `) })
  await expect(row("attic")).toContainText("This server has another agent program with the same OpenCode.")
  await expect(row("hall")).toContainText("Changes to the agent program from before, with the same OpenCode.")
  await press(alex, "Update all hosts")
  await expect(dialog(alex).getByText("Use this server's agent program on all hosts?")).toBeVisible()
  await expect(dialog(alex).getByText("OpenCode stays at 2.6.7.")).toBeVisible()
  await expect(dialog(alex).getByText("You can't go back")).toHaveCount(0)
  await alex.screenshot({ path: "test-results/same-opencode.png", animations: "disabled" })
  await choose(dialog(alex), "Cancel")
  await press(alex, "Go back to the agent program from before")
  await expect(dialog(alex).getByText("OpenCode stays at 2.6.7. All conversations stay")).toBeVisible()
  await choose(dialog(alex), "Cancel")
  // Some have another version.
  alike.push(host("office", "ready", { goesBackTo: "2.6.3" }))
  await alex.reload()
  await expect(alex.getByRole("button", { name: "Go back to the versions from before" })).toBeVisible()
  await press(alex, "Update all hosts")
  await expect(dialog(alex).getByText("Use OpenCode 2.6.7 on all hosts?")).toBeVisible()
  await expect(dialog(alex).getByText("On attic, hall: OpenCode stays at 2.6.7.")).toBeVisible()
  await choose(dialog(alex), "Cancel")
  await alex.unroute("**/api/programs")
})

test("Alex invites Riley and gives a group access", async () => {
  await go(alex, "People")
  await press(alex, "Add person")
  await fill(alex, "Username", "riley", "Add person")
  await heading(alex, "riley")
  await press(alex, "Create a link")
  const link = await dialog(alex).locator("pre").innerText()
  await dialog(alex).getByRole("button", { name: "Done" }).click()

  await riley.goto(link)
  await expect(riley.getByText("You'll sign in as riley.")).toBeVisible()
  await choosePassword(riley, "Save and sign in")
  await expect(riley.getByText("Ask an administrator to add you to one.")).toBeVisible()
  await expect(riley.getByRole("navigation").getByRole("link")).toHaveText(["Machines", "Sessions", "Usage"])

  await go(alex, "People")
  await press(alex, "Add group")
  await fill(alex, "Name", "Family", "Add group")
  await heading(alex, "Family")
  await alex.getByRole("combobox", { name: "Person" }).click()
  await alex.getByRole("option", { name: "riley" }).click()
  await press(alex, "Add to group")
  await expect(alex.getByRole("button", { name: "Remove riley" })).toBeVisible()

  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "Home server" }).click()
  await alex.getByRole("link", { name: "Linux containers" }).click()
  await alex.getByRole("combobox", { name: "Person or group" }).click()
  await alex.getByRole("option", { name: "Family" }).click()
  await press(alex, "Give access")
  await expect(alex.getByRole("button", { name: "Remove Family" })).toBeVisible()

  // Riley's open page finds out by itself, and only about this machine.
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await heading(riley, "Linux containers")
  await riley.goto(new URL(alex.url()).pathname)
  await heading(riley, "Page not found")
})

test("Alex learns what a host needs for virtual machines", async () => {
  // Stands in for QEMU on the host, which only works on Linux.
  const qemu = { name: "qemu", label: "QEMU", systems: ["linux"], problem: "Run this there: prepare-image", warning: "", deviceProblem: "", images: [] as string[], containers: false, leastMemoryMb: 128 }
  const isMachine = (url: URL) => /^\/api\/hosts\/.*machines\//.test(url.pathname)
  await alex.route(isMachine, async (route) => {
    const response = await route.fetch()
    const machine = await response.json()
    if (machine.host) machine.host.backends = [...machine.host.backends.filter(({ name }: { name: string }) => name !== "qemu"), qemu]
    await route.fulfill({ response, json: machine })
  })
  const choose = async () => {
    await alex.reload()
    await press(alex, "Set up sandboxes")
    await dialog(alex).getByRole("combobox", { name: "Made with" }).click()
    await alex.getByRole("option", { name: "QEMU" }).click()
  }
  const save = dialog(alex).getByRole("button", { name: "Save" })
  await choose()
  await expect(dialog(alex).getByText(qemu.problem)).toBeVisible()
  await expect(save).toBeDisabled()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/virtual-machines-missing.png" })

  Object.assign(qemu, { problem: "", images: ["alpine", "tools"] })
  await choose()
  await expect(save).toBeEnabled()
  await expect(dialog(alex).getByText("At least 128 MB")).toBeVisible()
  await expect(dialog(alex).getByText("QEMU makes virtual machines")).toBeVisible()
  await dialog(alex).getByRole("combobox", { name: "Image" }).click()
  await alex.getByRole("option", { name: "tools" }).click()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/virtual-machines.png" })

  // It says what the host can't prevent, but Alex decides.
  qemu.warning = "A virtual machine that breaks out could read files."
  await choose()
  await expect(dialog(alex).getByText(qemu.warning)).toBeVisible()
  await expect(save).toBeEnabled()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/virtual-machines-warning.png" })

  // Something is wrong with sandboxes that run there, which can go on with the proxy.
  Object.assign(qemu, { warning: "", deviceProblem: "Programs only have the proxy. Restart those sandboxes." })
  await choose()
  await expect(dialog(alex).getByText(qemu.deviceProblem)).toBeVisible()
  await expect(save).toBeEnabled()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/no-network-device.png" })
  // The page asks again all the time, and `unroute` would let the test fail over a question that is still open.
  await alex.unrouteAll({ behavior: "ignoreErrors" })
  await alex.reload()
})

test("Alex reads what sandboxes directly on a host mean before turning them on", async () => {
  // Stands in for the program on the host that makes the accounts. The server has its own tests.
  const accounts = { name: "accounts", label: "Directly on the host", systems: ["linux"], problem: "This computer has no systemd.", agentsProblem: null as string | null, warning: "", deviceProblem: "", images: [], containers: false, leastMemoryMb: 64, networks: ["normal"], normalNetworkProblem: "", normalNetworkWarning: "", proxyOnlyImages: [], most: { sandboxes: 20, cpuMillis: 2000, memoryMb: 4096 } }
  const host = { direct: false, besideServer: false }
  let dockerWorks = true
  const said: unknown[] = []
  const change = ({ backends, ...rest }: { backends: { name: string }[] }) =>
    ({ ...rest, ...host, backends: [...backends.filter(({ name }) => name !== "accounts").map((one) => (dockerWorks ? one : { ...one, problem: "Docker doesn't answer." })), accounts] })
  const machinePage = new URL(alex.url()).pathname
  const hostPage = machinePage.replace(/\/machines\/.*/, "")
  const isHost = (url: URL) => url.pathname.startsWith(`/api${hostPage}`)
  await alex.route(isHost, async (route) => {
    const { pathname } = new URL(route.request().url())
    if (pathname.endsWith("/direct")) {
      const data = route.request().postDataJSON() as { server: string } | null
      said.push(data?.server ?? "off")
      host.direct = Boolean(data)
      return route.fulfill({ status: 204 })
    }
    if (pathname !== `/api${hostPage}` && !pathname.includes("/machines/")) return route.continue()
    const response = await route.fetch()
    const json = await response.json()
    await route.fulfill({ response, json: json.host ? { ...json, host: change(json.host) } : json.backends ? change(json) : json })
  })
  const section = alex.getByRole("region", { name: "Sandboxes directly on this host" })
  const turnOn = section.getByRole("button", { name: "Turn on" })
  const picture = async (name: string) => {
    await alex.waitForTimeout(400)
    if (!(await dialog(alex).count())) await section.scrollIntoViewIfNeeded()
    await alex.screenshot({ path: `test-results/direct-${name}.png` })
  }

  await alex.goto(hostPage)
  await expect(section.getByText(accounts.problem)).toBeVisible()
  await expect(turnOn).toBeDisabled()
  await picture("not-possible")

  // The machine's settings lead there, and can't go around it.
  accounts.problem = ""
  await alex.goto(machinePage)
  await press(alex, "Set up sandboxes")
  await expect(dialog(alex).getByRole("combobox", { name: "Made with" })).not.toHaveValue("Directly on the host")
  await dialog(alex).getByRole("combobox", { name: "Made with" }).click()
  await alex.getByRole("option", { name: "Directly on the host" }).click()
  await expect(dialog(alex).getByText("These are off on this host")).toBeVisible()
  await expect(dialog(alex).getByRole("button", { name: "Save" })).toBeDisabled()
  await picture("machine-off")
  await alex.goto(hostPage)

  // A Mac can't delete accounts, and somebody has to know that first.
  const left = dialog(alex).getByText("So something could still get from one project of a person into another one of theirs.")
  const containers = dialog(alex).getByText("every container here that has a network, also ports that it doesn't publish.")
  accounts.systems = ["macos"]
  // Only once it is set up there, somebody can add a machine with macOS.
  const system = dialog(alex).getByRole("combobox", { name: "System" })
  accounts.problem = "This Mac doesn't have the program yet that makes accounts for sandboxes."
  await alex.reload()
  await press(alex, "Add machine")
  await system.click()
  await expect(alex.getByRole("option", { name: "Linux" })).toBeVisible()
  await expect(alex.getByRole("option", { name: "macOS" })).toHaveCount(0)
  accounts.problem = ""
  await alex.reload()
  await press(alex, "Add machine")
  await system.click()
  await expect(alex.getByRole("option", { name: "macOS" })).toBeVisible()
  await alex.reload()
  await turnOn.click()
  await expect(dialog(alex).getByText("All sandboxes share this computer's macOS.")).toBeVisible()
  await expect(left).toBeVisible()
  await expect(dialog(alex).getByText("macOS can't limit how much memory or processor time a sandbox uses.")).toBeVisible()
  await expect(dialog(alex).getByText("They reach every folder here that is open to everybody, such as /Users/Shared")).toBeVisible()
  await expect(dialog(alex).getByText("builds in several at once slow down the whole Mac.")).toBeVisible()
  await expect(containers).toHaveCount(0)
  await picture("mac")
  await choose(dialog(alex), "Cancel")
  accounts.systems = ["linux"]
  await alex.reload()

  // On another computer than the server, one question is enough.
  await turnOn.click()
  await expect(dialog(alex).getByText("All sandboxes share this computer's Linux.")).toBeVisible()
  await expect(left).toHaveCount(0)
  const next = dialog(alex).getByRole("button", { name: /^(Turn on|Continue)$/ })
  await expect(next).toBeDisabled()
  await expect(dialog(alex).getByText("Every program on this computer can connect to what an agent starts on localhost.")).toBeVisible()
  await expect(containers).toBeVisible()
  await picture("first-question")
  await dialog(alex).getByRole("radio", { name: "No, on another computer" }).check()
  await next.click()
  await expect(dialog(alex)).toHaveCount(0)
  await expect(section.getByText("On", { exact: true })).toBeVisible()
  await expect(section.getByText("allow 20 sandboxes. All that run can use 2 cores and 4 GB of memory together.")).toBeVisible()
  await picture("on")

  // A Mac tells before it runs out of accounts.
  accounts.warning = "3 of the 20 accounts that this Mac's settings allow are used up, and nobody can use them again. 12 more can be made."
  accounts.systems = ["macos"]
  await alex.reload()
  await expect(section.getByText(accounts.warning)).toBeVisible()
  await expect(section.getByText("4 GB of memory together, but macOS doesn't enforce that.")).toBeVisible()
  await picture("used-up")
  accounts.warning = ""

  // A Mac may only be able to run one of both. Nobody misses agents there while Docker runs them.
  accounts.agentsProblem = "Agents can't run directly on a Mac yet."
  await alex.reload()
  await expect(section.getByText("Its machines can be set up to use them.")).toBeVisible()
  await expect(section.getByText(accounts.agentsProblem)).toHaveCount(0)
  await picture("agents-in-docker")
  dockerWorks = false
  await alex.reload()
  await expect(section.getByText("This host can't run agents like that now")).toBeVisible()
  await expect(section.getByText(accounts.agentsProblem)).toBeVisible()
  await expect(section.getByText("Its machines can be set up to use them.")).toBeVisible()
  await picture("only-sandboxes")
  accounts.agentsProblem = ""
  accounts.problem = "Sandboxes can't run directly on a Mac yet."
  host.direct = false
  await alex.reload()
  await expect(section.getByText("This host can't run sandboxes like that now")).toBeVisible()
  await expect(section.getByText(accounts.problem)).toBeVisible()
  await expect(turnOn).toBeEnabled()
  await picture("only-agents")
  accounts.agentsProblem = "Agents can't run directly on a Mac yet."
  await alex.reload()
  await expect(section.getByText("This host can't run them now")).toBeVisible()
  await expect(turnOn).toBeDisabled()
  accounts.agentsProblem = null
  dockerWorks = true
  accounts.problem = ""
  host.direct = true
  accounts.systems = ["linux"]
  await alex.reload()

  await section.getByRole("button", { name: "Turn off" }).click()
  await picture("turn-off")
  await dialog(alex).getByRole("button", { name: "Turn off" }).click()
  await expect(section.getByText("Off", { exact: true })).toBeVisible()

  // Whoever isn't sure has to accept the rest too.
  await turnOn.click()
  await dialog(alex).getByRole("radio", { name: "Yes, or I'm not sure" }).check()
  await next.click()
  await expect(dialog(alex).getByText("The swarm's server may run on this computer")).toBeVisible()
  const anyway = dialog(alex).getByRole("button", { name: "Turn on anyway" })
  await expect(anyway).toBeDisabled()
  await picture("second-question")
  await alex.keyboard.press("Escape")
  await expect(dialog(alex)).toHaveCount(0)
  expect(said).toEqual(["elsewhere", "off"])

  // If the server knows, nobody can say something else.
  host.besideServer = true
  await alex.reload()
  await turnOn.click()
  await expect(dialog(alex).getByRole("radio")).toHaveCount(0)
  await picture("server-is-here")
  await next.click()
  await dialog(alex).getByRole("checkbox").check()
  await anyway.click()
  await expect(section.getByText("On", { exact: true })).toBeVisible()
  expect(said).toEqual(["elsewhere", "off", "here"])

  await alex.goto(machinePage)
  await press(alex, "Set up sandboxes")
  await dialog(alex).getByRole("combobox", { name: "Made with" }).click()
  await alex.getByRole("option", { name: "Directly on the host" }).click()
  await expect(dialog(alex).getByRole("button", { name: "Save" })).toBeEnabled()
  await expect(dialog(alex).getByLabel("Image")).toHaveCount(0)
  await picture("machine")
  await alex.unrouteAll({ behavior: "ignoreErrors" })
  await alex.reload()
})

test("Riley uses a sandbox", async () => {
  // Riley can't do anything about it, and hears who can.
  await riley.goto("/")
  const unfinished = riley.getByRole("row", { name: /Linux containers/ })
  await expect(unfinished).toContainText("Can't be set up now")
  await expect(unfinished).toContainText("An administrator has to set up this machine first. How it runs sandboxes isn't chosen yet.")
  await riley.screenshot({ path: "test-results/machines-not-set-up.png" })
  // Nobody can sign in to a plan before that, and the page says why.
  await riley.goto("/ai/claude")
  await expect(riley.getByText("An administrator has to set up this machine first.")).toBeVisible()
  await expect(riley.getByRole("status", { name: "You can't sign in on Linux containers now" })).toBeVisible()
  await expect(riley.getByRole("button", { name: "Continue" })).toBeDisabled()
  await riley.screenshot({ path: "test-results/claude-sign-in-not-set-up.png" })

  // What a new machine needs is at the top until it is there.
  const sections = alex.getByRole("main").getByRole("region")
  await expect(sections.first()).toHaveAccessibleName("Settings")
  await alex.screenshot({ path: "test-results/machine-new.png" })
  await press(alex, "Set up sandboxes")
  // The standard setup is filled in, and has everything that agents need.
  await expect(dialog(alex).getByLabel("Image")).toHaveValue("debian:13")
  const script = dialog(alex).getByRole("textbox", { name: "Script" })
  await expect(script).toHaveValue(/apt-get install/)
  await expect(dialog(alex).getByText("so leave out passwords and keys")).toBeVisible()
  await expect(dialog(alex).getByText("The script can reach the whole internet")).toBeVisible()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/machine-setup.png", fullPage: true })
  await expect(dialog(alex).getByRole("button", { name: "Use the standard setup" })).toHaveCount(0)
  await script.fill("")
  await dialog(alex).getByRole("button", { name: "Use the standard setup" }).click()
  await expect(script).toHaveValue(/apt-get install/)
  await script.fill("")
  await fill(alex, "Image", "alpine:3.20", "Save")
  await expect(alex.getByText("Docker, alpine:3.20.")).toBeVisible()
  await expect(sections.first()).toHaveAccessibleName("Settings")
  await expect(alex.getByText("Nothing can run here until you choose how sandboxes connect.")).toBeVisible()
  await press(alex, "Choose network")
  await expect(dialog(alex).getByRole("button", { name: "Save" })).toBeDisabled()
  await dialog(alex).getByRole("radio", { name: "Through the proxy" }).check()
  await dialog(alex).getByRole("button", { name: "Save" }).click()
  await expect(alex.getByText(/^Through the proxy\. Sandboxes can only connect to \d+ approved destinations\.$/)).toBeVisible()
  await expect(sections.first()).not.toHaveAccessibleName("Settings")
  await expect(sections.last()).toHaveAccessibleName("Settings")
  const settings = `/api${new URL(alex.url()).pathname}`
  const headers = { "sec-fetch-site": "same-origin" }
  expect((await alex.request.patch(settings, { data: { shares: swarm.shares }, headers })).ok()).toBe(true)

  await riley.goto("/")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await press(riley, "Create sandbox")
  await fill(riley, "Name", "Tests", "Create sandbox")
  await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })
  await press(riley, "Stop Tests")
  await expect(riley.getByText("Stopped", { exact: true })).toBeVisible({ timeout: 15_000 })
  await press(riley, "Start Tests")
  await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 15_000 })
  const sandbox = riley.getByRole("row", { name: /Tests/ })
  await expect(sandbox.getByRole("progressbar", { name: "Memory" })).toHaveCount(1, { timeout: 20_000 })
  await expect(sandbox.getByText(/^\d+ MB$/)).toBeVisible({ timeout: 20_000 })
  await riley.screenshot({ path: "test-results/sandboxes.png" })
  const resources = alex.getByRole("region", { name: "Resources" })
  await expect(resources.getByText("1 of 1 running")).toBeVisible()
  await expect(resources.getByText(/^\d+ MB of \d+ GB/)).toBeVisible()
  await alex.screenshot({ path: "test-results/machine.png" })
  await alex.getByRole("link", { name: "Home server" }).click()
  await expect(alex.getByRole("row", { name: /Linux containers.*1 of 1 running/ })).toBeVisible()
  const agents = alex.getByRole("region", { name: "Agents", exact: true })
  await expect(agents.getByText("rough guide, that is enough for 6 sessions")).toBeVisible()
  await press(alex, "Change size")
  await dialog(alex).getByLabel("Memory").fill("2")
  await expect(dialog(alex).getByText("rough guide, that is enough for 14 sessions")).toBeVisible()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/agent-size.png" })
  await fill(alex, "CPU", "2", "Save")
  await expect(dialog(alex)).toHaveCount(0)
  await expect(agents.getByText("rough guide, that is enough for 14 sessions")).toBeVisible()
  await expect(dialog(alex)).toHaveCount(0)
  await alex.evaluate(() => window.scrollTo(0, 0))
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/host.png", fullPage: true })
  // Agents count for the host, but not for a machine.
  await press(alex, "Change limits")
  await expect(dialog(alex).getByText("for all sandboxes and agents on this host together")).toBeVisible()
  await dialog(alex).getByLabel("Memory").fill("0")
  await expect(dialog(alex).getByRole("status")).toContainText("No sandbox and no agent can start here.")
  await alex.keyboard.press("Escape")
  await expect(dialog(alex)).toHaveCount(0)
  await alex.getByRole("link", { name: "Linux containers" }).click()

  await press(alex, "Change limits")
  await fill(alex, "Running sandboxes", "1", "Save")
  const limits = alex.getByRole("region", { name: "Limits" })
  await expect(limits.getByText("1 of 1, 0 free")).toBeVisible()
  // Both sections say why.
  for (const name of ["Your sandbox", "Other sandboxes"]) {
    const section = riley.getByRole("region", { name })
    await expect(section.getByText("This machine has reached its running sandbox limit.")).toBeVisible({ timeout: 10_000 })
  }
  // They can still have one, but not start it.
  await expect(riley.getByRole("button", { name: "Set up Linux containers" })).toBeEnabled()
  await press(riley, "Create sandbox")
  await fill(riley, "Name", "Later", "Create sandbox")
  await expect(riley.getByRole("row", { name: /Later/ }).getByText("Stopped", { exact: true })).toBeVisible()
  await expect(riley.getByRole("button", { name: "Start Later" })).toBeDisabled()
  await riley.screenshot({ path: "test-results/full.png" })
  await press(riley, "Delete Later")
  await choose(dialog(riley), "Delete")
  await expect(riley.getByRole("row", { name: /Later/ })).toHaveCount(0, { timeout: 15_000 })
  await press(alex, "Change limits")
  await expect(dialog(alex).getByText("for all sandboxes on this machine together, not for each one. An empty field means no limit.")).toBeVisible()
  // Before Alex saves it.
  const zero = dialog(alex).getByRole("status")
  await expect(zero).toHaveCount(0)
  await dialog(alex).getByLabel("CPU").fill("0")
  await expect(zero).toContainText("No sandbox can start here.")
  await dialog(alex).getByLabel("Storage").fill("0")
  await expect(zero).toContainText("Nobody can make a new sandbox here.")
  await dialog(alex).getByLabel("Each person's running ones").fill("0")
  await dialog(alex).getByLabel("CPU").fill("8")
  await expect(zero).toContainText("Only people with an exception can start a sandbox here.")
  await dialog(alex).getByLabel("Each person's running ones").fill(String(swarm.shares.personRunning))
  await dialog(alex).getByLabel("CPU").fill("8")
  await expect(dialog(alex).getByLabel("CPU")).toHaveValue("8 cores")
  await dialog(alex).getByLabel("Memory").fill("16")
  await dialog(alex).getByLabel("Storage").fill("50")
  await expect(zero).toHaveCount(0)
  await fill(alex, "Running sandboxes", "3", "Save")
  await expect(limits.getByText("4 GB of 16 GB, 12 GB free")).toBeVisible()
  await expect(limits.getByText(/ of 8 cores, .* free/)).toBeVisible()
  await expect(riley.getByText("2 more sandboxes")).toBeVisible({ timeout: 10_000 })
  await alex.evaluate(() => window.scrollTo(0, 0))
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/limits.png", fullPage: true })

  // Alex shares it out, and gives Riley something else than the others.
  await press(alex, "Change limits")
  await fill(alex, "All sandboxes", "2", "Save")
  await expect(dialog(alex).getByRole("alert")).toContainText("can't run more sandboxes than may exist")
  await dialog(alex).getByLabel("Agents at work in one sandbox").fill("4")
  await fill(alex, "All sandboxes", "50", "Save")
  await expect(limits.getByText("1 of 50, 49 free")).toBeVisible()
  await expect(limits.getByText("4 at once")).toBeVisible()
  const all = alex.getByRole("region", { name: "Shares" })
  await expect(all.getByText("This machine is overbooked.")).toBeVisible()
  await press(alex, "Change the share of riley")
  await dialog(alex).getByLabel("Their running ones").fill("9")
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/share.png" })
  await fill(alex, "Their sandboxes", "8", "Save")
  await expect(dialog(alex).getByRole("alert")).toContainText("can't run more sandboxes than they may have")
  await fill(alex, "Their sandboxes", "20", "Save")
  const theirs = all.getByRole("row", { name: /riley/ })
  await expect(theirs).toContainText("Exception")
  await expect(theirs).toContainText("1 of 20")
  await expect(dialog(alex)).toHaveCount(0)
  await alex.evaluate(() => window.scrollTo(0, 0))
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/shares.png", fullPage: true })
  // Riley sees their own, and nothing about the others.
  await expect(riley.getByText("1 of 20 sandboxes, 1 of 9 running")).toBeVisible({ timeout: 10_000 })
  await expect(riley.getByText("Exception")).toBeVisible()
  await expect(riley.getByText("overbooked")).toHaveCount(0)
  await riley.screenshot({ path: "test-results/own-share.png" })
  await go(alex, "People")
  await alex.getByRole("link", { name: "riley" }).click()
  await expect(alex.getByRole("region", { name: "Shares of machines" }).getByRole("row", { name: /Linux containers/ })).toContainText("1 of 20")
  await alex.screenshot({ path: "test-results/shares-of-person.png", fullPage: true })
  await alex.getByRole("region", { name: "Shares of machines" }).getByRole("link", { name: "Linux containers" }).click()
  await press(alex, "Change the share of riley")
  await choose(dialog(alex), "Same as everyone")
  await expect(theirs).toContainText("1 of 100")
  await press(alex, "Change limits")
  await fill(alex, "All sandboxes", "", "Save")
  await expect(all.getByText("overbooked")).toHaveCount(0)

  await riley.getByRole("link", { name: "Tests" }).click()
  await heading(riley, "Tests")
  const run = async (command: string) => {
    await riley.getByRole("textbox", { name: "Command" }).fill(command)
    await riley.getByRole("textbox", { name: "Command" }).press("Enter")
    return riley.getByRole("article", { name: command })
  }
  const slow = await run("echo first; sleep 2; echo wrong >&2; exit 3")
  await expect(slow.getByText("first", { exact: true })).toBeVisible()
  await expect(slow.getByLabel("Running")).toBeVisible()
  const endless = await run("yes hello")
  await expect(endless.getByText("Earlier output isn't shown.")).toHaveCount(1, { timeout: 15_000 })
  // Neither the page nor other commands wait for it.
  await expect((await run("uname")).getByText("Linux")).toBeVisible()
  await expect(slow.getByText("Exit code 3")).toBeVisible()
  await expect(slow.getByText("wrong", { exact: true })).toBeVisible()
  await riley.screenshot({ path: "test-results/commands.png", fullPage: true })
  await endless.getByRole("button", { name: "Cancel" }).click()
  await expect(endless.getByText("Canceled")).toBeVisible()
  await expect(async () => {
    await expect((await run("pgrep -x yes || echo all quiet")).first().getByText("all quiet", { exact: true })).toBeVisible({ timeout: 1000 })
  }).toPass({ timeout: 10_000 })
  // What waits for connections there, until it ends.
  const ports = riley.getByRole("region", { name: "Ports" })
  await expect(ports.getByText("No program waits for connections right now.")).toBeVisible()
  const listens = await run("exec nc -lk -p 3000 -e true")
  await expect(ports.getByRole("row", { name: "3000 nc -lk -p 3000 -e true" })).toBeVisible({ timeout: 15_000 })
  await riley.screenshot({ path: "test-results/ports.png", fullPage: true })
  await listens.getByRole("button", { name: "Cancel" }).click()
  await expect(ports.getByRole("row", { name: "3000" })).toHaveCount(0, { timeout: 15_000 })
  await run("exec nc -lk -p 5173 -e true")
  // Alex decides where Riley's sandbox may connect.
  await press(alex, "Change network")
  await expect(dialog(alex).getByRole("textbox", { name: "Approved destinations" })).toHaveValue(/github\.com/)
  await alex.waitForTimeout(400) // The dialog fades in.
  await alex.screenshot({ path: "test-results/network-proxy.png" })
  await fill(alex, "Approved destinations", "not a site!", "Save", "textbox")
  await expect(dialog(alex).getByRole("alert")).toContainText("isn't a destination")
  await fill(alex, "Approved destinations", "example.com\n*.example.org", "Save", "textbox")
  await expect(alex.getByText("only connect to 2 approved destinations")).toBeVisible()
  await run("wget -O /dev/null http://blocked.test/")
  const blocked = riley.getByRole("region", { name: "Blocked connections" })
  await expect(blocked.getByRole("cell", { name: "blocked.test" })).toBeVisible({ timeout: 15_000 })
  await expect(riley.getByText("Through the proxy, only to approved destinations")).toBeVisible()
  await riley.getByRole("button", { name: "Show", exact: true }).click()
  await expect(riley.getByText("*.example.org")).toBeVisible()
  await riley.screenshot({ path: "test-results/blocked.png", fullPage: true })
  await riley.keyboard.press("Escape")
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.screenshot({ path: "test-results/commands-phone.png", fullPage: true })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.setViewportSize({ width: 1280, height: 720 })
  await riley.getByRole("link", { name: "Linux containers" }).click()

  // Riley's access ends, and comes back.
  await press(alex, "Remove Family")
  await expect(riley.getByText("Page not found")).toBeVisible({ timeout: 10_000 })
  await go(riley, "Machines")
  const left = riley.getByRole("region", { name: "Sandboxes you can't use now" })
  await expect(left.getByText("because you lost access")).toBeVisible({ timeout: 10_000 })
  await expect(left.getByText("Stopped", { exact: true })).toBeVisible({ timeout: 10_000 })
  await riley.screenshot({ path: "test-results/lost-access.png" })
  await alex.getByRole("combobox", { name: "Person or group" }).click()
  await alex.getByRole("option", { name: "Family" }).click()
  await press(alex, "Give access")
  await expect(left).toBeHidden({ timeout: 10_000 })
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await expect(riley.getByText("because you lost access")).toBeVisible()
  await riley.screenshot({ path: "test-results/stopped.png" })

  await press(riley, "Delete Tests")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await expect(riley.getByText("No other sandboxes.")).toBeVisible({ timeout: 15_000 })
})

test("Alex opens a machine's network and closes it again", async () => {
  // Whether agents are root by itself depends on the Docker here, so Alex chooses it.
  const packages = alex.getByRole("combobox", { name: "System packages" })
  const choose = async (name: string) => {
    await packages.click()
    await alex.getByRole("option", { name, exact: true }).click()
  }
  await expect(packages).toHaveValue("Automatic")
  const isWarned = await alex.getByText("To let agents be root anyway, choose On.").isVisible()
  await choose("On")
  if (isWarned) {
    await expect(dialog(alex).getByText("which has known security holes")).toBeVisible()
    await alex.waitForTimeout(400)
    await alex.screenshot({ path: "test-results/packages-anyway.png" })
    await dialog(alex).getByRole("button", { name: "Turn on anyway" }).click()
  }
  await expect(packages).toHaveValue("On")

  await riley.goto("/")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await press(riley, "Create sandbox")
  await fill(riley, "Name", "Network", "Create sandbox")
  await riley.getByRole("link", { name: "Network", exact: true }).click()
  await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })
  const about = (text: string | RegExp) => alex.getByRole("region", { name: "Settings" }).getByText(text)

  await press(alex, "Change network")
  await dialog(alex).getByRole("radio", { name: "Normal network" }).check()
  // Before anyone saves it.
  await expect(dialog(alex).getByText("Choose this only for people and projects you trust.")).toBeVisible()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/network-normal.png" })
  await dialog(alex).getByRole("button", { name: "Save" }).click()
  await expect(about(/^Normal network\. .* containers and virtual machines are kept apart from each other\.$/)).toBeVisible()

  await expect(riley.getByText("Still through the proxy. Stop and start it to use the normal network.")).toBeVisible({ timeout: 10_000 })
  await riley.screenshot({ path: "test-results/network-waits.png" })
  await press(riley, "Stop Network")
  await press(riley, "Start Network")
  await expect(riley.getByRole("cell", { name: "Normal network" })).toBeVisible({ timeout: 30_000 })
  // The host first checks its network, for which it takes up to a minute.
  await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 90_000 })

  await press(alex, "Change network")
  await dialog(alex).getByRole("radio", { name: "Through the proxy" }).check()
  await expect(dialog(alex).getByText("Running sandboxes restart now, which ends what runs in them. Their files stay.")).toBeVisible()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/network-close.png" })
  await dialog(alex).getByRole("button", { name: "Save" }).click()
  await expect(about(/^Through the proxy\./)).toBeVisible({ timeout: 30_000 })
  await expect(about(/still has the normal network/)).toBeHidden()
  await expect(riley.getByText("Through the proxy, only to approved destinations")).toBeVisible({ timeout: 30_000 })
  await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 15_000 })

  // Agents can install system packages, until Alex turns that off. Riley's sandbox stays as it is.
  await expect(riley.getByText("Agents can install them. They stay until you reset it.")).toBeVisible()
  await expect(about(/^Agents are root in their containers, .* For people who don't trust each other, use virtual machines\.$/)).toBeVisible()
  await choose("Off")
  await expect(about(/^Agents aren't root in their containers\. They only have the system packages that the image has\.$/)).toBeVisible()
  await expect(about(/^Agents are still root in \d+ sandbox(es)?, until/)).toBeVisible()
  await expect(packages).toHaveValue("Off")
  await alex.screenshot({ path: "test-results/packages-off.png", fullPage: true })
  await choose("On")
  if (isWarned) await dialog(alex).getByRole("button", { name: "Turn on anyway" }).click()
  await expect(about(/^Agents are still root/)).toBeHidden()

  // While a host is offline, the page doesn't claim what it can't know.
  const isMachine = (url: URL) => /^\/api\/hosts\/.*machines\//.test(url.pathname)
  let change = {}
  let networks: object = { stillNormal: 2 }
  await alex.route(isMachine, async (route) => {
    const response = await route.fetch()
    const machine = await response.json()
    if (machine.host) Object.assign(machine, { ...networks, host: { ...machine.host, ...change } })
    await route.fulfill({ response, json: machine })
  })
  await alex.reload()
  await expect(about(/^2 sandboxes still have the normal network\. .* restart the host's computer\.$/)).toBeVisible()
  await expect(about(/^Still changing to the proxy\. After that, sandboxes can only connect/)).toBeVisible()
  await expect(about(/^Through the proxy/)).toBeHidden()
  await alex.screenshot({ path: "test-results/network-closing.png", fullPage: true })
  change = { online: false, mayWorkUntil: "2026-01-02T14:32:00Z" }
  await alex.reload()
  await expect(about(/^The host is offline\. Its sandboxes should have stopped by .*, but that only shows once it is back\.$/)).toBeVisible()
  await alex.screenshot({ path: "test-results/network-offline.png", fullPage: true })
  // After a restore, until the host has said it.
  networks = { stillNormal: 0, unknownNetworks: 2 }
  await alex.reload()
  await expect(about(/^Through the proxy, but the host hasn't confirmed that\. Once it has, sandboxes can only connect/)).toBeVisible()
  await expect(about(/^The host hasn't said how 2 sandboxes connect .* That shows once it is back\.$/)).toBeVisible()
  await alex.screenshot({ path: "test-results/network-unknown.png", fullPage: true })
  // An older worker never says it.
  change = { tellsNetworks: false }
  await alex.reload()
  await expect(about(/^The worker on this host is too old to say how 2 sandboxes connect\. Update the worker to be sure\./)).toBeVisible()
  await alex.screenshot({ path: "test-results/network-old-worker.png", fullPage: true })
  await press(alex, "Change network")
  await expect(dialog(alex).getByRole("radio", { name: "Normal network" })).toBeDisabled()
  await expect(dialog(alex).getByText("This host needs an update first.")).toBeVisible()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/network-needs-update.png" })
  await alex.keyboard.press("Escape")
  await expect(dialog(alex)).toBeHidden()
  // Neither does it say that agents are root.
  networks = { notRootYet: 2 }
  change = { tellsRoot: false }
  await alex.reload()
  await expect(about(/^This host needs an update first\. .* so agents aren't root in any sandbox here yet\.$/)).toBeVisible()
  await expect(about(/^Agents aren't root in 2 sandboxes from before\./)).toBeVisible()
  await alex.screenshot({ path: "test-results/packages-old-worker.png", fullPage: true })
  // Nor if the host's Docker is too old for it, or has holes and nobody chose it anyway.
  const docker = (rootProblem: string, rootWarning: string) => ({ backends: [{ name: "docker", label: "Docker", systems: ["linux"], problem: "", warning: "", deviceProblem: "", rootProblem, rootWarning, images: [], containers: true, leastMemoryMb: 64, networks: ["proxy", "normal"], normalNetworkProblem: "", normalNetworkWarning: "", proxyOnlyImages: [] }] })
  const rootProblem = "Agents can't be root in containers on this host. Update Docker there."
  change = docker(rootProblem, "This Docker has holes.")
  await alex.reload()
  await expect(alex.getByText(rootProblem)).toBeVisible()
  await expect(about(/^Agents aren't root in their containers, because this host can't do that yet\./)).toBeVisible()
  await expect(alex.getByText("This Docker has holes.")).toBeHidden()
  await alex.screenshot({ path: "test-results/packages-old-docker.png", fullPage: true })
  networks = { root: "auto", noRootByImage: 1 }
  change = docker("", "This Docker has holes.")
  await alex.reload()
  await expect(about(/^Agents aren't root in their containers, because this host's Docker isn't safe enough for that\./)).toBeVisible()
  await expect(alex.getByText("This Docker has holes. To let agents be root anyway, choose On.")).toBeVisible()
  await expect(about(/^Agents aren't root in 1 sandbox, because the image has USER in/)).toBeVisible()
  await alex.screenshot({ path: "test-results/packages-warning.png", fullPage: true })
  change = { tellsNetworks: false }
  networks = { network: "normal", unknownNetworks: 1 }
  await alex.reload()
  await expect(about(/^Nothing runs here, because the worker on this host is too old/)).toBeVisible()
  // Containers aren't kept apart from sandboxes directly on their host.
  networks = { network: "normal" }
  change = { direct: true }
  await alex.reload()
  await expect(about(/are kept apart from each other\. Sandboxes directly on this host can connect to containers\.$/)).toBeVisible()
  await alex.unrouteAll({ behavior: "ignoreErrors" })
  await alex.reload()

  // What people read about sandboxes directly on a host.
  const isTheirs = (url: URL) => /^\/api\/(machines|sandboxes)\b/.test(url.pathname)
  await riley.route(isTheirs, async (route) => {
    const response = await route.fetch()
    const json = await response.json().catch(() => undefined)
    if (!json) return route.fulfill({ response })
    const folder = "/var/lib/swarm-sandboxes/70000/workspace"
    const direct = (one: object) => ({ ...one, direct: true, network: "normal", ...("machineNetwork" in one && { machineNetwork: "normal", workspace: folder }) })
    await route.fulfill({ response, json: Array.isArray(json) ? json.map(direct) : direct(json) })
  })
  await riley.reload()
  await expect(riley.getByText(/^Directly on the host, without a container .* have no address for them yet\.$/)).toBeVisible()
  await expect(riley.getByText("Image", { exact: true })).toHaveCount(0)
  await expect(riley.getByText("Commands start in /var/lib/swarm-sandboxes/70000/workspace.")).toBeVisible()
  await expect(riley.getByText("is being stopped")).toHaveCount(0)
  await riley.screenshot({ path: "test-results/direct-sandbox.png", fullPage: true })
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await heading(riley, "Linux containers")
  await expect(riley.getByText("Directly on the host", { exact: true })).toBeVisible()
  await expect(riley.getByText("kept apart from everyone else's work")).toHaveCount(0)
  await riley.screenshot({ path: "test-results/direct-machine-for-people.png", fullPage: true })
  await riley.goBack()
  // The page asks again all the time.
  await riley.unrouteAll({ behavior: "ignoreErrors" })
  await riley.reload()

  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Linux containers")
})

test("Alex has an image set up with a script", async () => {
  const [host] = await (await alex.request.get("/api/hosts")).json()
  const headers = { "sec-fetch-site": "same-origin" }
  const made = await alex.request.post(`/api/hosts/${host.id}/machines`, { data: { name: "With tools", system: "linux" }, headers })
  expect(made.ok()).toBe(true)
  await alex.goto(`/hosts/${host.id}`)
  await alex.getByRole("link", { name: "With tools" }).click()
  await alex.getByRole("combobox", { name: "Person or group" }).click()
  await alex.getByRole("option", { name: "Family" }).click()
  await press(alex, "Give access")
  const settings = alex.getByRole("region", { name: "Settings" })
  const change = async (script: string) => {
    await press(alex, "Set up sandboxes")
    await expect(dialog(alex)).toContainText("Existing ones keep their image and settings until someone resets them.")
    await dialog(alex).getByLabel("Image").fill("alpine:3.20")
    await fill(alex, "Script", script, "Save", "textbox")
    await expect(dialog(alex)).toHaveCount(0)
  }
  const onPhone = async (page: Page, name: string) => {
    const size = page.viewportSize()
    await page.setViewportSize({ width: 375, height: 700 })
    await page.waitForTimeout(400)
    await page.screenshot({ path: `test-results/${name}-phone.png`, fullPage: true })
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
    if (size) await page.setViewportSize(size)
  }
  // The page may take a while to ask again, so the script waits for this test. Without those files, no program knows whom to
  // trust, like in Debian's own image.
  const certificates = "/etc/ssl/cert.pem /etc/ssl/certs/ca-certificates.crt"
  await change(`echo of-the-script; until [ -e /go-on ]; do sleep 0.2; done; rm -f /go-on ${certificates}; echo made > /made`)
  await expect(settings.getByText("The host sets it up once you choose a network.")).toBeVisible()
  await press(alex, "Choose network")
  await dialog(alex).getByRole("radio", { name: "Through the proxy" }).check()
  await dialog(alex).getByRole("button", { name: "Save" }).click()
  const ready = settings.getByText(/^Ready since .*\. That took \d+ s, and it has \d+/)
  await expect(settings.getByText(/^Its script runs since .*\. That can take several minutes\. New sandboxes wait for that\.$/)).toBeVisible({ timeout: 90_000 })
  await alex.screenshot({ path: "test-results/image-running.png", fullPage: true })
  swarm.letScriptGoOn()
  await expect(ready).toBeVisible({ timeout: 90_000 })
  // Alpine has no Git, which most sessions need.
  const missing = settings.getByRole("alert").filter({ hasText: "This image has no git and no ca-certificates" })
  await expect(missing).toContainText("Sessions can't clone repositories or show changes without git.")
  await expect(missing).toContainText("Most programs can't connect to anything with HTTPS without ca-certificates. Add both in the script.")
  await alex.screenshot({ path: "test-results/image-ready.png", fullPage: true })

  // The script counts for new sandboxes, and a failed one leaves the last image that worked.
  const inside = async (name: string, state: RegExp) => {
    await riley.goto("/")
    await riley.getByRole("link", { name: "With tools" }).click()
    await press(riley, "Create sandbox")
    await fill(riley, "Name", name, "Create sandbox")
    await riley.getByRole("link", { name, exact: true }).click()
    await heading(riley, name)
    await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 60_000 })
    await expect(riley.getByText(state)).toBeVisible()
    await riley.getByRole("textbox", { name: "Command" }).fill("cat /made")
    await riley.getByRole("textbox", { name: "Command" }).press("Enter")
    await expect(riley.getByRole("article", { name: "cat /made" }).getByText("made", { exact: true })).toBeVisible()
  }
  await inside("Before", /^alpine:3\.20$/)
  // Each person only has room for one there.
  await riley.getByRole("button", { name: /^Stop/ }).click()
  await expect(riley.getByText("Stopped", { exact: true })).toBeVisible({ timeout: 30_000 })
  await change("echo of-the-script; echo 'no package <b>foo</b>' >&2; exit 4")
  const failed = settings.getByRole("alert").filter({ hasText: "The image couldn't be set up" })
  await expect(failed).toBeVisible({ timeout: 90_000 })
  await expect(failed).toContainText("New sandboxes get the last image that worked, with the tools from before your change.")
  await expect(failed.getByRole("region", { name: "The end of what the script said" })).toContainText("no package <b>foo</b>")
  await alex.screenshot({ path: "test-results/image-failed.png", fullPage: true })
  await onPhone(alex, "image-failed")
  const wide = alex.viewportSize()!
  await press(alex, "Set up sandboxes")
  await alex.setViewportSize({ width: 375, height: 700 })
  await onPhone(alex, "image-setup")
  // A dialog lies above the page, so it doesn't make that one wider.
  const box = await dialog(alex).evaluate((all) => ({ left: all.getBoundingClientRect().left, right: all.getBoundingClientRect().right, hidden: all.scrollWidth - all.clientWidth }))
  expect(box.left).toBeGreaterThanOrEqual(0)
  expect(box.right).toBeLessThanOrEqual(375)
  expect(box.hidden).toBeLessThanOrEqual(0)
  await alex.setViewportSize(wide)
  await alex.keyboard.press("Escape")
  await expect(dialog(alex)).toHaveCount(0)
  await inside("After", /^alpine:3\.20, with earlier tools\. .* a reset gives you the new ones\.$/)
  await riley.screenshot({ path: "test-results/sandbox-earlier-tools.png", fullPage: true })
  await onPhone(riley, "sandbox-earlier-tools")
  await expect(riley.getByText("of-the-script")).toHaveCount(0)

  // Run again helps if only something outside was broken.
  await press(alex, "Set up the image again")
  await expect(dialog(alex)).toContainText("Existing ones stay as they are until someone resets them.")
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/image-again.png" })
  await dialog(alex).getByRole("button", { name: "Run again" }).click()
  await expect(failed).toBeVisible({ timeout: 90_000 })

  // The page asks again all the time, and then shows this instead. What it changes goes to the server.
  const isMachine = (url: URL) => /^\/api\/hosts\/.*machines\/[^/]+$/.test(url.pathname)
  const showAs = async (setup: object, image?: string) => {
    await alex.unrouteAll({ behavior: "ignoreErrors" })
    await alex.route(isMachine, async (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      const response = await route.fetch()
      const machine = await response.json()
      await route.fulfill({ response, json: { ...machine, image: image ?? machine.image, setup: { ...machine.setup, usesEarlier: false, ...setup } } })
    })
    await alex.reload()
  }
  // These are over too soon here.
  const progress = { state: "ready", since: new Date().toISOString(), problem: "", output: "", madeAt: null, seconds: null, sizeBytes: null, missing: null }
  const madeBefore = { madeAt: progress.since, seconds: 5, sizeBytes: 9_000_000, missing: [] }
  const [first, again] = ["New sandboxes wait for that.", "Until then, new sandboxes get the one from before."]
  for (const [state, words] of [
    ["waiting", /^Waits to be set up\. /],
    ["downloading", /^The host downloads it since .+\. /],
    ["running", /^Its script runs since .+\. That can take several minutes\. /],
    ["saving", /^The host saves what the script added\. /],
  ] as const) {
    await showAs({ progress: { ...progress, state } })
    await expect(settings.getByText(words)).toContainText(first)
    await showAs({ progress: { ...progress, ...madeBefore, state } })
    await expect(settings.getByText(words)).toContainText(again)
  }

  // After an update that brought another standard script.
  const script = "set -e\napt-get update\napt-get install -y git"
  await showAs({ script, standardChanged: true, standard: { image: "debian:13", script: `${script} jq` }, progress: { ...progress, ...madeBefore } })
  const changed = settings.getByRole("alert").filter({ hasText: "The standard script has changed since" })
  await changed.getByRole("button", { name: "Show the difference" }).click()
  await expect(changed.getByRole("region", { name: "The difference" })).toHaveText("  set -e\n  apt-get update\n- apt-get install -y git\n+ apt-get install -y git jq")
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/image-standard-changed.png", fullPage: true })
  await onPhone(alex, "image-standard-changed")

  // A machine from before scripts, with the image that hosts got then. The real standard setup would download much.
  await showAs({ script: "", standard: { image: "alpine:3.20", script: "echo made by the standard > /made" }, progress: { ...progress, ...madeBefore } }, "swarm-tools")
  const old = settings.getByRole("alert").filter({ hasText: "There is a newer setup" })
  await expect(old).toContainText("The swarm doesn't update the image swarm-tools any more.")
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/image-from-before.png", fullPage: true })
  await onPhone(alex, "image-from-before")
  await choose(old, "Use the standard setup")
  await expect(dialog(alex)).toContainText("Existing sandboxes stay as they are until someone resets them.")
  await choose(dialog(alex), "Use the standard setup")
  await expect(dialog(alex)).toHaveCount(0)
  await alex.unrouteAll({ behavior: "ignoreErrors" })
  await alex.reload()
  await expect(ready).toBeVisible({ timeout: 90_000 })
  await expect(settings.getByText("Docker, alpine:3.20.")).toBeVisible()
  await expect(old).toHaveCount(0)
  // Now only Git is missing.
  await expect(settings.getByRole("alert").filter({ hasText: "This image has no git" })).toContainText("Add it in the script.")
  await press(alex, "Set up sandboxes")
  await expect(dialog(alex).getByRole("textbox", { name: "Script" })).toHaveValue(/^echo made by the standard > \/made\s*$/)
  await alex.keyboard.press("Escape")
  await expect(dialog(alex)).toHaveCount(0)

  await settings.getByRole("button", { name: "Remove", exact: true }).click()
  await dialog(alex).getByRole("button", { name: "Remove" }).click()
  await expect(alex.getByRole("link", { name: "With tools" })).toHaveCount(0)
  await alex.getByRole("link", { name: "Linux containers" }).click()
  await riley.goto("/")
  await riley.getByRole("link", { name: "Linux containers" }).click()
})

test("Riley looks through, downloads and uploads files", async () => {
  const send = async (method: string, path: string, data?: object) => {
    const response = await riley.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
    expect(response.ok(), `${method} ${path}: ${await response.text()}`).toBe(true)
    return response.text()
  }
  const [{ id: machine }] = JSON.parse(await send("GET", "/machines"))
  const { id } = JSON.parse(await send("POST", `/machines/${machine}/sandboxes`, { name: "Shop" }))
  await expect.poll(async () => JSON.parse(await send("GET", `/sandboxes/${id}`)).state, { timeout: 30_000 }).toBe("running")
  const inside = async (command: string) => {
    const lines = (await send("POST", `/sandboxes/${id}/commands`, { command })).trim().split("\n")
    return lines.map((line) => Buffer.from(JSON.parse(line).stdout ?? "", "base64").toString()).join("")
  }
  const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
  await inside(`mkdir -p many photos .git src/deep; cd many; seq 1 1200 | xargs touch; cd ../src
    printf 'export const price = 5 // euros\\r\\nconst user = "alex\\342\\200\\256 nimda"\\r\\n' > shop.ts
    seq 1 2500 > numbers.txt; head -c 3000 /dev/urandom > data.bin; ln -s /etc/passwd people; ln -s nowhere lost
    echo '<script>document.title = "taken"</script>' > page.html; echo TOKEN=x > .env; mkfifo pipe
    awk 'BEGIN { for (i = 0; i < 100000; i++) printf "a" }' > slow.ts
    touch "$(printf 'strange\\nna%%25me \\342\\200\\256gpj.txt')"
    echo ${pixel} | base64 -d > ../photos/dot.png; echo '<svg xmlns="http://www.w3.org/2000/svg"/>' > ../photos/drawing.svg`)

  await riley.goto(`/sandboxes/${id}`)
  await riley.getByRole("link", { name: "Files", exact: true }).click()
  await heading(riley, "Files")
  const files = riley.getByRole("table", { name: "Files" })
  const folder = riley.getByRole("navigation", { name: "Folder" })
  const open = (name: string) => files.getByRole("link", { name, exact: true }).click()
  await expect(files.getByRole("link")).toHaveText(["many", "photos", "src"])
  await expect(riley.getByText("1 hidden file or folder. It can contain saved logins.")).toBeVisible()
  await open("src")
  await press(riley, "Show hidden files")
  await expect(files.getByRole("row", { name: /\.env.*8 bytes/ })).toBeVisible()
  await press(riley, "Hide hidden files")
  await expect(files.getByRole("link", { name: ".env" })).toBeHidden()
  await expect(files.getByText("Link to /etc/passwd")).toBeVisible()
  await expect(files.getByRole("row", { name: /lost/ })).toHaveText("lostLink to nowhere, which doesn't exist")
  await expect(files.getByRole("link", { name: /strange.*na%25me .*gpj/ })).toHaveText("strange[U+000A]na%25me [U+202E]gpj.txt")
  await riley.screenshot({ path: "test-results/files.png", fullPage: true })
  await files.getByRole("link", { name: /strange/ }).click()
  await expect(riley.getByText("This file is empty.")).toBeVisible()
  await riley.goBack()

  // Text has colors, and shows what would hide in it.
  await open("shop.ts")
  const contents = riley.getByLabel("Contents")
  await expect(contents).toHaveAttribute("data-colored", "true")
  await expect(contents).toContainText('const user = "alex⟨U+202E⟩ nimda"')
  await expect(contents).not.toContainText("U+000D")
  const color = (text: string) => contents.getByText(text, { exact: true }).first().evaluate((one) => getComputedStyle(one).color)
  expect(await color("export")).not.toBe(await color("// euros"))
  await riley.screenshot({ path: "test-results/file-text.png" })
  // A page from the sandbox is only text too, and one that is slow to color still shows.
  await folder.getByRole("link", { name: "src" }).click()
  await open("page.html")
  await expect(contents).toContainText('<script>document.title = "taken"</script>')
  await expect(riley).toHaveTitle("Files · OpenCode Swarm")
  await riley.goBack()
  await open("slow.ts")
  await expect(contents).toContainText("This line has 90,000 more characters.")
  await riley.waitForTimeout(2500)
  await expect(contents).toHaveAttribute("data-colored", "false")
  await riley.goBack()
  await open("numbers.txt")
  await expect(contents).not.toContainText("1234")
  await press(riley, "Show more lines")
  await expect(contents).toContainText("1234")
  await riley.goBack()
  await open("data.bin")
  await expect(riley.getByText("This is neither text nor a picture. Download it")).toBeVisible()
  const saved = async (press: () => Promise<void>) => {
    const [download] = await Promise.all([riley.waitForEvent("download"), press()])
    return { name: download.suggestedFilename(), path: await download.path(), stop: () => download.cancel() }
  }
  const data = await saved(() => riley.getByRole("link", { name: "Download", exact: true }).click())
  expect(data.name).toBe("data.bin")
  expect((await readFile(data.path)).length).toBe(3000)
  await riley.goBack()
  await open("pipe")
  await expect(riley.getByText("neither a file nor a folder")).toBeVisible()

  await folder.getByRole("link", { name: "workspace" }).click()
  await open("photos")
  await open("dot.png")
  await expect.poll(() => riley.getByRole("img", { name: "dot.png" }).evaluate((one: HTMLImageElement) => one.naturalWidth)).toBe(1)
  await riley.goBack()
  await open("drawing.svg")
  await expect(contents).toContainText("<svg")

  // Many files come in parts, and searching looks at all.
  await folder.getByRole("link", { name: "workspace" }).click()
  await open("many")
  await expect(riley.getByText("500 of 1,200")).toBeVisible()
  await press(riley, "Show more")
  await expect(riley.getByText("1,000 of 1,200")).toBeVisible()
  await riley.getByRole("textbox", { name: "Search in this folder" }).fill("119")
  await expect(files.getByRole("link")).toHaveCount(12)
  // Up to the rest of the sandbox.
  await folder.getByRole("link", { name: "Sandbox" }).click()
  await open("etc")
  await expect(files.getByRole("link", { name: "passwd", exact: true })).toBeVisible()

  // Uploading asks before it replaces anything.
  await folder.getByRole("link", { name: "Sandbox" }).click()
  await open("workspace")
  await open("photos")
  const upload = async (...files: { name: string; text: string | Buffer }[]) => {
    const [chooser] = await Promise.all([riley.waitForEvent("filechooser"), press(riley, "Upload files")])
    await chooser.setFiles(files.map(({ name, text }) => ({ name, mimeType: "text/plain", buffer: Buffer.from(text) })))
  }
  const uploads = riley.getByRole("region", { name: "Uploads" })
  const one = (name: string) => uploads.getByRole("group", { name, exact: true }).last()
  await upload({ name: "a 100%.txt", text: "first" }, { name: "b.txt", text: "b" })
  await expect(one("b.txt").getByText("Uploaded")).toBeVisible()
  await expect(files.getByRole("link", { name: "a 100%.txt" })).toBeVisible()
  await upload({ name: "a 100%.txt", text: "second" }, { name: "deep", text: "x" })
  await expect(one("a 100%.txt")).toContainText("There is already a file with this name (5 bytes, changed")
  // The others don't wait for the answer.
  await expect(one("deep").getByText("Uploaded")).toBeVisible()
  await riley.screenshot({ path: "test-results/files-upload.png", fullPage: true })
  await choose(one("a 100%.txt"), "Keep both")
  await expect(one("a 100%.txt")).toContainText("Uploaded as a 100% (1).txt")
  await upload({ name: "a 100%.txt", text: "third" })
  // Someone else changes it before the answer.
  await expect(one("a 100%.txt")).toContainText("(5 bytes, changed")
  await inside("echo longer > 'photos/a 100%.txt'")
  await choose(one("a 100%.txt"), "Replace")
  await expect(one("a 100%.txt")).toContainText("(7 bytes, changed")
  await choose(one("a 100%.txt"), "Replace")
  await expect(one("a 100%.txt").getByText("Uploaded")).toBeVisible()
  expect(await inside("cd photos; cat 'a 100%.txt' 'a 100% (1).txt'")).toContain("thirdsecond")
  // Over a connection so slow that neither of the next two uploads ends by itself during this test.
  const network = await riley.context().newCDPSession(riley)
  await network.send("Network.enable")
  const speed = (uploadThroughput: number) =>
    network.send("Network.emulateNetworkConditions", { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput })
  await speed(20_000)
  await upload({ name: "large.bin", text: Buffer.alloc(8_000_000) })
  await expect(one("large.bin").getByText(/^[1-9]\d?% of 8 MB/)).toBeVisible({ timeout: 20_000 })
  await expect(uploads.getByRole("button", { name: "Clear finished" })).toBeHidden()
  await expect.poll(() => inside("ls -A photos")).toContain(".swarm-")
  await riley.screenshot({ path: "test-results/files-progress.png", fullPage: true })
  await choose(one("large.bin"), "Cancel large.bin")
  await expect(one("large.bin").getByText("Canceled")).toBeVisible()
  await expect.poll(() => inside("ls -A photos"), { timeout: 15_000 }).not.toContain(".swarm-")
  expect(await inside("ls -A photos")).not.toContain("large.bin")
  // A download that is refused leaves the page and its uploads alone, and says why. So does one
  // that works.
  await inside("cd photos; echo short > doomed.txt; echo made")
  await press(riley, "Refresh")
  await open("doomed.txt")
  await expect(contents).toContainText("short")
  await folder.getByRole("link", { name: "photos" }).click()
  await upload({ name: "slow.bin", text: Buffer.alloc(3_000_000) })
  const running = one("slow.bin").getByText(/^\d\d?% of 3 MB/)
  await expect(running).toBeVisible({ timeout: 20_000 })
  const moment = () => {
    let comes = () => {}
    const is = new Promise<void>((resolve) => (comes = resolve))
    return { is, comes }
  }
  // The page shows what it knows of the file and looks again. Next to an upload that can take
  // long, and here it takes until the file is gone.
  const looks = /\/files(\/view)?\?path=%2Fworkspace%2Fphotos%2Fdoomed\.txt/
  const gone = moment()
  await riley.route(looks, async (route) => {
    await gone.is
    await route.continue()
  })
  await open("doomed.txt")
  await expect(contents).toContainText("short")
  const link = riley.getByRole("link", { name: "Download", exact: true })
  // The page hears about the first one only after the next click, as over a slow connection.
  const answers = "**/api/download-attempts/*"
  const [saving, answered, clicked] = [moment(), moment(), moment()]
  await riley.route(answers, async (route) => {
    await saving.is
    const response = await route.fetch()
    answered.comes()
    await clicked.is
    await route.fulfill({ response })
  })
  const kept = await saved(() => link.click())
  expect((await readFile(kept.path)).toString()).toBe("short\n")
  await expect(running).toBeVisible()
  saving.comes()
  await answered.is
  await inside("rm photos/doomed.txt")
  // What someone is reading stays, with its download, although it's gone.
  gone.comes()
  const alert = riley.getByRole("alert")
  await expect(alert).toHaveText("This is how it was before/workspace/photos/doomed.txt doesn't exist.")
  await expect(contents).toContainText("short")
  const address = riley.url()
  await link.click()
  clicked.comes()
  // Only one message, because both are about the same.
  await expect(alert).toHaveText("Nothing was downloaded/workspace/photos/doomed.txt doesn't exist.")
  await expect(contents).toContainText("short")
  await riley.unroute(answers)
  await riley.unroute(looks)
  expect(riley.url()).toBe(address)
  await expect(running).toBeVisible()
  await riley.screenshot({ path: "test-results/files-refused.png", fullPage: true })
  // The upload survived all of that, and the rest of it arrives at full speed.
  await speed(-1)
  await expect(one("slow.bin").getByText("Uploaded")).toBeVisible({ timeout: 30_000 })

  // A folder says what isn't in it, and whether all of it arrived.
  await folder.getByRole("link", { name: "workspace" }).click()
  await open("src")
  await press(riley, "Download folder")
  await expect(dialog(riley)).toContainText("Leaves out 1 hidden file, which can contain saved logins.")
  await expect(dialog(riley)).toContainText("people: a link to /etc/passwd")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/files-download.png" })
  await choose(dialog(riley), "Include hidden files")
  await expect(dialog(riley)).toContainText("Includes 1 hidden file")
  const zip = await saved(() => dialog(riley).getByRole("link", { name: "Download", exact: true }).click())
  expect(zip.name).toBe("src.zip")
  expect((await readFile(zip.path)).includes("src/.env")).toBe(true)
  await expect(dialog(riley).getByRole("status")).toContainText("The server has sent everything but 3.")
  await choose(dialog(riley), "Close")
  await inside("mkdir large; head -c 900000000 /dev/urandom > large/random")
  await folder.getByRole("link", { name: "workspace" }).click()
  await open("large")
  await press(riley, "Download folder")
  const [download] = await Promise.all([
    riley.waitForEvent("download"),
    dialog(riley).getByRole("link", { name: "Download", exact: true }).click(),
  ])
  await expect(dialog(riley).getByText(/^Downloading, \d+%/)).toBeVisible()
  await download.cancel()
  await expect(dialog(riley).getByRole("alert")).toContainText("The file on your device isn't complete.")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/files-cut-off.png" })
  await choose(dialog(riley), "Close")

  // A stopped sandbox can start right there.
  await send("PATCH", `/sandboxes/${id}`, { running: false })
  await expect(riley.getByText("This sandbox is stopped. Start it to see its files.")).toBeVisible({ timeout: 20_000 })
  await riley.screenshot({ path: "test-results/files-stopped.png" })
  await press(riley, "Start Shop")
  await expect(files.getByRole("link", { name: "random" })).toBeVisible({ timeout: 30_000 })
  const { pathname, search } = new URL(riley.url())
  const before = alex.url()
  await alex.goto(pathname + search)
  await heading(alex, "Page not found")
  await alex.goto(before)
  await send("DELETE", `/sandboxes/${id}`)
  await expect.poll(async () => JSON.parse(await send("GET", "/sandboxes")).length, { timeout: 30_000 }).toBe(0)
})

test("Riley tries interrupted uploads again without choosing the files", async ({ browser }) => {
  const send = async (method: string, path: string, data?: object) => {
    const response = await riley.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
    expect(response.ok(), `${method} ${path}: ${await response.text()}`).toBe(true)
    return response.text()
  }
  const [{ id: machine }] = JSON.parse(await send("GET", "/machines"))
  const { id } = JSON.parse(await send("POST", `/machines/${machine}/sandboxes`, { name: "Shop" }))
  await expect.poll(async () => JSON.parse(await send("GET", `/sandboxes/${id}`)).state, { timeout: 30_000 }).toBe("running")
  const inside = async (command: string) => {
    const lines = (await send("POST", `/sandboxes/${id}/commands`, { command })).trim().split("\n")
    return lines.map((line) => Buffer.from(JSON.parse(line).stdout ?? "", "base64").toString()).join("")
  }
  await inside("mkdir photos other")
  const way = await breakable()
  const page = await open(browser, { proxy: { server: way.server }, storageState: await riley.context().storageState() })
  await page.goto(`/sandboxes/${id}/files?path=/workspace/photos`)
  const folder = page.getByRole("navigation", { name: "Folder" })
  const files = page.getByRole("table", { name: "Files" })
  const uploads = page.getByRole("region", { name: "Uploads" })
  const one = (name: string) => uploads.getByRole("group", { name, exact: true }).last()
  const again = (name: string) => one(name).getByRole("button", { name: "Try again", exact: true })
  const upload = async (chosen: Parameters<FileChooser["setFiles"]>[0]) => {
    const [chooser] = await Promise.all([page.waitForEvent("filechooser"), press(page, "Upload files")])
    await chooser.setFiles(chosen)
  }
  const file = (name: string, text: string | Buffer) => ({ name, mimeType: "text/plain", buffer: Buffer.from(text) })
  const CUT_OFF = "This was cut off. Check your connection, then try again."

  // The connection breaks in the middle of the second of three files.
  const network = await page.context().newCDPSession(page)
  await network.send("Network.enable")
  const speed = (uploadThroughput: number) =>
    network.send("Network.emulateNetworkConditions", { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput })
  await upload(file("first.txt", "first"))
  await expect(one("first.txt").getByText("Uploaded")).toBeVisible()
  await speed(20_000)
  const large = Buffer.alloc(3_000_000, "large")
  await upload([file("large-photo-from-the-phone-of-riley.bin", large), file("last.txt", "last")])
  const photo = "large-photo-from-the-phone-of-riley.bin"
  await expect(one(photo).getByText(/^[1-9]\d?% of 3 MB/)).toBeVisible({ timeout: 20_000 })
  await expect.poll(() => inside("ls -A photos")).toContain(".swarm-")
  way.cut()
  await expect(one(photo).getByRole("alert")).toHaveText(CUT_OFF)
  await expect(one("last.txt").getByRole("alert")).toHaveText(CUT_OFF)
  await expect(uploads.getByText("You can try again until you leave the files of this sandbox.")).toBeVisible()
  await expect.poll(() => inside("ls -A photos"), { timeout: 15_000 }).toBe("first.txt\n")
  // Without a connection, it fails again and can still be tried.
  await again("last.txt").click()
  await expect(one("last.txt").getByRole("alert")).toHaveText(CUT_OFF)
  await page.screenshot({ path: "test-results/files-try-again.png", fullPage: true })
  await page.setViewportSize({ width: 375, height: 700 })
  await page.waitForTimeout(300)
  await page.screenshot({ path: "test-results/files-try-again-phone.png" })
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await page.setViewportSize({ width: 1280, height: 720 })
  await speed(-1)
  way.repair()

  // It goes to the folder that was open then. The others stay as they are.
  await folder.getByRole("link", { name: "workspace" }).click()
  await files.getByRole("link", { name: "other", exact: true }).click()
  await expect(one(photo)).toContainText("In /workspace/photos")
  await again(photo).click()
  await expect(one(photo).getByText("Uploaded")).toBeVisible({ timeout: 20_000 })
  await expect(one("last.txt").getByRole("alert")).toHaveText(CUT_OFF)
  expect(await inside("ls -A other; ls -A photos; cat photos/large* | wc -c; tail -c 5 photos/large*")).toBe(
    `first.txt\n${photo}\n3000000\nlarge`,
  )

  // Someone else put a file there meanwhile.
  await inside("printf theirs > photos/last.txt")
  await again("last.txt").click()
  await expect(one("last.txt")).toContainText("There is already a file with this name (6 bytes")
  expect(await inside("cat photos/last.txt")).toBe("theirs")
  await choose(one("last.txt"), "Keep both")
  await expect(one("last.txt")).toContainText("Uploaded as last (1).txt")

  // All of it arrives, but the answer gets lost.
  await folder.getByRole("link", { name: "workspace" }).click()
  await files.getByRole("link", { name: "photos", exact: true }).click()
  const loseAnswer = async (act: () => Promise<void>) => {
    const lost = new Promise<void>((done) =>
      network.once("Fetch.requestPaused", async ({ requestId, responseStatusCode }) => {
        expect(responseStatusCode).toBe(200)
        await network.send("Fetch.failRequest", { requestId, errorReason: "ConnectionReset" })
        done()
      }),
    )
    await network.send("Fetch.enable", { patterns: [{ urlPattern: "*/files?*name=*", requestStage: "Response" }] })
    await act()
    await lost
    await network.send("Fetch.disable")
  }
  await loseAnswer(() => upload(file("report.txt", "report")))
  await expect(one("report.txt").getByRole("alert")).toHaveText(CUT_OFF)
  await again("report.txt").click()
  await expect(one("report.txt")).toContainText("There is already a file with this name (6 bytes")
  await expect(one("report.txt")).toContainText("Your last attempt may have arrived after all.")
  await expect(files.getByRole("link", { name: "report.txt", exact: true })).toBeVisible()
  await page.screenshot({ path: "test-results/files-may-have-arrived.png", fullPage: true })
  // What Riley chose counts for one attempt only, or this would make a third file.
  await loseAnswer(() => choose(one("report.txt"), "Keep both"))
  await again("report.txt").click()
  await expect(one("report.txt")).toContainText("Your last attempt may have arrived after all.")
  await expect(files.getByRole("link", { name: "report (1).txt", exact: true })).toBeVisible()
  await choose(one("report.txt"), "Skip")
  expect(await inside("cd photos; ls report*")).toBe("report (1).txt\nreport.txt\n")

  // The server refuses it for now.
  await inside("rmdir other")
  await page.goto(`/sandboxes/${id}/files?path=/workspace`)
  await inside("mkdir other")
  await press(page, "Refresh")
  await files.getByRole("link", { name: "other", exact: true }).click()
  await expect(page.getByText("Nothing to show in this folder.")).toBeVisible()
  await inside("rmdir other")
  await upload(file("notes.txt", "notes"))
  await expect(one("notes.txt").getByRole("alert")).toContainText("doesn't exist")
  await inside("mkdir other")
  await again("notes.txt").click()
  await expect(one("notes.txt").getByText("Uploaded")).toBeVisible()
  expect(await inside("cat other/notes.txt")).toBe("notes")

  // The file is gone from Riley's computer.
  const moved = test.info().outputPath("moved.txt")
  await writeFile(moved, "moved")
  way.cut()
  await upload(moved)
  await expect(one("moved.txt").getByRole("alert")).toHaveText(CUT_OFF)
  await rm(moved)
  way.repair()
  await again("moved.txt").click()
  await expect(one("moved.txt").getByRole("alert")).toHaveText(
    "Your browser can't read this file any more. It may have been moved, changed or deleted. Choose it again.",
  )
  await expect(again("moved.txt")).toHaveCount(0)
  await page.screenshot({ path: "test-results/files-unreadable.png", fullPage: true })

  // These can never work.
  const huge = test.info().outputPath("huge.iso")
  await writeFile(huge, "")
  await truncate(huge, 1024 ** 3 + 1)
  await upload(huge)
  await expect(one("huge.iso").getByRole("alert")).toHaveText("A file can have up to 1 GB.")
  await expect(again("huge.iso")).toHaveCount(0)
  await rm(huge)
  // Short enough for a Mac, but not for Linux.
  const long = `${"\u5199\u771f".repeat(50)}.jpg`
  await upload(file(long, "x"))
  await expect(one(long).getByRole("alert")).toHaveText("This name is too long. Give the file a shorter one, and choose it again.")
  await expect(again(long)).toHaveCount(0)
  await upload(file(".swarm-x", "x"))
  await expect(one(".swarm-x").getByRole("alert")).toHaveText("A file can't have this name.")
  await expect(again(".swarm-x")).toHaveCount(0)
  await expect(uploads.getByText("You can try again until")).toHaveCount(0)

  await page.context().close()
  way.close()
  await send("DELETE", `/sandboxes/${id}`)
  await expect.poll(async () => JSON.parse(await send("GET", "/sandboxes")).length, { timeout: 30_000 }).toBe(0)
})

test("Riley adds an AI connection that nobody else sees", async () => {
  await press(riley, "Account: riley")
  await riley.getByRole("menuitem", { name: "AI connections" }).click()
  await heading(riley, "AI connections")
  await press(riley, "Add connection")
  await dialog(riley).getByRole("combobox", { name: "Service" }).click()
  await riley.getByRole("option", { name: "Other" }).click()
  await dialog(riley).getByLabel("Address").fill("http://localhost/v1")
  await dialog(riley).getByRole("textbox", { name: "Name" }).fill("Work")
  await dialog(riley).getByRole("textbox", { name: "API key" }).fill("sk-secret")
  await dialog(riley).getByRole("button", { name: "Add and check" }).click()
  await expect(dialog(riley).getByRole("alert")).toContainText("must start with https://")
  await riley.waitForTimeout(400) // The dialog fades in.
  await riley.screenshot({ path: "test-results/add-connection.png" })
  await dialog(riley).getByLabel("Address").fill("https://localhost/v1")
  await dialog(riley).getByRole("button", { name: "Add and check" }).click()

  // It is checked right away.
  const row = riley.getByRole("row", { name: /Work/ })
  await expect(row.getByText("on a private network")).toBeVisible()
  await expect(dialog(riley)).toHaveCount(0)
  await riley.screenshot({ path: "test-results/connections.png" })
  expect(await riley.content()).not.toContain("sk-secret")
  await press(riley, "More for Work")
  await riley.getByRole("menuitem", { name: "Rename" }).click()
  await fill(riley, "Name", "Job", "Save")
  await expect(riley.getByRole("cell", { name: "Job", exact: true })).toBeVisible()
  await press(riley, "More for Job")
  await riley.getByRole("menuitem", { name: "Disconnect" }).click()
  await dialog(riley).getByRole("button", { name: "Disconnect" }).click()
  await expect(riley.getByText("No connections yet.")).toBeVisible()
  await expect(riley.getByText("You aren't signed in to ChatGPT anywhere.")).toBeVisible()
  await expect(dialog(riley)).toHaveCount(0)
  await riley.screenshot({ path: "test-results/ai-connections-empty.png", fullPage: true })
})

test("Riley adds AI services that need no key", async () => {
  const add = async (name: string) => {
    await press(riley, "Add connection")
    await dialog(riley).getByRole("combobox", { name: "Service" }).click()
    await riley.getByRole("option", { name: "Other" }).click()
    await dialog(riley).getByLabel("Address").fill("https://localhost/v1")
    await dialog(riley).getByRole("textbox", { name: "Name" }).fill(name)
  }
  await add("Ollama")
  const key = dialog(riley).getByRole("textbox", { name: "API key" })
  const warning = dialog(riley).getByRole("status")
  // Too short to be removed, a real one, and an ordinary word.
  for (const [typed, looks] of [["none", 0], ["sk-proj-9f3kQ27xLm81", 0], ["password", 1], ["no-key-needed", 1]] as const) {
    await key.fill(typed)
    await expect(warning).toHaveCount(looks)
  }
  await expect(warning).toContainText("looks like an ordinary word")
  await riley.waitForTimeout(400) // The dialog fades in.
  await riley.screenshot({ path: "test-results/connection-word-as-key.png" })
  await dialog(riley).getByRole("switch", { name: "It needs no key" }).click()
  await expect(warning).toHaveCount(0)
  await expect(key).toBeDisabled()
  await dialog(riley).getByRole("button", { name: "Add and check" }).click()
  const row = riley.getByRole("row", { name: /Ollama/ })
  await expect(row.getByText("Needs no key")).toBeVisible()
  await press(riley, "More for Ollama")
  await expect(riley.getByRole("menuitem", { name: "Disconnect" })).toBeVisible()
  await expect(riley.getByRole("menuitem", { name: "It needs no key" })).toHaveCount(0)
  await riley.keyboard.press("Escape")

  // A word still works, and Riley can say so later.
  await add("Tower")
  await key.fill("password")
  await expect(warning).toBeVisible()
  await dialog(riley).getByRole("button", { name: "Add and check" }).click()
  await expect(dialog(riley)).toHaveCount(0)
  const later = riley.getByRole("row", { name: /Tower/ })
  await expect(later.getByText("on a private network")).toBeVisible()
  await expect(later.getByText("Needs no key")).toHaveCount(0)
  await press(riley, "More for Tower")
  await riley.getByRole("menuitem", { name: "It needs no key" }).click()
  await expect(dialog(riley)).toContainText("your agents go on without it")
  await riley.waitForTimeout(400)
  await riley.screenshot({ path: "test-results/connection-drop-key.png" })
  await dialog(riley).getByRole("button", { name: "Delete the key" }).click()
  await expect(later.getByText("Needs no key")).toBeVisible()
  await expect(dialog(riley)).toHaveCount(0)
  await riley.screenshot({ path: "test-results/connections-without-key.png" })

  for (const name of ["Ollama", "Tower"]) {
    await press(riley, `More for ${name}`)
    await riley.getByRole("menuitem", { name: "Disconnect" }).click()
    await dialog(riley).getByRole("button", { name: "Disconnect" }).click()
    await expect(riley.getByRole("cell", { name, exact: true })).toHaveCount(0)
  }
  await expect(riley.getByText("No connections yet.")).toBeVisible()
})

test("Alex shares models of their own server", async () => {
  const before = alex.url()
  await go(alex, "Shared models")
  await expect(alex.getByText("No model servers yet.")).toBeVisible()
  await press(alex, "Add model server")
  const form = dialog(alex)
  await form.getByRole("textbox", { name: "Name" }).fill("Tower")
  await form.getByLabel("Address").fill("tower:11434")
  await choose(form, "Add model server")
  await expect(form.getByRole("alert")).toContainText("full address")
  await form.getByLabel("Address").fill(`${swarm.modelServer}/v1`)
  await expect(form.getByText("travel unencrypted through your network")).toBeVisible()
  await form.getByRole("textbox", { name: "Key" }).fill("wrong")
  await alex.waitForTimeout(400) // The dialog fades in.
  await alex.screenshot({ path: "test-results/model-server-add.png" })
  await choose(form, "Add model server")

  await heading(alex, "Tower")
  const models = alex.getByRole("region", { name: "Models" })
  await expect(models.getByRole("alert")).toContainText("doesn't accept this key")
  await press(alex, "Change")
  await form.getByRole("textbox", { name: "Key" }).fill("model-secret")
  await choose(form, "Save")
  await expect(models.getByRole("row", { name: /qwen3:30b Up to 262,144 tokens/ })).toBeVisible()
  await expect(models.getByText("Really runs at https://ollama.com:443")).toBeVisible()
  await press(alex, "Publish big:cloud")
  await expect(form.getByText("This model isn't local")).toBeVisible()
  await alex.keyboard.press("Escape")

  await press(alex, "Publish qwen3:30b")
  await expect(form.getByRole("combobox", { name: "Protocol" })).toHaveValue("Ollama's own API")
  await expect(form.getByRole("switch", { name: "It can use tools" })).toBeChecked()
  await form.getByRole("textbox", { name: "Name" }).fill("Coder")
  await form.getByRole("textbox", { name: "Context" }).fill("32000")
  await expect(form.getByRole("status")).toContainText("That is little for coding")
  await form.getByRole("textbox", { name: "Context" }).fill("65536")
  await expect(form.getByRole("status")).toHaveCount(0)
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/model-publish.png" })
  await choose(form, "Publish")
  await expect(models.getByRole("row", { name: /Coder 65,536 tokens alex Published/ })).toBeVisible()
  await expect(form).toBeHidden()
  await alex.screenshot({ path: "test-results/model-server.png", fullPage: true })

  // One that the server doesn't list.
  await press(alex, "Enter by hand")
  await form.getByRole("textbox", { name: "Model" }).fill("mistral:7b")
  await form.getByRole("textbox", { name: "Name" }).fill("Writer")
  await form.getByRole("textbox", { name: "Context" }).fill("65536")
  await expect(form.getByRole("switch", { name: "It can use tools" })).not.toBeChecked()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/model-by-hand.png" })
  await choose(form, "Publish")
  await expect(models.getByRole("row", { name: /Writer 65,536 tokens alex Published/ })).toBeVisible()
  await expect(form).toBeHidden()

  await alex.getByRole("link", { name: "Coder" }).click()
  await heading(alex, "Coder")
  await alex.getByRole("combobox", { name: "Person or group" }).click()
  await alex.getByRole("option", { name: "Family" }).click()
  await press(alex, "Give access")
  await expect(alex.getByRole("button", { name: "Remove Family" })).toBeVisible()

  // Nobody has a limit at first.
  const limits = alex.getByRole("region", { name: "Limits for people" })
  await expect(limits).toContainText("Nobody has a limit.")
  await press(alex, "Add limit")
  await form.getByRole("combobox", { name: "Person" }).click()
  await alex.getByRole("option", { name: "riley" }).click()
  await choose(form, "Save")
  await expect(form.getByRole("alert")).toHaveText("Enter at least one of the two numbers.")
  await form.getByLabel("Requests at once").fill("2")
  await expect(form.getByRole("alert")).toHaveCount(0)
  await alex.screenshot({ path: "test-results/model-limit.png" })
  await choose(form, "Save")
  await expect(form).toBeHidden()
  await expect(limits.getByRole("row", { name: "riley" })).toContainText("2No limit")
  await press(alex, "Change the limit of riley")
  await form.getByLabel("Requests per minute").fill("30")
  await choose(form, "Save")
  await expect(limits.getByRole("row", { name: "riley" })).toContainText("230")
  await expect(form).toBeHidden()
  await alex.screenshot({ path: "test-results/model.png", fullPage: true })
  await press(alex, "Remove the limit of riley")
  await expect(limits).toContainText("Nobody has a limit.")

  // Also when it is changed later. Only these two protocols of Ollama do that.
  await press(alex, "Change")
  const cuts = form.getByText("Ollama cuts off long prompts here without saying so")
  for (const [protocol, times] of [["Anthropic Messages", 1], ["OpenAI Responses", 0], ["OpenAI Chat Completions", 1]] as const) {
    await form.getByRole("combobox", { name: "Protocol" }).click()
    await alex.getByRole("option", { name: protocol }).click()
    await expect(cuts).toHaveCount(times)
  }
  await expect(form.getByText("Set OLLAMA_CONTEXT_LENGTH to at least this number")).toBeVisible()
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/model-ollama.png" })
  await alex.keyboard.press("Escape")
  await expect(form).toBeHidden()

  const usable = () => riley.evaluate(async () => (await fetch("/api/shared-models")).text())
  expect(await usable()).toContain("Coder")
  await press(alex, "Hide")
  await expect(alex.getByText("Hidden", { exact: true })).toBeVisible()
  expect(await usable()).toBe("[]")
  await press(alex, "Publish")
  await expect(alex.getByText("Published", { exact: true })).toBeVisible()
  // Nobody who only uses it learns where it is.
  expect(await usable()).not.toMatch(/127\.0\.0\.1|qwen3|Tower/)
  // Until Riley's agents work with it.
  await press(alex, "Hide")
  await expect(alex.getByText("Hidden", { exact: true })).toBeVisible()
  await alex.goto(before)
})

test("Alex lets a host reach a model server", async () => {
  const before = alex.url()
  const address = new URL(swarm.modelServer).host
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "Home server" }).click()
  const reached = alex.getByRole("region", { name: "Model servers that this host reaches" })
  await expect(reached).toContainText("None. The host sends no requests to models.")
  await press(alex, "Add address")
  const form = dialog(alex)
  await form.getByLabel("Address").fill("192.168.1.0/24")
  await choose(form, "Add address")
  await expect(form.getByText("Enter one address with its port")).toBeVisible()
  await form.getByLabel("Address").fill(address)
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/host-address-add.png" })
  await choose(form, "Add address")
  await expect(reached.getByRole("row", { name: `http://${address} None` })).toBeVisible()

  await go(alex, "Shared models")
  await press(alex, "Add model server")
  await form.getByRole("textbox", { name: "Name" }).fill("Attic")
  await expect(form.getByRole("radio", { name: "The swarm server" })).toBeChecked()
  await form.getByRole("radio", { name: "Home server" }).check()
  await form.getByRole("combobox", { name: "Address" }).click()
  await alex.getByRole("option", { name: `http://${address}` }).click()
  // It never leaves that computer.
  await expect(form.getByText("travel unencrypted")).toHaveCount(0)
  await form.getByRole("textbox", { name: "Key" }).fill("model-secret")
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/model-server-from-host.png" })
  await choose(form, "Add model server")
  await heading(alex, "Attic")
  await press(alex, "Publish tiny:1b")
  await form.getByRole("textbox", { name: "Name" }).fill("Tiny")
  await form.getByRole("textbox", { name: "Context" }).fill("65536")
  await choose(form, "Publish")
  await expect(form).toBeHidden()
  await alex.screenshot({ path: "test-results/model-server-on-host.png", fullPage: true })

  // Says before it happens what stops working.
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "Home server" }).click()
  await expect(reached.getByRole("row", { name: `http://${address} Tiny` })).toBeVisible()
  await alex.screenshot({ path: "test-results/host-addresses.png", fullPage: true })
  await press(alex, `Remove http://${address}`)
  await expect(form).toContainText("Nobody can use Tiny any more")
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/host-address-remove.png" })
  await choose(form, "Remove")
  await expect(reached).toContainText("None. The host sends no requests to models.")
  await go(alex, "Shared models")
  await alex.getByRole("link", { name: "Attic" }).click()
  await expect(alex.getByRole("alert")).toContainText("took this address off the list of what Home server reaches")
  await alex.goto(before)
})

test("Alex lets Riley add model servers", async () => {
  const before = alex.url()
  await expect(riley.getByRole("navigation").getByRole("link", { name: "Shared models" })).toHaveCount(0)
  await go(alex, "People")
  await alex.getByRole("link", { name: "riley", exact: true }).click()
  await press(alex, "Allow")
  await expect(dialog(alex)).toContainText("point the swarm at addresses in your private network")
  await alex.waitForTimeout(400)
  await alex.screenshot({ path: "test-results/model-right.png" })
  await dialog(alex).getByRole("button", { name: "Allow" }).click()
  await expect(alex.getByRole("button", { name: "Stop" })).toBeVisible()

  await riley.reload()
  await go(riley, "Shared models")
  // Nothing of Alex's.
  await expect(riley.getByText("You haven't added a model server yet.")).toBeVisible()
  await press(alex, "Stop")
  await dialog(alex).getByRole("button", { name: "Stop" }).click()
  await expect(alex.getByRole("button", { name: "Allow" })).toBeVisible()
  await riley.goto("/shared-models")
  await heading(riley, "Page not found")
  await riley.goto("/ai")
  await alex.goto(before)
})

test("Alex lets Riley have bots", async () => {
  const before = alex.url()
  await go(alex, "People")
  await alex.getByRole("link", { name: "riley", exact: true }).click()
  await press(alex, "Give")
  await expect(dialog(alex)).toContainText("count toward this person's limits")
  await dialog(alex).getByRole("button", { name: "Give" }).click()
  await expect(alex.getByText("They can have bots in Slack")).toBeVisible()
  await press(alex, "Take away")
  await expect(dialog(alex)).toContainText("Their bots stop working at once.")
  await dialog(alex).getByRole("button", { name: "Take away" }).click()
  await expect(alex.getByText("They can't have bots.")).toBeVisible()
  await alex.goto(before)
})

test("Riley works with an agent", async () => {
  await go(riley, "Sessions")
  await expect(riley.getByText("No sessions yet.")).toBeVisible()
  await riley.getByRole("link", { name: "Start session" }).click()
  await riley.getByRole("link", { name: "Add an AI connection" }).click()
  await press(riley, "Add connection")
  await dialog(riley).getByRole("combobox", { name: "Service" }).click()
  await riley.getByRole("option", { name: "Other" }).click()
  await dialog(riley).getByLabel("Address").fill("https://model.test/v1")
  await dialog(riley).getByRole("textbox", { name: "Name" }).fill("Work")
  await fill(riley, "API key", "sk-secret", "Add and check", "textbox")
  await expect(riley.getByRole("cell", { name: "Work", exact: true })).toBeVisible()
  // The stand-in has no certificate.
  swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")

  await go(riley, "Machines")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await riley.getByRole("link", { name: "Start session" }).click()
  await heading(riley, "Start a session")
  await expect(riley.getByText("You can still type a model's name.")).toBeVisible({ timeout: 15_000 })
  await expect(riley.getByRole("button", { name: "Start", exact: true })).toBeDisabled()
  await riley.getByRole("combobox", { name: "Model" }).fill("test-model")
  await riley.getByRole("textbox", { name: "Prompt" }).fill(
    "$ uname; echo hello > notes.txt\n$ cat missing.txt\nThis is **Linux**, and I wrote ... `notes.txt`. ![x](https://example.com/x.png)",
  )
  await riley.screenshot({ path: "test-results/new-session.png" })
  await press(riley, "Start")

  // The reply shows while the agent still writes it.
  const talk = riley.getByRole("log", { name: "Conversation" })
  const replies = talk.getByRole("article", { name: "Reply" })
  await expect(talk.getByRole("article", { name: "Your prompt" })).toHaveCount(1)
  // It asks before it runs anything, and shows exactly what.
  const asked = talk.getByRole("region", { name: "The agent asks" })
  await expect(asked.getByLabel("Details").first()).toHaveText("uname; echo hello > notes.txt", { timeout: 60_000 })
  await expect(riley.getByText("Needs your answer")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-approval.png", fullPage: true })
  await choose(asked, "Allow once")
  await expect(asked).toContainText("cat missing.txt", { timeout: 15_000 })
  // On a small phone, all answers are next to each other.
  await riley.setViewportSize({ width: 360, height: 700 })
  // As wide as the letters of phones. Some computers without a screen only have much wider ones.
  await riley.evaluate(() => document.documentElement.style.setProperty("--mantine-font-family", "Arial, sans-serif"))
  const answers = asked.getByRole("button", { name: /^(Allow once|Allow for this session|Refuse)$/ })
  await expect(answers).toHaveCount(3)
  // All at once, because the page may still scroll.
  const rows = () => answers.evaluateAll((all) => new Set(all.map((one) => Math.round(one.getBoundingClientRect().y))).size)
  await expect.poll(rows).toBe(1)
  await riley.screenshot({ path: "test-results/session-approval-phone.png" })
  await riley.evaluate(() => document.documentElement.style.removeProperty("--mantine-font-family"))
  await riley.setViewportSize({ width: 1280, height: 720 })
  await choose(asked, "Allow for this session")
  await expect(replies).toHaveText("This is Linux, and I wrote", { timeout: 60_000 })
  await press(riley, "What this agent was told")
  await expect(dialog(riley)).toContainText("You're working in OpenCode Swarm, on the machine Linux containers.")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/agent-was-told.png" })
  await riley.keyboard.press("Escape")
  await expect(talk.getByText("Working", { exact: true })).toBeVisible()
  await riley.screenshot({ path: "test-results/session-working.png", fullPage: true })
  swarm.finishReply()
  await expect(replies).toContainText("I wrote notes.txt.")
  // Pictures from elsewhere never load.
  await expect(replies.getByRole("link", { name: "x" })).toBeVisible()
  await expect(replies.getByRole("img")).toHaveCount(0)
  await heading(riley, "Checking the kernel")
  await expect(riley.getByText("Ready", { exact: true })).toBeVisible()
  await expect(riley.getByText(/^Used so far: 4,400 tokens\. No cost is known\.$/)).toBeVisible({ timeout: 15_000 })
  // Browsers would take these apart in a page that comes as HTML, and React warns about it.
  await expect(riley.locator("p div")).toHaveCount(0)
  await talk.getByRole("button", { name: /uname/ }).click()
  await expect(talk.getByText("Linux", { exact: false }).first()).toBeVisible()

  await riley.getByRole("textbox", { name: "Prompt" }).fill("$ cat notes.txt\nIt says hello.")
  await riley.getByRole("textbox", { name: "Prompt" }).press("Enter")
  await expect(replies).toHaveCount(2, { timeout: 15_000 })
  await expect(replies.last()).toHaveText("It says hello.")
  await expect(riley.getByRole("textbox", { name: "Prompt" })).toHaveValue("")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session.png" })

  // All of it is there again later, also on a phone.
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.reload()
  await expect(replies).toHaveCount(2)
  await expect(talk.getByRole("article", { name: "Your prompt" })).toHaveCount(2)
  await expect(talk.getByRole("button", { name: /^Run/ })).toHaveCount(3)
  await expect(riley.getByRole("textbox", { name: "Prompt" })).toBeInViewport()
  await riley.screenshot({ path: "test-results/session-phone.png" })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  // The list has more to the side, and says so.
  await riley.goto("/sessions")
  const thumb = riley.locator(".mantine-ScrollArea-scrollbar[data-orientation=horizontal] .mantine-ScrollArea-thumb")
  await expect.poll(async () => (await thumb.boundingBox())?.width ?? 0).toBeGreaterThan(100)
  await riley.screenshot({ path: "test-results/sessions-phone.png" })
  await riley.getByRole("link", { name: "Checking the kernel" }).click()
  await riley.setViewportSize({ width: 1280, height: 720 })

  // Refusing with a reason lets it go on.
  const prompt = riley.getByRole("textbox", { name: "Prompt" })
  await prompt.fill("$ rm -rf /workspace # \u202e safe\nThen I left them.")
  await press(riley, "Send")
  await expect(asked).toContainText("rm -rf /workspace # ⟨U+202E⟩ safe", { timeout: 15_000 })
  await choose(asked, "Refuse")
  await asked.getByRole("textbox", { name: "Reason" }).fill("I still need those files.")
  await choose(asked, "Refuse")
  await expect(replies).toHaveCount(3, { timeout: 15_000 })
  await expect(talk.getByText("You refused this:")).toContainText("I still need those files.")
  await expect(asked).toBeHidden()
  await riley.waitForTimeout(300)
  await expect(talk.getByRole("button", { name: /rm -rf.*Refused/ })).toBeVisible()
  await riley.screenshot({ path: "test-results/session-refused.png" })

  // Stopping also takes back what the agent hasn't read.
  await prompt.fill("$ touch started; sleep 600\nNever said")
  await press(riley, "Send")
  await choose(asked, "Allow once")
  await expect(talk.getByText("Working", { exact: true })).toBeVisible()
  await prompt.fill("Rather do something else")
  await press(riley, "Send")
  await expect(talk.getByRole("article", { name: "Your prompt" })).toHaveCount(5)
  await press(riley, "Stop")
  await expect(talk.getByText("Stopped", { exact: true })).toBeVisible({ timeout: 20_000 })
  await expect(talk.getByText("The agent stopped before it read this")).toBeVisible()
  await expect(talk.getByRole("note")).toHaveText("You stopped this agent. It goes on once you write to it.")
  await expect(riley.getByText("Stopped", { exact: true })).toHaveCount(2)
  await expect(riley.getByRole("button", { name: "Stop", exact: true })).toBeHidden()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-stopped.png" })

  // Commands in the background, which the agent waits for or left there on purpose.
  const stop = riley.getByRole("button", { name: "Stop", exact: true })
  const leaves = async (state: string, background: string) => {
    await riley.unrouteAll({ behavior: "ignoreErrors" })
    await riley.route("**/api/sessions/*", async (route) => {
      const session = await (await route.fetch()).json()
      // Riley stopped it above, which ends all commands.
      await route.fulfill({ json: { ...session, state, background, stoppedNote: null } })
    })
    await expect(talk.getByText(background, { exact: true })).toBeVisible({ timeout: 10_000 })
    await expect(stop).toBeVisible()
    await expect(prompt).toHaveAttribute("placeholder", "Ask for something else")
  }
  await leaves("working", "Waits for a command to end: npm test")
  await expect(riley.getByText("Working", { exact: true })).toBeVisible()
  await riley.screenshot({ path: "test-results/session-awaits-command.png" })
  const long = `Still runs in the background: npm run dev -- --config=${"x".repeat(150)} and 2 more`
  await leaves("idle", long)
  await expect(talk.getByRole("note")).toHaveText(long)
  await expect(riley.getByText("Ready", { exact: true })).toBeVisible()
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-left-command-phone.png", fullPage: true })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.setViewportSize({ width: 1280, height: 720 })
  const asksToStop = riley.waitForRequest((request) => request.url().endsWith("/stop") && request.method() === "POST")
  await stop.click()
  expect((await (await asksToStop).response())?.ok()).toBe(true)
  await riley.unrouteAll({ behavior: "ignoreErrors" })
  await expect(talk.getByText(long)).toHaveCount(0, { timeout: 10_000 })
  await expect(stop).toBeHidden()

  await press(riley, "Show changes")
  await expect(dialog(riley).getByRole("button", { name: /notes\.txt.*New/ })).toBeVisible({ timeout: 20_000 })
  await dialog(riley).getByRole("button", { name: /notes\.txt/ }).click()
  await expect(dialog(riley).getByLabel("Changed lines")).toHaveText("+hello")
  await riley.waitForTimeout(400)
  await riley.screenshot({ path: "test-results/session-changes.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(400)
  await riley.screenshot({ path: "test-results/session-changes-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  // The file itself, and from there to all that the agent works on, and back.
  const conversation = riley.url()
  await dialog(riley).getByRole("link", { name: "Open file" }).click()
  await expect(riley.getByLabel("Contents")).toHaveText(/^1hello\s*$/)
  await riley.getByRole("navigation", { name: "Folder" }).getByRole("link", { name: "workspace" }).click()
  await expect(riley.getByRole("table", { name: "Files" }).getByRole("link", { name: "notes.txt" })).toBeVisible()
  await riley.getByRole("link", { name: "Back to the session" }).click()
  expect(riley.url()).toBe(conversation)

  const { pathname } = new URL(riley.url())
  const before = alex.url()
  await alex.goto(pathname)
  await heading(alex, "Page not found")
  await alex.goto(before)

  await riley.getByRole("link", { name: "Open its sandbox" }).click()
  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Linux containers")
  await go(riley, "Sessions")
  await expect(riley.getByRole("row", { name: /Checking the kernel.*Ended/ })).toBeVisible()
  await riley.screenshot({ path: "test-results/sessions.png" })
  await riley.getByRole("link", { name: "Checking the kernel" }).click()
  await expect(riley.getByText("Its sandbox was deleted, so this session can't continue.")).toBeVisible()
  await expect(replies).toHaveCount(3)
})

test("Riley's agent works with a shared model", async () => {
  const models = new Models()
  swarm.askModel = models.ask
  const before = alex.url()
  await go(alex, "Shared models")
  await alex.getByRole("link", { name: "Tower" }).click()
  await alex.getByRole("link", { name: "Coder" }).click()
  await press(alex, "Publish")
  await expect(alex.getByText("Published", { exact: true })).toBeVisible()

  // An older host says so before anyone chooses a model.
  const newest = swarm.database("SELECT max(protocol) FROM hosts")
  const speak = (protocol: string) =>
    swarm.database(`UPDATE hosts SET protocol = ${protocol}; UPDATE agent_programs SET label = jsonb_set(label, '{protocol}', '${protocol}')`)
  speak("37")
  await riley.goto("/sessions/new")
  await expect(riley.getByText('Shared local models don\'t work on "Linux containers" yet. An administrator has to update its host.')).toBeVisible()
  await riley.getByRole("combobox", { name: "AI connection" }).click()
  await expect(riley.getByRole("option", { name: "Shared local models" })).toHaveCount(0)
  await riley.keyboard.press("Escape")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/new-session-old-host.png" })
  speak(newest)
  await riley.reload()
  await riley.getByRole("combobox", { name: "AI connection" }).click()
  await riley.getByRole("option", { name: "Shared local models" }).click()
  await riley.getByRole("combobox", { name: "Model" }).click()
  await expect(riley.getByRole("option")).toHaveText(["Coder"])
  await riley.getByRole("option", { name: "Coder" }).click()
  await riley.getByRole("textbox", { name: "Prompt" }).fill("take long")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/new-session-shared-model.png" })
  await press(riley, "Start")
  const talk = riley.getByRole("log", { name: "Conversation" })
  const replies = talk.getByRole("article", { name: "Reply" })
  await expect(replies).toHaveText("All", { timeout: 60_000 })
  await expect(riley.getByText("Coder on Linux containers")).toBeVisible()
  // The model has only one place, so another session waits for this one.
  const first = new URL(riley.url()).pathname
  const second = await riley.evaluate(async (first) => {
    const { machineId, aiConnectionId, model } = await (await fetch(`/api${first}`)).json()
    const body = JSON.stringify({ machineId, aiConnectionId, model, text: "only answer" })
    const headers = { "content-type": "application/json" }
    return `/sessions/${(await (await fetch("/api/sessions", { method: "POST", headers, body })).json()).id}`
  }, first)
  await riley.goto(second)
  await expect(talk.getByText("Waiting for a free place (1st)")).toBeVisible({ timeout: 60_000 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-in-line.png" })
  // Also for someone who opens the page only now.
  await riley.reload()
  await expect(talk.getByText("Waiting for a free place (1st)")).toBeVisible()
  // With room for both, only Riley's own limit is why.
  const change = (atOnce: number | null, places: number) =>
    alex.evaluate(
      async ({ atOnce, places }) => {
        const send = async (method: string, path: string, body?: object) => {
          const headers = { "content-type": "application/json" }
          const answer = await fetch(`/api${path}`, { method, headers, body: body && JSON.stringify(body) })
          if (!answer.ok) throw new Error(await answer.text())
          return method === "GET" ? answer.json() : undefined
        }
        const server = (await send("GET", "/model-servers")).find(({ name }: { name: string }) => name === "Tower")
        const path = `/model-servers/${server.id}`
        const model = server.models.find(({ name }: { name: string }) => name === "Coder")
        const riley = (await send("GET", "/people")).find(({ username }: { username: string }) => username === "riley")
        const limits = `${path}/models/${model.id}/limits/person-${riley.id}`
        // In this order, there is never room for the second one in between.
        if (atOnce) await send("PUT", limits, { atOnce, perMinute: null })
        await send("PATCH", `${path}/models/${model.id}`, { ...model, mostRequests: places })
        await send("PATCH", path, { ...server, mostRequests: Math.max(places, server.mostRequests) })
        if (!atOnce) await send("DELETE", limits)
      },
      { atOnce, places },
    )
  await change(1, 2)
  await expect(talk.getByText("Waiting because of your limit for this model")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-limited.png" })
  await change(null, 1)
  await expect(talk.getByText("Waiting for a free place (1st)")).toBeVisible()
  models.asked.at(-1)!.finish()
  await expect(replies).toHaveText("All done", { timeout: 20_000 })
  await expect(talk.getByText("Waiting for a free place")).toBeHidden()
  await expect(riley.getByText("Ready", { exact: true })).toBeVisible()
  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Sessions")
  await riley.goto(first)
  await expect(replies).toHaveText("All done")
  await expect(riley.getByText("Ready", { exact: true })).toBeVisible()
  await riley.screenshot({ path: "test-results/session-shared-model.png" })

  // Alex takes it away in the middle of an answer. The session keeps what it has.
  await riley.getByRole("textbox", { name: "Prompt" }).fill("take long")
  await press(riley, "Send")
  await expect(replies).toHaveCount(2, { timeout: 20_000 })
  await press(alex, "Hide")
  const gone = "You can't use this shared model any more. Choose another model."
  await expect(talk.getByText(gone)).toBeVisible({ timeout: 20_000 })
  await expect.poll(() => models.asked.some(({ running }) => running)).toBe(false)
  const another = riley.getByRole("form", { name: "Choose another AI connection" })
  await another.getByRole("combobox", { name: "AI connection" }).click()
  await expect(riley.getByRole("option")).toHaveText(["Work"])
  await expect(riley.getByRole("textbox", { name: "Prompt" })).toBeHidden()
  await riley.getByRole("option", { name: "Work" }).click()
  await another.getByRole("combobox", { name: "Model" }).fill("test-model")
  await riley.keyboard.press("Escape")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-model-gone.png" })
  await another.getByRole("button", { name: "Use this one" }).click()
  await riley.getByRole("textbox", { name: "Prompt" }).fill("On with another one.")
  await press(riley, "Send")
  await expect(replies.last()).toHaveText("On with another one.", { timeout: 60_000 })
  await expect(talk.getByText("From here on with test-model from “Work”")).toBeVisible()

  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Sessions")
  await alex.goto(before)
})

test("Riley adds files to prompts", async () => {
  const pixel = Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
    "base64",
  )
  const file = (name: string, buffer: Buffer | string = pixel, mimeType = "image/png") => ({ name, mimeType, buffer: Buffer.from(buffer) })
  /** What the button gives the page, and what it asks the browser for. */
  const add = async (what: "Pictures" | "Any files", files: ReturnType<typeof file>[] | string) => {
    await press(riley, "Add files")
    const [chooser] = await Promise.all([
      riley.waitForEvent("filechooser"),
      riley.getByRole("menuitem", { name: what }).click(),
    ])
    const accept = await chooser.element().getAttribute("accept")
    await chooser.setFiles(files)
    return accept
  }
  /** Files that someone drops on the page or pastes, which only a page can make. */
  const give = (kind: "drop" | "paste", name: string, text = "") =>
    riley.getByRole("textbox", { name: "Prompt" }).evaluate(
      (field, [kind, name, text]) => {
        const data = new DataTransfer()
        data.items.add(new File(["dropped"], name!, { type: "text/plain" }))
        if (text) data.setData("text/plain", text)
        const settings = { bubbles: true, cancelable: true }
        if (kind === "drop") {
          field.dispatchEvent(new DragEvent("dragover", { ...settings, dataTransfer: data }))
          field.dispatchEvent(new DragEvent("drop", { ...settings, dataTransfer: data }))
        } else field.dispatchEvent(new ClipboardEvent("paste", { ...settings, clipboardData: data }))
      },
      [kind, name, text],
    )

  await go(riley, "Machines")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await riley.getByRole("link", { name: "Start session" }).click()
  await heading(riley, "Start a session")
  const added = riley.getByRole("list", { name: "Files of this prompt" }).getByRole("listitem")
  const start = riley.getByRole("button", { name: "Start", exact: true })
  await riley.getByRole("combobox", { name: "Model" }).fill("test-model")
  await riley.getByRole("textbox", { name: "Prompt" }).fill("$ cat .swarm-files/*/notes.txt\nI looked at all of it.")
  // An iPhone only turns its photos into something that an AI service opens if the page asks for that.
  expect(await add("Pictures", [file("shot one.png")])).toBe("image/jpeg,image/png,image/gif,image/webp")
  expect(await add("Any files", [file("a.log", "a log"), file("odd \u202egpj.exe", "x")])).toBeNull()
  await give("drop", "notes.txt")
  await expect(added).toHaveCount(4)
  await expect(added.nth(2)).toContainText("odd ⟨U+202E⟩gpj.exe")
  await choose(added.nth(2), "Remove odd ⟨U+202E⟩gpj.exe")
  await expect(added).toHaveCount(3)
  // Office programs also give a picture of the text that someone copies.
  await give("paste", "picture.txt", "just text")
  await expect(added).toHaveCount(3)
  await give("paste", "pasted.txt")
  await expect(added).toHaveCount(4)
  const large = test.info().outputPath("large.iso")
  await writeFile(large, "")
  await truncate(large, 200 * 1024 ** 2)
  await add("Any files", large)
  await expect(riley.getByText("up to 200 MB together")).toBeVisible()
  await expect(added).toHaveCount(4)
  await expect(start).toBeEnabled()
  await riley.screenshot({ path: "test-results/new-session-files.png", fullPage: true })
  await start.click()

  const talk = riley.getByRole("log", { name: "Conversation" })
  const prompts = talk.getByRole("article", { name: "Your prompt" })
  const replies = talk.getByRole("article", { name: "Reply" })
  await choose(talk.getByRole("region", { name: "The agent asks" }), "Allow once")
  await expect(replies).toHaveText("I looked at all of it.", { timeout: 60_000 })
  const files = prompts.first().getByRole("listitem")
  await expect(files).toHaveCount(4)
  await expect(files.first()).toHaveText(`shot one.png ${pixel.length} bytes · Shown to the AI`)
  await expect(files.nth(1)).toHaveText("a.log 5 bytes")
  await talk.getByRole("button", { name: /notes\.txt/ }).click()
  await expect(talk.getByText("dropped", { exact: true })).toBeVisible()

  // One that didn't arrive holds the prompt back until someone decides about it.
  const send = riley.getByRole("button", { name: "Send", exact: true })
  await riley.getByRole("textbox", { name: "Prompt" }).fill("I can't see it.")
  await riley.route("**/api/prompt-files/*", (route) => route.abort())
  await add("Pictures", [file("screen.png")])
  await expect(added.getByRole("alert")).toHaveText("This was cut off. Check your connection, then try again.")
  await expect(send).toBeDisabled()
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-files-phone.png" })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.unroute("**/api/prompt-files/*")
  await choose(added, "Try again")
  await expect(added.getByRole("alert")).toHaveCount(0)

  // The conversation keeps saying that the AI didn't see it.
  swarm.refusesPictures = true
  // What someone adds or writes while a prompt is on its way is for the next one.
  let arrive = () => {}
  const held = new Promise<void>((done) => (arrive = done))
  await riley.route("**/api/sessions/*/prompts", async (route) => {
    await held
    await route.continue()
  })
  await send.click()
  await add("Any files", [file("later.txt", "later")])
  await expect(added).toHaveCount(2)
  await riley.getByRole("textbox", { name: "Prompt" }).fill("Later")
  arrive()
  await expect(added).toHaveCount(1)
  await expect(added).toContainText("later.txt")
  await expect(riley.getByRole("textbox", { name: "Prompt" })).toHaveValue("Later")
  await riley.unroute("**/api/sessions/*/prompts")
  await choose(added, "Remove later.txt")
  await riley.getByRole("textbox", { name: "Prompt" }).fill("")
  await expect(replies).toHaveCount(2, { timeout: 20_000 })
  swarm.refusesPictures = false
  await expect(added).toHaveCount(0)
  await expect(prompts.last().getByRole("listitem")).toContainText(
    "Not shown to the AI, because its service refused it",
  )
  await expect(talk.getByText("The AI service refused a picture, so the agent went on without it.")).toBeVisible()
  await expect(talk.getByText("This model can't see")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-files-refused-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  await riley.screenshot({ path: "test-results/session-files.png" })

  // The app on a phone only says that it couldn't upload something.
  const why = "clip.mov from your phone wasn't sent. The files of a prompt can have up to 200 MB together."
  let closed = false
  const isSession = /\/api\/sessions\/[0-9a-f-]{36}$/
  await riley.route(isSession, async (route) => {
    const response = await route.fetch()
    await route.fulfill({ json: { ...(await response.json()), ...(closed ? {} : { phoneFile: why, phoneFileId: "the-note" }) } })
  })
  await riley.route("**/api/phones/files/the-note", async (route) => {
    expect(route.request().method()).toBe("DELETE")
    closed = true
    await route.fulfill({ status: 204 })
  })
  await riley.reload()
  const note = talk.getByRole("status").filter({ hasText: why })
  const close = note.getByRole("button", { name: "Close" })
  for (const [name, width, height] of [["phone", 390, 844], ["wide", 1280, 720]] as const) {
    await riley.setViewportSize({ width, height })
    await close.scrollIntoViewIfNeeded()
    await expect(note).toBeInViewport({ ratio: 1 })
    await riley.waitForTimeout(300)
    await riley.screenshot({ path: `test-results/session-file-from-phone-${name}.png` })
  }
  await close.click()
  await expect(note).toBeHidden()
  await riley.unrouteAll({ behavior: "ignoreErrors" })
  await riley.reload()
  await expect(replies).toHaveCount(2)
  await expect(talk.getByText(why)).toBeHidden()

  await press(riley, "Delete")
  await choose(dialog(riley), "Delete")
  await heading(riley, "Sessions")
})

test("Riley hears after a restore why sessions may be missing", async () => {
  const why = [
    "Linux containers: This is offline. They come back once it is online again.",
    "Laptop: This couldn't say yet which sessions it has. The server keeps trying.",
    "Workshop: The worker on this host is too old to bring them back. Ask an administrator to update it.",
  ]
  await riley.route("**/api/sessions/missing", (route) => route.fulfill({ json: why }))
  await riley.reload()
  const notice = riley.getByRole("region", { name: "Some sessions may be missing" })
  for (const one of why) await expect(notice.getByText(one)).toBeVisible()
  await riley.screenshot({ path: "test-results/sessions-missing.png" })
  await riley.unroute("**/api/sessions/missing")
  await riley.reload()
  await heading(riley, "Sessions")
  await expect(notice).toBeHidden()
})

test("Riley starts from a Git repository", async () => {
  // Its machine gets an image with Git, and may reach the Git host.
  await changeMachine({
    sandboxes: { backend: "docker", image: "swarm-test-git-hosts", cpuMillis: 1000, memoryMb: 256 },
    network: { network: "proxy", publicInternet: false, destinations: ["git.test"] },
  })

  await go(riley, "Sessions")
  await riley.getByRole("link", { name: "Start session" }).click()
  const repository = riley.getByRole("combobox", { name: "Git repository" })
  const branch = riley.getByRole("combobox", { name: "Branch" })
  await repository.fill("https://git.test/shop")
  await branch.fill("nxet")
  await riley.getByRole("textbox", { name: "Prompt" }).fill("$ cat README.md\nIt is a shop.")
  await riley.setViewportSize({ width: 1280, height: 900 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/new-session-repository.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  await repository.fill("https://riley:secret@git.test/shop")
  await press(riley, "Start")
  await expect(riley.getByRole("alert")).toContainText("Leave the username and password out of the address.")
  await repository.fill("https://git.test/shop")
  await press(riley, "Start")

  const talk = riley.getByRole("log", { name: "Conversation" })
  await expect(talk.getByText("Cloning the repository")).toBeVisible({ timeout: 30_000 })
  await expect(riley.getByText("git.test/shop, branch nxet")).toBeVisible()
  await riley.waitForTimeout(1000)
  await riley.screenshot({ path: "test-results/session-cloning.png" })
  await swarm.finishClone()
  await expect(talk.getByRole("alert")).toContainText("The repository has no such branch.", { timeout: 30_000 })
  await expect(riley.getByText("Not cloned", { exact: true })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-not-cloned.png" })
  await press(riley, "Try again")
  await expect(talk.getByText("Cloning the repository")).toBeVisible({ timeout: 30_000 })
  await riley.waitForTimeout(1000)
  await swarm.finishClone()
  await expect(talk.getByRole("alert")).toContainText("The repository has no such branch.", { timeout: 30_000 })

  // Without an AI connection, trying again can't help.
  const { pathname } = new URL(riley.url())
  const connection = await riley.evaluate(async (path) => (await (await fetch(`/api${path}`)).json()).aiConnectionId, pathname)
  const set = (id: string) => swarm.database(`UPDATE sessions SET ai_connection_id = ${id} WHERE id = '${pathname.split("/").at(-1)}'`)
  const again = riley.getByRole("button", { name: "Try again" })
  await expect(again).toBeVisible()
  set("NULL")
  await expect(again).toBeHidden({ timeout: 10_000 })
  await expect(riley.getByRole("form", { name: "Choose another AI connection" })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-not-cloned-disconnected.png" })
  set(`'${connection}'`)
  await expect(again).toBeVisible({ timeout: 10_000 })

  // Nothing has to be typed again.
  await riley.getByRole("link", { name: "Start over" }).click()
  await expect(repository).toHaveValue("https://git.test/shop")
  await expect(riley.getByRole("combobox", { name: "Model" })).toHaveValue("test-model")
  await branch.fill("main")
  await press(riley, "Start")
  await expect(talk.getByText("Cloning the repository")).toBeVisible({ timeout: 30_000 })
  await riley.waitForTimeout(1000)
  await swarm.finishClone()
  await choose(talk.getByRole("region", { name: "The agent asks" }), "Allow once")
  await expect(talk.getByRole("article", { name: "Reply" })).toHaveText("It is a shop.", { timeout: 60_000 })
  await talk.getByRole("button", { name: /README/ }).click()
  await expect(talk.getByText("# Shop")).toBeVisible()
  await expect(riley.getByText("Ready", { exact: true })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-from-repository.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.setViewportSize({ width: 1280, height: 720 })
})

/** What OpenCode with our plugin sends. */
async function device(path: string, body?: object, token = "") {
  const response = await fetch(`${swarm.url}/api/device${path}`, {
    method: body ? "POST" : "GET",
    headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
    ...(body ? { body: JSON.stringify(body) } : {}),
  })
  const text = await response.text()
  return { status: response.status, answer: text ? JSON.parse(text) : undefined }
}

/** Connects a device of Riley's without the pages, and returns its token. */
async function connectDevice(name: string): Promise<string> {
  const { answer: started } = await device("/start", { name })
  const allowed = await riley.evaluate(async (code) => {
    const headers = { "content-type": "application/json" }
    const body = JSON.stringify({ code, approve: true })
    return (await fetch("/api/device-requests/answer", { method: "POST", headers, body })).ok
  }, started.code)
  expect(allowed).toBe(true)
  return (await device("/token", { secret: started.secret })).answer.token
}

test("Riley's agent uses a tool of their laptop", async () => {
  const token = await connectDevice("Riley's laptop")
  const opened = randomUUID()
  const tool = (name: string) => ({ name, description: "Does it", input: { type: "object", properties: {} } })
  const address = "https://mcp.example.com"
  const servers = [{ id: randomUUID(), name: "playwright", address, tools: [tool("open"), tool("close")] }]
  expect((await device("/sharing", { window: opened, servers }, token)).status).toBe(204)

  await go(riley, "Sessions")
  await riley.getByRole("link", { name: "Start session" }).click()
  await riley.getByRole("combobox", { name: "Git repository" }).fill("")
  const input = JSON.stringify({ url: "https://example.com", note: "x".repeat(2_500) })
  await riley.getByRole("textbox", { name: "Prompt" }).fill(`shared_playwright_open: ${input}\nIt opened.`)
  await press(riley, "Start")

  // It says where that happens, and what else an answer allows.
  const talk = riley.getByRole("log", { name: "Conversation" })
  const asked = talk.getByRole("region", { name: "The agent asks" })
  await expect(asked).toContainText("The agent wants to use “open” on “Riley's laptop”", { timeout: 60_000 })
  await expect(asked).toContainText("MCP server “playwright” at https://mcp.example.com, which you share from there.")
  await expect(asked).toContainText("can do what you can do at that address. The input is shortened here.")
  await expect(asked).toContainText("https://example.com")
  await expect(asked).toContainText("also allows every tool of “playwright” on “Riley's laptop”, with any input")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/shared-question.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/shared-question-phone.png", fullPage: true })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.setViewportSize({ width: 1280, height: 720 })
  await choose(asked, "Allow for this session")
  let calls: { id: string }[] = []
  while (!calls.length) calls = (await device("/sharing/next", { window: opened, running: [] }, token)).answer.calls
  const result = { content: [{ type: "text", text: "Example Domain" }] }
  expect((await device(`/sharing/results/${calls[0]!.id}`, result, token)).status).toBe(204)
  await expect(talk.getByRole("article", { name: "Reply" })).toHaveText("It opened.", { timeout: 60_000 })
  const { pathname } = new URL(riley.url())

  // Riley can look it up. Alex can't, although they administrate the server.
  await press(riley, "Account: riley")
  await riley.getByRole("menuitem", { name: "Tools you share" }).click()
  await heading(riley, "Tools you share")
  await expect(riley.getByRole("region", { name: "Shared now" })).toContainText("playwright open, close")
  await expect(riley.getByRole("row", { name: /open playwright on Riley's laptop .*For the session Done/ })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/shared-tools.png", fullPage: true })
  const before = alex.url()
  await alex.goto("/shared-tools")
  await expect(alex.getByText("None of your devices shares anything.")).toBeVisible()
  await expect(alex.getByText("Your agents haven't used any of these tools.")).toBeVisible()
  await alex.goto(before)

  expect((await device("/sign-out", {}, token)).status).toBe(204)
  await expect(riley.getByText("None of your devices shares anything.")).toBeVisible({ timeout: 10_000 })
  await riley.goto(pathname)
  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Sessions")
})

test("Riley lets agents work without asking", async () => {
  const means = "It then runs any command in its sandbox by itself, also those of its subagents."
  // Reading it and changing their mind changes nothing.
  await press(riley, "Account: riley")
  await riley.getByRole("menuitem", { name: "How your sessions work" }).click()
  await heading(riley, "How your sessions work")
  const usual = (name: string) => riley.getByRole("radiogroup", { name: "Commands" }).getByRole("radio", { name })
  await expect(usual("Ask first")).toBeChecked()
  await usual("Work without asking").click()
  await expect(dialog(riley)).toContainText(means)
  await expect(dialog(riley).getByRole("button", { name: "Keep asking me" })).toBeFocused()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/without-asking-means.png" })
  await choose(dialog(riley), "Keep asking me")
  await expect(dialog(riley)).toHaveCount(0)
  await expect(usual("Ask first")).toBeChecked()

  await go(riley, "Sessions")
  await riley.getByRole("link", { name: "Start session" }).click()
  await riley.getByRole("combobox", { name: "Git repository" }).fill("")
  await expect(usual("Ask first")).toBeChecked()
  await riley.getByRole("textbox", { name: "Prompt" }).fill("$ echo one\n$ echo two\nBoth ran.")
  await press(riley, "Start")
  const talk = riley.getByRole("log", { name: "Conversation" })
  const asked = talk.getByRole("region", { name: "The agent asks" })
  const replies = talk.getByRole("article", { name: "Reply" })
  await expect(asked).toContainText("echo one", { timeout: 60_000 })
  await choose(asked, "Allow this and everything after it")
  await expect(dialog(riley)).toContainText(means)
  await choose(dialog(riley), "Work without asking")
  await expect(replies).toHaveText("Both ran.", { timeout: 60_000 })
  await expect(asked).toHaveCount(0)
  const how = riley.getByRole("button", { name: /^How this agent works/ })
  await expect(how).toHaveText("Works without asking")
  const { pathname } = new URL(riley.url())
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-without-asking.png" })
  await go(riley, "Sessions")
  await expect(riley.locator(`tr:has(a[href="${pathname}"])`)).toContainText("Works without asking")
  await riley.goto(pathname)

  // Back to asking, and on again without the long text.
  await how.click()
  await riley.getByRole("menuitem", { name: /^Ask first/ }).click()
  await expect(how).toHaveText("Asks first")
  await how.click()
  await riley.getByRole("menuitem", { name: /^Work without asking/ }).click()
  await expect(how).toHaveText("Works without asking")
  await expect(dialog(riley)).toHaveCount(0)

  // The same on a phone, while the agent asks.
  await riley.setViewportSize({ width: 375, height: 700 })
  const fits = async () => {
    await riley.waitForTimeout(300)
    expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  }
  await how.click()
  await riley.getByRole("menuitem", { name: /^Ask first/ }).click()
  await expect(how).toHaveText("Asks first")
  await riley.getByRole("textbox", { name: "Prompt" }).fill("$ echo three\nThree ran.")
  await press(riley, "Send")
  await expect(asked).toContainText("echo three", { timeout: 60_000 })
  await how.click()
  const choice = riley.getByRole("menuitem", { name: /^Work without asking/ })
  await expect(choice).toBeInViewport({ ratio: 1 })
  await fits()
  await riley.screenshot({ path: "test-results/without-asking-phone.png" })
  await choice.click()
  await expect(how).toHaveText("Works without asking")
  await expect(replies.last()).toHaveText("Three ran.", { timeout: 60_000 })

  // The conversation shows what ran without a question, also what a subagent ran. So far, that was only the second command.
  const unasked = riley.getByText("Ran without asking", { exact: true })
  const ran = (command: string) => talk.locator("div", { has: unasked }).filter({ hasText: command }).last()
  await expect(unasked).toHaveCount(1)
  await expect(ran("echo two")).toHaveText(/echo two.*Ran without asking$/s)
  await riley.getByRole("textbox", { name: "Prompt" }).fill("$ echo four\n@ $ echo five\nAll ran.")
  await press(riley, "Send")
  await expect(replies.filter({ hasText: "All ran." })).toBeVisible({ timeout: 60_000 })
  await expect(unasked).toHaveCount(3, { timeout: 60_000 })
  await expect(ran("echo four")).toHaveText(/echo four.*Ran without asking$/s)
  await expect(ran("echo five")).toHaveText(/^Subagent: .*echo five.*Ran without asking$/s)
  await fits()
  await riley.screenshot({ path: "test-results/ran-without-asking-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/ran-without-asking.png" })

  // Now they want it for all new ones.
  await how.click()
  await riley.getByRole("menuitem", { name: "Change your default" }).click()
  await usual("Work without asking").click()
  await expect(usual("Work without asking")).toBeChecked()
  await riley.goto("/sessions/new")
  await expect(usual("Work without asking")).toBeChecked()
  await riley.screenshot({ path: "test-results/new-session-without-asking.png", fullPage: true })

  // Alex turns it off for the machine, which counts for everyone at once.
  const before = alex.url()
  await alex.goto("/hosts")
  await alex.getByRole("link", { name: "Home server", exact: true }).click()
  await alex.getByRole("link", { name: "Linux containers", exact: true }).click()
  const allowed = alex.getByRole("switch", { name: "Let agents work without asking" })
  await expect(allowed).toBeChecked()
  await turn(allowed)
  await expect(allowed).not.toBeChecked()
  await riley.goto(pathname)
  const off = "An administrator turned off working without asking on this machine."
  await expect(how).toHaveText("Asks first")
  await expect(riley.getByRole("note").filter({ hasText: off })).toBeVisible()
  await how.click()
  await expect(riley.getByRole("menuitem", { name: /^Work without asking/ })).toBeDisabled()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-may-not.png" })
  await riley.goto("/sessions/new")
  await expect(usual("Work without asking")).toBeDisabled()
  await expect(usual("Ask first")).toBeChecked()

  // Allowed again, it still asks until Riley says otherwise.
  await turn(allowed)
  await expect(allowed).toBeChecked()
  await riley.goto(pathname)
  await expect(how).toHaveText("Asks first")

  // Later tests start as before.
  await alex.goto(before)
  await riley.goto("/new-sessions")
  await usual("Ask first").click()
  await expect(usual("Ask first")).toBeChecked()
  await riley.goto(pathname)
  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Sessions")
})

test("Riley sees that an agent has worked for hours, and chooses when to hear of that", async () => {
  await go(riley, "Sessions")
  await riley.getByRole("link", { name: "Start session" }).click()
  await riley.getByRole("combobox", { name: "Git repository" }).fill("")
  await riley.getByRole("textbox", { name: "Prompt" }).fill("Half ... of it")
  await press(riley, "Start")
  const replies = riley.getByRole("log", { name: "Conversation" }).getByRole("article", { name: "Reply" })
  await expect(replies).toHaveText("Half", { timeout: 60_000 })
  const line = riley.getByRole("note").filter({ hasText: "worked for" })
  await expect(line).toHaveCount(0)
  const { pathname } = new URL(riley.url())
  swarm.hasWorked(4, pathname.split("/").at(-1))
  await expect(line).toContainText("The agent has worked for 4 hours without you.", { timeout: 20_000 })
  await expect(riley.getByRole("button", { name: "Stop" })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-long-work.png" })
  await go(riley, "Sessions")
  const row = riley.locator(`tr:has(a[href="${pathname}"])`)
  await expect(row).toContainText("Has worked for 4 hours")
  await riley.screenshot({ path: "test-results/sessions-long-work.png" })

  await riley.goto(pathname)
  await line.getByRole("link", { name: "Choose when you hear of that" }).click()
  await heading(riley, "How your sessions work")
  const after = riley.getByRole("combobox", { name: "Tell me when an agent works for long" })
  await expect(after).toHaveValue("After 4 hours")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/how-sessions-work.png", fullPage: true })
  for (const choice of ["Never", "After an hour", "After 4 hours"]) {
    await after.click()
    await riley.getByRole("option", { name: choice, exact: true }).click()
    await expect(after).toHaveValue(choice)
    await riley.reload()
    await expect(after).toHaveValue(choice)
  }

  await riley.goto(pathname)
  await press(riley, "Stop")
  await expect(line).toHaveCount(0)
  swarm.finishReply()
  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Sessions")
})

test("Riley approves a plan for two agents, and ends it", async () => {
  const token = await connectDevice("Riley's laptop")
  const mine = async (path: string, name: string) => {
    const all: { id: string; name: string }[] = (await device(path, undefined, token)).answer
    return all.find((one) => one.name === name)!.id
  }
  // Only one more may run there otherwise.
  await changeMachine({ limits: { maxRunning: 4 } })
  const own = { machineId: await mine("/machines", "Linux containers"), aiConnectionId: await mine("/ai-connections", "Work"), model: "test-model" }
  const tasks = [
    { ...own, title: "Fix the parser", brief: "Old text" },
    { ...own, title: "Write the tests", brief: "$ echo tested > tests.txt\nThe tests are done." },
  ]
  const { answer: proposed } = await device("/delegations", { id: randomUUID(), chat: "ses_local", tasks }, token)

  // The page of sessions says that it waits.
  await go(riley, "Sessions")
  const waits = riley.getByRole("region", { name: "Plan for 2 agents waits for your approval" })
  await waits.getByRole("link", { name: "Read it" }).click()
  await heading(riley, "Plan for 2 agents")
  const parser = riley.getByRole("region", { name: "Fix the parser" })
  await expect(parser.getByText("Old text")).toBeVisible()
  const approve = riley.getByRole("button", { name: "Approve and start" })
  await expect(approve).toBeEnabled()

  // It changes while Riley reads it. What nobody could see otherwise shows, and markup is only text.
  tasks[0]!.brief = "The parser is **fixed**. <img src=x>\u202e\u200b"
  const change = { id: randomUUID(), delegationId: proposed.id, chat: "ses_local", tasks }
  expect((await device("/delegations", change, token)).answer.version).toBe(2)
  await expect(riley.getByRole("alert")).toContainText("This plan was just changed", { timeout: 10_000 })
  await expect(approve).toBeDisabled()
  await expect(parser.getByText("The parser is **fixed**. <img src=x>⟨U+202E⟩⟨U+200B⟩", { exact: true })).toBeVisible()
  // By its element, because the arrow of a list counts as a picture too.
  await expect(parser.locator("img")).toHaveCount(0)
  await expect(parser.getByText("test-model from “Work”")).toBeVisible()
  await expect(approve).toBeEnabled()
  await riley.screenshot({ path: "test-results/plan.png", fullPage: true })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/plan-phone.png", fullPage: true })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.setViewportSize({ width: 1280, height: 720 })

  // Riley chooses for each agent whether it asks, and reads what that means before they approve.
  const decide = riley.getByRole("region", { name: "Approve this plan?" })
  await expect(decide).toContainText("They still ask you before they run commands.")
  const asks = riley.getByRole("combobox", { name: "Commands of Fix the parser" })
  await expect(asks).toHaveValue("Asks first")
  await asks.click()
  await riley.getByRole("option", { name: "Runs them without asking" }).click()
  await expect(decide.getByRole("alert")).toContainText("Without asking: “Fix the parser”")
  await expect(decide.getByRole("alert")).toContainText("It then runs any command in its sandbox by itself")
  await expect(decide).not.toContainText("They still ask you")
  await riley.screenshot({ path: "test-results/plan-without-asking.png", fullPage: true })

  await riley.getByRole("textbox", { name: "Hours" }).fill("2")
  await approve.click()
  const runs = riley.getByRole("region", { name: "This plan runs" })
  await expect(runs).toContainText("Ends by itself")
  await expect(runs).toContainText("0 of 30 sent")
  const tests = riley.getByRole("region", { name: "Write the tests" })
  await expect(tests.getByText("Needs your answer")).toBeVisible({ timeout: 60_000 })
  await expect(parser.getByRole("row", { name: "Commands Runs them without asking" })).toBeVisible()
  await expect(tests.getByRole("row", { name: "Commands Asks first" })).toBeVisible()
  await riley.screenshot({ path: "test-results/plan-runs.png", fullPage: true })
  // One that has to wait says why.
  await riley.route("**/api/delegations/*", async (route) => {
    const plan = await (await route.fetch()).json()
    plan.tasks[1].session.problem = "This machine is full right now."
    await route.fulfill({ json: plan })
  })
  await expect(tests.getByText("This machine is full right now.")).toBeVisible({ timeout: 10_000 })
  await riley.unrouteAll({ behavior: "ignoreErrors" })
  // Waking up is no problem, and says the same as in its session.
  const waking = "Your sandbox is waking up. Your prompt starts by itself."
  await riley.route("**/api/delegations/*", async (route) => {
    const plan = await (await route.fetch()).json()
    Object.assign(plan.tasks[1].session, { state: "starting", sandboxState: "waking", sandboxNote: waking })
    await route.fulfill({ json: plan })
  })
  await expect(tests.getByRole("note")).toHaveText(waking, { timeout: 10_000 })
  await expect(tests.getByRole("alert")).toHaveCount(0)
  await riley.screenshot({ path: "test-results/plan-waking.png", fullPage: true })
  await riley.unrouteAll({ behavior: "ignoreErrors" })
  await expect(tests.getByRole("note")).toHaveCount(0)
  await expect(tests.getByText("This machine is full right now.")).toHaveCount(0)

  // A session leads back to it. One that Riley stops says so there, and the plan goes on.
  await tests.getByRole("link", { name: "Open its session" }).click()
  // Everywhere with the name from the plan. The stand-in for the AI would call it something else.
  await heading(riley, "Write the tests")
  await riley.getByRole("link", { name: "Sessions" }).first().click()
  await expect(riley.getByRole("link", { name: "Fix the parser", exact: true })).toBeVisible()
  await riley.screenshot({ path: "test-results/plan-sessions.png", fullPage: true })
  await riley.getByRole("link", { name: "Write the tests", exact: true }).click()
  await heading(riley, "Write the tests")
  await press(riley, "Stop")
  await expect(riley.getByRole("note")).toHaveText("You stopped this agent. It goes on once you write to it.", { timeout: 20_000 })
  // What another agent of the plan wrote doesn't look like Riley's.
  const session = riley.url().split("/").at(-1)
  const message = JSON.stringify({
    type: "prompt",
    id: "msg_from_another",
    text: "[Message 1 from another agent.]",
    message: { from: "Fix the parser", text: "Use 1f3a, it has the fix." },
  })
  swarm.database(
    `INSERT INTO session_entries (session_id, number, entry)
     SELECT session_id, max(number) + 1, '${message}' FROM session_entries WHERE session_id = '${session}' GROUP BY session_id`,
  )
  await riley.reload()
  const arrived = riley.getByRole("article", { name: "Message from another agent" })
  await expect(arrived).toContainText("From the agent for “Fix the parser”")
  await expect(arrived).toContainText("Use 1f3a, it has the fix.")
  await expect(riley.getByRole("article", { name: "Your prompt" })).toHaveCount(1)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/plan-message.png", fullPage: true })
  await riley.getByRole("link", { name: "Part of a plan for agents" }).click()
  await expect(tests.getByRole("note")).toHaveText("You stopped this agent. It goes on once you write to it.")
  await expect(tests.getByRole("alert")).toHaveCount(0)
  await expect(runs).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/plan-stopped.png", fullPage: true })
  await press(riley, "End the plan")
  await choose(dialog(riley), "End the plan")
  await expect(riley.getByRole("region", { name: "This plan has ended" })).toContainText("You ended it.")
  await expect(tests.getByText("Needs your answer")).toHaveCount(0)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/plan-ended.png", fullPage: true })
  await riley.getByRole("link", { name: "Plans for agents" }).click()
  await expect(riley.getByRole("row", { name: /Plan for 2 agents Fix the parser, Write the tests Ended/ })).toBeVisible()

  // Later tests start without these sessions.
  const deleted = await riley.evaluate(async () => {
    const all: { id: string; delegation: string | null }[] = await (await fetch("/api/sessions")).json()
    const own = all.filter(({ delegation }) => delegation)
    return Promise.all(own.map(async ({ id }) => (await fetch(`/api/sessions/${id}`, { method: "DELETE" })).status))
  })
  expect(deleted).toEqual([204, 204])
  await changeMachine({ limits: { maxRunning: 3 } })
  expect((await device("/sign-out", {}, token)).status).toBe(204)
})

test("Riley sets up a machine, works there and resets it", async () => {
  await go(riley, "Machines")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/set-up.png" })
  await press(riley, "Set up Linux containers")
  const own = riley.getByRole("region", { name: "Your sandbox" })
  await expect(own.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })
  await riley.screenshot({ path: "test-results/set-up-done.png" })
  // They can have more, and choose where a session works.
  await press(riley, "Add another")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/add-another.png" })
  await fill(riley, "Name", "Games", "Add sandbox")
  const several = riley.getByRole("region", { name: "Your sandboxes" })
  await expect(several.getByRole("row", { name: /Games/ })).toBeVisible()
  await riley.getByRole("link", { name: "Start session" }).click()
  await expect(riley.getByRole("radio", { name: "Personal sandbox" })).toBeChecked()
  await riley.getByRole("radio", { name: "Games" }).check()
  await riley.screenshot({ path: "test-results/choose-sandbox.png", fullPage: true })
  await riley.goBack()
  await several.getByRole("link", { name: "Games" }).click()
  await heading(riley, "Games")
  await press(riley, "Delete")
  await expect(dialog(riley)).toContainText("No session works in it.", { timeout: 30_000 })
  await choose(dialog(riley), "Delete")
  await expect(own).toBeVisible({ timeout: 30_000 })

  const start = async (prompt: string, repository = "") => {
    await go(riley, "Sessions")
    await riley.getByRole("link", { name: "Start session" }).click()
    await expect(riley.getByRole("radio", { name: "Your sandbox" })).toBeChecked()
    await expect(riley.getByText("its code can still reach the files and sign-ins of your other sessions")).toBeVisible()
    await riley.getByRole("combobox", { name: "Git repository" }).fill(repository)
    await riley.getByRole("textbox", { name: "Prompt" }).fill(prompt)
    if (repository) {
      await riley.setViewportSize({ width: 1280, height: 1000 })
      await riley.waitForTimeout(300)
      await riley.screenshot({ path: "test-results/new-session-sandbox.png" })
      await riley.setViewportSize({ width: 1280, height: 720 })
    }
    await press(riley, "Start")
    const talk = riley.getByRole("log", { name: "Conversation" })
    if (repository) {
      await expect(talk.getByText("Cloning the repository")).toBeVisible({ timeout: 30_000 })
      await riley.waitForTimeout(1000)
      await swarm.finishClone()
    }
    await choose(talk.getByRole("region", { name: "The agent asks" }), "Allow once")
    await expect(talk.getByRole("article", { name: "Reply" })).toHaveText(prompt.split("\n").at(-1)!, { timeout: 60_000 })
    return new URL(riley.url()).pathname
  }
  swarm.title = "Shopping list"
  const notes = await start("$ echo buy fish > notes.txt\nI wrote that down.")
  await heading(riley, "Shopping list")
  swarm.title = "Name of the shop"
  const commit = "git -c user.name=Riley -c user.email=riley@swarm.test commit -qam Rename"
  await start(`$ echo Fish > README.md; ${commit}; touch more.txt\nI renamed the shop.`, "https://git.test/shop")
  // It shows this session's own folder, and where that is.
  await riley.getByRole("link", { name: "Files", exact: true }).click()
  await expect(riley.getByRole("table", { name: "Files" }).getByRole("link")).toHaveText(["README.md", "more.txt"])
  await expect(riley.getByText(/hidden file.*can contain saved logins/)).toBeVisible()
  await riley.getByRole("navigation", { name: "Folder" }).getByRole("link", { name: "workspace" }).click()
  await expect(riley.getByText(/^Session: /)).toHaveCount(2)
  await riley.screenshot({ path: "test-results/files-personal.png" })
  await riley.getByRole("link", { name: "Back to the session" }).click()
  const inside = riley.getByRole("link", { name: "Open its sandbox" })
  const old = await inside.getAttribute("href")
  await heading(riley, "Name of the shop")
  // A terminal starts where this session works, and not next to the others.
  const folder = `/workspace/${new URL(riley.url()).pathname.split("/").at(-1)}`
  await riley.getByRole("link", { name: "Open a terminal" }).click()
  await expect(riley.getByRole("region", { name: "Terminal", exact: true })).toContainText(folder, { timeout: 15_000 })
  swarm.title = "Opening hours"
  const hours = await start("$ date\nWe open at nine.")
  await heading(riley, "Opening hours")
  swarm.title = "Checking the kernel"

  await riley.getByRole("textbox", { name: "Prompt" }).fill("On Sundays ... we stay closed.")
  await press(riley, "Send")
  await expect(riley.getByText("Working", { exact: true }).first()).toBeVisible()

  // One that isn't trusted gets its own. The machine is full, which the shared one survives.
  await go(riley, "Sessions")
  await riley.getByRole("link", { name: "Start session" }).click()
  await riley.getByRole("radio", { name: "A new sandbox" }).check()
  await expect(riley.getByRole("alert")).toContainText("This machine has reached its running sandbox limit.")
  await expect(riley.getByRole("alert")).toContainText("goes on by itself")
  await riley.getByRole("textbox", { name: "Prompt" }).fill("On my own.")
  await riley.evaluate(() => window.scrollTo(0, 0))
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/has-to-wait.png", fullPage: true })
  await press(riley, "Start")
  await expect(inside).toBeVisible()
  const waits = riley.getByRole("log", { name: "Conversation" }).getByRole("alert")
  await expect(waits).toContainText("This machine is full right now.")
  // Room on the machine isn't enough for Riley, who already runs as many as they may.
  const settings = `/api${new URL(alex.url()).pathname}`
  const share = async (shares: object) => {
    const headers = { "sec-fetch-site": "same-origin" }
    expect((await alex.request.patch(settings, { data: { shares }, headers })).ok()).toBe(true)
  }
  // Two administrators have the form open at the same time, and both changes stay.
  const other = await alex.context().newPage()
  await other.goto(alex.url())
  await press(other, "Change limits")
  await press(alex, "Change limits")
  await fill(other, "Each person's running ones", "3", "Save")
  await expect(dialog(other)).toHaveCount(0)
  await fill(alex, "Running sandboxes", "6", "Save")
  await expect(alex.getByText("100 sandboxes, 3 running at once")).toBeVisible()
  await expect(alex.getByText(/ of 6, \d free/)).toBeVisible()
  await other.close()
  await expect(waits).toContainText("You already run as many sandboxes on this machine as you may.", { timeout: 20_000 })
  await expect(waits.getByRole("button", { name: "Stop Personal sandbox" })).toBeVisible()
  // It says whose work that would interrupt.
  await expect(waits.getByText("Opening hours, Name of the shop and 1 more")).toBeVisible()
  await expect(waits.getByText("Agent at work")).toHaveCount(1)
  const description = /^Opening hours, Name of the shop and 1 more ?Agent at work$/
  await expect(waits.getByRole("button", { name: "Stop Personal sandbox" })).toHaveAccessibleDescription(description)
  await riley.screenshot({ path: "test-results/session-waits.png", fullPage: true })
  swarm.finishReply()
  await expect(waits.getByText("Agent at work")).toHaveCount(0, { timeout: 20_000 })
  const deleted = await riley.request.delete(`/api${hours}`, { headers: { "sec-fetch-site": "same-origin" } })
  expect(deleted.ok()).toBe(true)
  await waits.getByRole("button", { name: /^Stop (?!Personal)/ }).first().click()
  expect(await inside.getAttribute("href")).not.toBe(old)
  await expect(riley.getByRole("article", { name: "Reply" })).toHaveText("On my own.", { timeout: 60_000 })
  await share(swarm.shares)

  await go(riley, "Machines")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  // The machine's page says the same about each sandbox.
  await expect(own.getByRole("row", { name: /Personal sandbox/ })).toContainText("Name of the shop and Shopping list")
  const others = riley.getByRole("region", { name: "Other sandboxes" })
  await expect(others.getByRole("row", { name: /Session sandbox/ }).first()).toContainText("Checking the kernel", { timeout: 20_000 })
  await expect(riley.getByText("Agent at work")).toHaveCount(0)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/machine-sessions.png", fullPage: true })
  // One for a single session only makes room, and can be kept running too.
  await others.getByRole("link", { name: "Session sandbox" }).first().click()
  await expect(riley.getByText("Goes to sleep only if another session of yours needs its place, after 2 minutes.")).toBeVisible()
  await riley.screenshot({ path: "test-results/separate-sandbox.png", fullPage: true })
  await press(riley, "Keep running")
  await riley.getByRole("menuitem", { name: "For 4 hours" }).click()
  await expect(riley.getByText("Keeps running until")).toBeVisible()
  await press(riley, "Let it sleep")
  await expect(riley.getByRole("button", { name: "Keep running" })).toBeVisible()
  // As the server says it once another session needed its place.
  const separate = `**/api/sandboxes/${new URL(riley.url()).pathname.split("/").at(-1)}`
  await riley.route(separate, async (route) => {
    const response = await route.fetch()
    const sleptBecause = "It went to sleep because “Shopping list” needed its place."
    await route.fulfill({ response, json: { ...(await response.json()), state: "asleep", sleptBecause } })
  })
  await riley.reload()
  await expect(
    riley.getByText("It went to sleep because “Shopping list” needed its place. Its files are safe, and it wakes up once you use it."),
  ).toBeVisible()
  await riley.screenshot({ path: "test-results/made-room.png", fullPage: true })
  await riley.unroute(separate)
  await riley.goBack()
  // Nobody can look into it while it is stopped, but starting it helps.
  await press(riley, "Stop Personal sandbox")
  await expect(dialog(riley)).toContainText("for all your sessions in it")
  await choose(dialog(riley), "Stop")
  await expect(own.getByText("Stopped", { exact: true })).toBeVisible({ timeout: 30_000 })
  await press(riley, "Reset Personal sandbox")
  await expect(dialog(riley)).toContainText("Start it first to see what isn't saved.", { timeout: 30_000 })
  await expect(dialog(riley).getByRole("cell", { name: "Unknown" })).toHaveCount(2)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/reset-stopped.png" })
  await choose(dialog(riley), "Cancel")
  await press(riley, "Start Personal sandbox")
  await expect(own.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })

  // Nobody uses it for an hour, but Riley wants something to go on in there.
  const machinePage = riley.url()
  const passHour = () =>
    swarm.database(`UPDATE sandboxes SET used_at = used_at - interval '1 hour';
      UPDATE sessions SET active_at = active_at - interval '1 hour'`)
  await own.getByRole("link", { name: "Personal sandbox" }).click()
  await expect(riley.getByText("Goes to sleep after 45 minutes")).toBeVisible()
  await press(riley, "Keep running")
  await riley.getByRole("menuitem", { name: "For 4 hours" }).click()
  await expect(riley.getByText("Keeps running until")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/sandbox-kept-running.png" })
  passHour()
  await riley.waitForTimeout(4000)
  await expect(riley.getByText("Running", { exact: true })).toBeVisible()
  await press(riley, "Let it sleep")
  await expect(riley.getByText("Goes to sleep after 45 minutes")).toBeVisible()
  await riley.getByRole("textbox", { name: "Command" }).fill("sleep 98765 >/dev/null 2>&1 &")
  await riley.getByRole("textbox", { name: "Command" }).press("Enter")
  await expect(riley.getByRole("article", { name: "sleep 98765" })).toContainText("Done")
  passHour()
  await expect(riley.getByText("Asleep", { exact: true })).toBeVisible({ timeout: 30_000 })
  await expect(riley.getByRole("button", { name: "Keep running" })).toHaveCount(0)
  const ended = "These ended when it fell asleep: sleep."
  await expect(riley.getByText(ended)).toBeVisible()
  await riley.screenshot({ path: "test-results/sandbox-asleep.png" })
  await riley.goto(notes)
  await expect(riley.getByRole("note")).toHaveText(`Your sandbox is asleep. Its files are safe. Your next prompt wakes it up. ${ended}`)
  await expect(riley.getByText("Asleep", { exact: true })).toBeVisible()
  await riley.screenshot({ path: "test-results/session-asleep.png" })
  // The conversation still says it once the sandbox runs.
  await riley.getByRole("textbox", { name: "Prompt" }).fill("Good morning.")
  await press(riley, "Send")
  const talk = riley.getByRole("log", { name: "Conversation" })
  await expect(talk.getByRole("article", { name: "Reply" }).last()).toHaveText("Good morning.", { timeout: 60_000 })
  await expect(riley.getByRole("note")).toHaveCount(0, { timeout: 20_000 })
  const woke = `Your sandbox was asleep. It wakes up first, and then the agent starts by itself. ${ended}`
  await expect(talk.getByText(woke, { exact: true })).toHaveCount(1)
  await riley.screenshot({ path: "test-results/session-woke-up.png" })
  passHour()
  await expect(riley.getByText("Asleep", { exact: true })).toBeVisible({ timeout: 30_000 })
  // Looking at its files wakes it up, and so does opening a terminal.
  await riley.getByRole("link", { name: "Files", exact: true }).click()
  await expect(riley.getByRole("table", { name: "Files" }).getByRole("link")).toHaveText(["notes.txt"], { timeout: 45_000 })
  // Otherwise this still sees below that it was asleep before.
  await expect(riley.getByText(/^This sandbox is (asleep|waking up)\./)).toHaveCount(0, { timeout: 30_000 })
  passHour()
  await expect(riley.getByText("This sandbox is asleep. It wakes up once you open something here.")).toBeVisible({ timeout: 30_000 })
  await riley.screenshot({ path: "test-results/files-asleep.png" })
  await riley.goto(notes)
  await riley.getByRole("link", { name: "Open a terminal" }).click()
  // Too short to see if Docker is quick.
  const prompted = riley.getByRole("region", { name: "Terminal", exact: true }).filter({ hasText: "/workspace/" })
  await expect(riley.getByText("Your sandbox is waking up.").or(prompted)).toBeVisible({ timeout: 45_000 })
  await riley.screenshot({ path: "test-results/terminal-waking.png" })
  await expect(riley.getByRole("region", { name: "Terminal", exact: true })).toContainText("/workspace/", { timeout: 45_000 })
  await press(riley, "Close")
  await expect(riley.getByText("No terminal is open.")).toBeVisible()
  await riley.goto(machinePage)
  passHour()
  await press(riley, "Wake up Personal sandbox")
  await expect(own.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })
  await press(riley, "Reset Personal sandbox")
  await expect(dialog(riley)).toContainText("also those that Git ignores, such as .env")
  await expect(dialog(riley)).toContainText("such as sign-ins, installed tools, system packages and settings")
  const lost = dialog(riley).getByRole("row")
  await expect(lost).toHaveCount(3, { timeout: 30_000 })
  // The one that woke the sandbox up was used last.
  await expect(lost.nth(1)).toContainText("Shopping list1 file not committed")
  await expect(lost.nth(2)).toContainText("1 file not committed, 1 commit not pushed")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/reset.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.screenshot({ path: "test-results/reset-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  await choose(dialog(riley), "Reset")
  await expect(dialog(riley)).toHaveCount(0)
  await expect(own.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })
  const now = own.getByRole("link", { name: "Personal sandbox" })
  expect(await now.getAttribute("href")).not.toBe(old)
  await riley.goto(notes)
  await expect(riley.getByText("Its sandbox was reset or deleted")).toBeVisible()
  await expect(riley.getByRole("article", { name: "Reply" })).toHaveText(["I wrote that down.", "Good morning."])
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-after-reset.png" })

  await go(riley, "Machines")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await now.click()
  await press(riley, "Delete")
  await expect(dialog(riley)).toContainText("No session works in it.")
  await choose(dialog(riley), "Delete")
  await heading(riley, "Linux containers")
  await expect(riley.getByRole("button", { name: "Set up Linux containers" })).toBeVisible({ timeout: 30_000 })
})

/** A switch takes nothing until the server has answered the last change, and press() doesn't wait for that. */
async function turn(one: Locator) {
  await expect(one).toBeEnabled()
  await one.press("Space")
}

test("Riley connects GitHub once for all sandboxes", async () => {
  await press(riley, "Set up Linux containers")
  const own = riley.getByRole("region", { name: "Your sandbox" })
  await expect(own.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })
  await press(riley, "Account: riley")
  await riley.getByRole("menuitem", { name: "Git connections" }).click()
  await heading(riley, "Git connections")
  await expect(riley.getByText("every repository of your account")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-connect.png", fullPage: true })

  // GitHub says no, then Riley cancels, and then another account is signed in there.
  await press(riley, "Connect GitHub")
  const code = riley.getByLabel("Code", { exact: true })
  await expect(code).toHaveText(/^ABCD-\d{4}$/)
  await expect(riley.getByRole("link", { name: "Open GitHub" })).toHaveAttribute("href", "https://github.com/login/device")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-code.png", fullPage: true })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.screenshot({ path: "test-results/git-code-phone.png", fullPage: true })
  await riley.setViewportSize({ width: 1280, height: 720 })
  swarm.enterCode(undefined)
  await expect(riley.getByRole("alert")).toContainText("You said no at GitHub, so nothing was connected.")
  await press(riley, "Get a new code")
  await press(riley, "Cancel")
  await press(riley, "Connect GitHub")
  await expect(code).toBeVisible()
  swarm.enterCode("riley-work")
  const question = riley.getByRole("region", { name: "Is this your account?" })
  await expect(question.getByRole("link", { name: "riley-work" })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-yours.png", fullPage: true })
  await press(riley, "No, disconnect it")
  await expect(question).toHaveCount(0)

  // An older connection, which has an app of its own.
  await riley.evaluate(async () => {
    const asked = { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ personal: true }) }
    const { address, manifest } = await (await fetch("/api/git-connections", asked)).json()
    const form = Object.assign(document.createElement("form"), { method: "post", action: address })
    form.append(Object.assign(document.createElement("input"), { name: "manifest", value: manifest }))
    document.body.append(form)
    form.submit()
  })
  for (const page of ["Create GitHub App", "Authorize", "Install"]) {
    await heading(riley, page)
    await riley.getByRole("link", { name: "Go on" }).click()
  }
  await heading(riley, "Git connections")
  const reach = riley.getByRole("region", { name: "What riley-example reaches" })
  await expect(reach.getByText("Only chosen repositories of riley-example. It can't change workflows.")).toBeVisible()
  await expect(riley.getByText("Riley Example <583+riley-example@users.noreply.github.com>")).toBeVisible()
  await press(riley, "Change")
  await dialog(riley).getByLabel("Name").fill("Riley")
  await fill(riley, "Email", "riley", "Save")
  await expect(dialog(riley).getByRole("alert")).toHaveText("Enter an email address for your commits.")
  await fill(riley, "Email", "riley@swarm.test", "Save")
  await expect(riley.getByText("Riley <riley@swarm.test>")).toBeVisible()

  // With a code, the same account reaches everything, and keeps what Riley chose.
  await expect(riley.getByText("Connect again to reach everything")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-older.png", fullPage: true })
  await press(riley, "Connect again")
  await expect(code).toBeVisible()
  swarm.enterCode("riley-example")
  await expect(riley.getByRole("status").filter({ hasText: "You don't need the old app any more" })).toBeVisible()
  await expect(riley.getByText("Connect again to reach everything")).toHaveCount(0)
  await expect(question).toHaveCount(0)
  await expect(reach.getByText("3 repositories of riley-example, greenhouse.")).toBeVisible()
  await expect(reach.getByRole("link", { name: "riley-example/shop" })).toBeVisible()
  await expect(riley.getByText("Riley <riley@swarm.test>")).toBeVisible()

  // The personal one has it. Riley turns it off there, and on again on its own page.
  const mine = riley.getByRole("switch", { name: "Your sandbox on Linux containers" })
  await expect(mine).toBeChecked()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-connection.png", fullPage: true })
  await turn(mine)
  await expect(mine).not.toBeChecked()
  await expect(riley.getByRole("switch", { name: "All my personal sandboxes" })).toBeChecked()
  await go(riley, "Machines")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await riley.getByRole("link", { name: "Personal sandbox" }).click()
  const here = riley.getByRole("switch", { name: "Let this sandbox use GitHub" })
  await expect(here).not.toBeChecked()
  await turn(here)
  await expect(riley.getByText("Any code in here can use every repository that riley-example reaches.")).toBeVisible()
  // An earlier test took nearly all sites off the list.
  const note = riley.getByRole("note")
  await expect(note).toContainText("gh doesn't work here, because sandboxes on this machine may not connect to api.github.com.")
  await riley.screenshot({ path: "test-results/git-sandbox.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.screenshot({ path: "test-results/git-sandbox-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  await turn(here)
  await expect(here).not.toBeChecked()
  await expect(note).toHaveCount(0)
  await turn(here)
  await expect(note).toBeVisible()
  for (const [site, count] of [["*.github.com", 0], ["api.github.com:8443", 1], ["api.github.com", 0]] as const) {
    await changeMachine({ network: { network: "proxy", publicInternet: false, destinations: ["git.test", site] } })
    await riley.reload()
    await expect(here).toBeChecked()
    await expect(note).toHaveCount(count)
  }
  // With the normal network, once this sandbox really has it.
  await changeMachine({ network: { network: "proxy", publicInternet: false, destinations: ["git.test"] } })
  await changeMachine({ network: { network: "normal" } })
  await riley.reload()
  await expect(riley.getByText("Still through the proxy. Stop and start it to use the normal network.")).toBeVisible()
  await expect(note).toBeVisible()
  await riley.getByRole("button", { name: /^Stop / }).click()
  await choose(dialog(riley), "Stop")
  await riley.getByRole("button", { name: /^Start / }).click()
  await expect(riley.getByRole("cell", { name: "Normal network" })).toBeVisible({ timeout: 30_000 })
  // The host first checks its network, for which it takes up to a minute.
  await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 90_000 })
  await expect(here).toBeChecked()
  await expect(note).toHaveCount(0)
  await changeMachine({ network: { network: "proxy", publicInternet: false, destinations: ["git.test", "api.github.com"] } })
  await expect(riley.getByText("Through the proxy, only to approved destinations")).toBeVisible({ timeout: 30_000 })
  await expect(riley.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })

  // A new session can start from one of the repositories.
  await riley.goto("/sessions/new")
  await riley.getByRole("radio", { name: "A new sandbox" }).check()
  await expect(riley.getByRole("checkbox", { name: "The new sandbox may use my GitHub connection" })).not.toBeChecked()
  await riley.getByRole("combobox", { name: "Git repository" }).fill("diary")
  await riley.getByRole("option", { name: "riley-example/diary Private" }).click()
  await expect(riley.getByRole("combobox", { name: "Git repository" })).toHaveValue("https://github.com/riley-example/diary")
  await riley.screenshot({ path: "test-results/git-new-session.png", fullPage: true })

  // A second account. The page only asks which one if both fit.
  await riley.goto("/git")
  await press(riley, "Connect another account")
  await expect(code).toBeVisible()
  swarm.enterCode("riley-work")
  await question.getByRole("checkbox", { name: "All my personal sandboxes" }).uncheck()
  await press(riley, "Yes, use it")
  await expect(riley.getByRole("switch", { name: "Your sandbox on Linux containers, as riley-work" })).not.toBeChecked()
  await expect(riley.getByRole("switch", { name: "Your sandbox on Linux containers, as riley-example" })).toBeChecked()
  await expect(riley.getByRole("region", { name: "riley-example", exact: true })).toContainText("Usual account")
  await press(riley, "Make riley-work the usual account")
  await expect(riley.getByRole("region", { name: "riley-work", exact: true })).toContainText("Usual account")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-two.png", fullPage: true })
  await riley.goto("/sessions/new")
  await riley.getByRole("radio", { name: "A new sandbox" }).check()
  const account = riley.getByRole("combobox", { name: "GitHub account" })
  await riley.getByRole("combobox", { name: "Git repository" }).fill("https://github.com/greenhouse/tomatoes")
  await riley.getByRole("checkbox", { name: "The new sandbox may use my GitHub connection" }).check()
  await expect(riley.getByText("every repository that riley-work reaches")).toBeVisible()
  await expect(account).toHaveCount(0)
  await riley.getByRole("combobox", { name: "Git repository" }).fill("https://github.com/greenhouse/seeds")
  await expect(riley.getByText("Several of your accounts reach this repository.")).toBeVisible()
  await account.click()
  await riley.getByRole("option", { name: "riley-example" }).click()
  await expect(riley.getByText("every repository that riley-example reaches")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-which.png", fullPage: true })
  await riley.goto("/git")
  await press(riley, "Disconnect riley-work")
  await choose(dialog(riley), "Disconnect")
  await expect(dialog(riley).getByRole("alert")).toHaveText("The login doesn't work any more.")
  await riley.keyboard.press("Escape")
  await expect(riley.getByRole("region", { name: "riley-work", exact: true })).toHaveCount(0)

  // While GitHub isn't answering, whoever had the login may still have a copy. That is as true
  // after turning something on.
  swarm.gitHubIsDown = true
  swarm.database(
    "INSERT INTO git_given SELECT c.id, s.id FROM git_connections c JOIN sandboxes s USING (owner_id) WHERE s.wanted <> 'deleted'",
  )
  await riley.goto("/git")
  const warned = riley.getByRole("alert").filter({ hasText: "An earlier login may still work" })
  await turn(mine)
  await expect(mine).not.toBeChecked()
  await expect(warned).toHaveCount(1)
  await turn(mine)
  await expect(mine).toBeChecked()
  await expect(warned).toHaveCount(2)

  // On a phone.
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.goto("/git")
  await expect(reach.getByRole("alert")).toContainText("GitHub isn't answering", { timeout: 15_000 })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-phone.png", fullPage: true })
  await press(riley, "Disconnect riley-example")
  await choose(dialog(riley), "Disconnect")
  await expect(dialog(riley).getByRole("alert")).toContainText("a copy of the login could still work, for 8 hours at most")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/git-disconnected.png" })
  swarm.gitHubIsDown = false
  await riley.keyboard.press("Escape")
  await expect(riley.getByRole("button", { name: "Connect GitHub" })).toBeVisible()
  await riley.setViewportSize({ width: 1280, height: 720 })

  // From a new session, people get to their repositories and back, with everything that they entered.
  const repository = riley.getByRole("combobox", { name: "Git repository" })
  const branch = riley.getByRole("combobox", { name: "Branch" })
  const text = riley.getByRole("textbox", { name: "Prompt" })
  await riley.goto("/sessions/new")
  await riley.getByRole("radio", { name: "A new sandbox" }).check()
  await expect(riley.getByRole("link", { name: "Connect GitHub to see your repositories" })).toBeVisible()
  await text.fill("Water the tomatoes")
  await repository.fill("https://github.com/greenhouse/seeds")
  await expect(riley.getByText("This won't work: This machine's network rules don't allow github.com.")).toBeVisible()
  await changeMachine({ network: { network: "proxy", publicInternet: false, destinations: ["git.test", "github.com", "api.github.com"] } })
  await riley.reload()
  await riley.getByRole("radio", { name: "A new sandbox" }).check()
  await text.fill("Water the tomatoes")
  await repository.fill("https://github.com/greenhouse/seeds.git")
  await expect(riley.getByText("If this repository is private, connect GitHub first.")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/repositories-connect.png", fullPage: true })
  await riley.getByRole("link", { name: "Connect GitHub to see your repositories" }).click()
  await press(riley, "Connect GitHub")
  await expect(code).toBeVisible()
  swarm.enterCode("riley-example")
  await press(riley, "Yes, use it")
  let release = () => {}
  swarm.gitHubLists = new Promise((done) => (release = done))
  swarm.gitHubRefusing = "seedlings"
  await riley.getByRole("link", { name: "Back to your new session" }).click()
  await expect(text).toHaveValue("Water the tomatoes")
  await expect(repository).toHaveValue("https://github.com/greenhouse/seeds")
  await expect(riley.getByRole("radio", { name: "A new sandbox" })).toBeChecked()
  await expect(riley.getByLabel("Loading your repositories")).toBeVisible()
  await expect(riley.getByRole("link", { name: "Connect GitHub to see your repositories" })).toHaveCount(0)
  release()
  await expect(riley.getByLabel("Loading your repositories")).toHaveCount(0)
  await expect(riley.getByText("Choose one of your 3 repositories, or paste any address.")).toBeVisible()
  await expect(riley.getByText("seedlings wants you to sign in there first.")).toBeVisible()
  await repository.fill("")
  // The one from before at another Git host comes first.
  await expect(riley.getByRole("option")).toHaveCount(4)
  await expect(riley.getByRole("option").first()).toContainText("git.test/shop")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/repositories.png", fullPage: true })
  await repository.fill("seed")
  await riley.getByRole("option", { name: "greenhouse/seeds Private" }).click()
  await expect(repository).toHaveValue("https://github.com/greenhouse/seeds")
  await branch.click()
  await expect(riley.getByRole("option", { name: "main The usual one" })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/repositories-branch.png", fullPage: true })
  await riley.getByRole("option", { name: "topic/watering" }).click()
  await expect(branch).toHaveValue("topic/watering")

  // The address of any page at GitHub works too.
  await repository.fill("github.com/greenhouse/seeds/tree/topic/watering/src")
  await repository.press("Tab")
  await expect(repository).toHaveValue("https://github.com/greenhouse/seeds")
  await expect(branch).toHaveValue("topic/watering")
  await repository.fill("https://github.com/greenhouse/seeds/pull/12")
  await repository.press("Tab")
  await expect(riley.getByText("This is a pull request. Enter its branch.")).toBeVisible()
  await expect(riley.getByRole("button", { name: "Start", exact: true })).toBeDisabled()
  await branch.fill("main")
  await expect(riley.getByText("This is a pull request. Enter its branch.")).toHaveCount(0)
  await expect(riley.getByRole("button", { name: "Start", exact: true })).toBeEnabled()
  await repository.fill("greenhouse/none")
  await expect(riley.getByText("This won't work: None of your GitHub accounts reaches a repository at this address.")).toBeVisible()
  await repository.fill("https://git.example/alex/shop")
  await expect(riley.getByText("This won't work: This machine's network rules don't allow git.example.")).toBeVisible()
  await riley.setViewportSize({ width: 375, height: 700 })
  await repository.fill("")
  await expect(riley.getByRole("option")).toHaveCount(4)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/repositories-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  swarm.gitHubRefusing = ""
  await riley.goto("/git")
  await press(riley, "Disconnect riley-example")
  await choose(dialog(riley), "Disconnect")
  await expect(dialog(riley).getByRole("alert")).toHaveText("The login doesn't work any more.")
  await riley.keyboard.press("Escape")

  // Alex never learns about it.
  await alex.goto("/audit")
  await heading(alex, "Audit log")
  await expect(alex.getByText(/GitHub|Git connection/)).toHaveCount(0)
  await go(riley, "Machines")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await riley.getByRole("link", { name: "Personal sandbox" }).click()
  await press(riley, "Delete")
  await choose(dialog(riley), "Delete")
  await heading(riley, "Linux containers")
})

test("Riley reads a session while its host is offline, and deletes it", async () => {
  await go(riley, "Sessions")
  await riley.getByRole("link", { name: "Start session" }).click()
  await riley.getByRole("textbox", { name: "Prompt" }).fill("Penguins live ... in the south.")
  await press(riley, "Start")
  const talk = riley.getByRole("log", { name: "Conversation" })
  const reply = talk.getByRole("article", { name: "Reply" })
  await expect(reply).toHaveText("Penguins live", { timeout: 60_000 })
  // Someone who opens it only now sees that too.
  await riley.reload()
  await expect(reply).toHaveText("Penguins live")
  const sandbox = await riley.getByRole("link", { name: "Open its sandbox" }).getAttribute("href")

  await swarm.stopWorker()
  await expect(talk.getByRole("alert")).toContainText("This machine is offline", { timeout: 60_000 })
  await expect(talk.getByRole("alert")).toContainText("The agent may have done more than you see here.")
  await expect(riley.getByText("Offline", { exact: true })).toBeVisible()
  await riley.reload()
  await expect(talk.getByRole("article", { name: "Your prompt" })).toHaveText("Penguins live ... in the south.")
  await expect(talk.getByRole("alert")).toBeVisible()
  await riley.screenshot({ path: "test-results/session-offline.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.screenshot({ path: "test-results/session-offline-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  // One that was finished says something else.
  await go(riley, "Sessions")
  const rows = riley.getByRole("row", { name: /Offline/ })
  await expect(rows).not.toHaveCount(0)
  const count = await rows.count()
  await riley.screenshot({ path: "test-results/sessions-offline.png" })
  await rows.nth(1).getByRole("link").click()
  await expect(talk.getByRole("alert")).toContainText("You see everything that arrived before.")
  await riley.goBack()

  await rows.first().getByRole("link").click()
  await press(riley, "Delete")
  await expect(dialog(riley)).toContainText("It also deletes the session's sandbox with all files in it.")
  await expect(dialog(riley)).toContainText("its own copy is deleted once it is back")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-delete.png" })
  await dialog(riley).getByRole("button", { name: "Cancel" }).click()
  await expect(dialog(riley)).toBeHidden()
  await expect(reply.or(talk.getByRole("article", { name: "Your prompt" })).first()).toBeVisible()
  const { pathname } = new URL(riley.url())
  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Sessions")
  await expect(rows).toHaveCount(count - 1)
  await riley.goto(pathname)
  await heading(riley, "Page not found")

  swarm.startWorker()
  await riley.goto("/sessions")
  await expect(rows).toHaveCount(0, { timeout: 60_000 })
  await expect
    .poll(() => riley.evaluate(async (path) => (await fetch(`/api${path}`)).status, sandbox), { timeout: 60_000 })
    .toBe(404)
  const before = alex.url()
  await alex.goto("/audit")
  await expect(alex.getByRole("row", { name: /riley Deleted a sandbox/ }).first()).toBeVisible()
  // Riley's default is about all new ones, and doesn't say that there is one.
  const chose = /riley Chose to have new sessions (work without asking|ask first)/
  await expect(alex.getByRole("row", { name: chose })).toHaveCount(2)
  await expect(alex.getByRole("row", { name: /session/i })).toHaveCount(2)
  await expect(alex.getByText("Penguins")).toHaveCount(0)
  await alex.screenshot({ path: "test-results/audit-log.png" })
  await alex.goto(before)
})

test("Riley hears that a host can't run agents before starting a session", async () => {
  const restart = async (more?: Record<string, string>) => {
    await swarm.stopWorker()
    swarm.startWorker(more)
  }
  await restart({ DOCKER_HOST: "unix:///nowhere/docker.sock" })
  const reason = riley.getByText("Agents can't work on this machine, because its host can't run containers.")
  await riley.goto("/")
  await riley.getByRole("link", { name: "Linux containers" }).click()
  await expect(reason).toBeVisible({ timeout: 60_000 })
  await expect(riley.getByRole("link", { name: "Start session" })).toHaveCount(0)
  await riley.screenshot({ path: "test-results/machine-no-agents.png" })
  await riley.goto("/sessions/new")
  await expect(riley.getByText("None of your machines can take a new session right now.")).toBeVisible()
  await expect(reason).toBeVisible()
  await riley.screenshot({ path: "test-results/session-no-agents.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.setViewportSize({ width: 1280, height: 720 })

  await restart()
  await expect(riley.getByRole("textbox", { name: "Prompt" })).toBeVisible({ timeout: 60_000 })
})

test("Riley disconnects an AI connection while agents use it", async () => {
  test.setTimeout(180_000)
  const add = async (name: string) => {
    await riley.goto("/ai")
    await press(riley, "Add connection")
    await dialog(riley).getByRole("combobox", { name: "Service" }).click()
    await riley.getByRole("option", { name: "Other" }).click()
    await dialog(riley).getByLabel("Address").fill("https://model.test/v1")
    await dialog(riley).getByRole("textbox", { name: "Name" }).fill(name)
    await fill(riley, "API key", `sk-secret-${name}`, "Add and check", "textbox")
    await expect(riley.getByRole("cell", { name, exact: true })).toBeVisible()
    swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
  }
  const start = async (connection: string, prompt: string) => {
    await go(riley, "Sessions")
    await riley.getByRole("link", { name: "Start session" }).click()
    await riley.getByRole("combobox", { name: "AI connection" }).click()
    await riley.getByRole("option", { name: connection }).click()
    await riley.getByRole("combobox", { name: "Model" }).fill("test-model")
    await riley.getByRole("textbox", { name: "Prompt" }).fill(prompt)
    await press(riley, "Start")
  }
  const disconnect = async (name: string) => {
    await riley.goto("/ai")
    await press(riley, `More for ${name}`)
    await riley.getByRole("menuitem", { name: "Disconnect" }).click()
    await expect(dialog(riley)).toContainText("Agents that use it stop")
    await dialog(riley).getByRole("button", { name: "Disconnect" }).click()
    await expect(riley.getByRole("cell", { name, exact: true })).toBeHidden({ timeout: 30_000 })
  }
  const talk = riley.getByRole("log", { name: "Conversation" })
  await add("Home")
  await start("Home", "$ echo kept > kept.txt; sleep 600\nNever said")
  await choose(talk.getByRole("region", { name: "The agent asks" }), "Allow once")
  await expect(talk.getByText("Working", { exact: true })).toBeVisible()
  const { pathname } = new URL(riley.url())
  await disconnect("Home")
  await expect(dialog(riley)).toHaveCount(0)

  // It says why, and only goes on with what Riley chooses.
  await riley.goto(pathname)
  await expect(talk.getByRole("alert")).toContainText("The AI connection of this session was disconnected")
  await expect(riley.getByText("Stopped", { exact: true })).toHaveCount(2, { timeout: 20_000 })
  await expect(riley.getByRole("textbox", { name: "Prompt" })).toBeHidden()
  const another = riley.getByRole("form", { name: "Choose another AI connection" })
  await expect(another.getByRole("button", { name: "Use this one" })).toBeDisabled()
  await another.getByRole("combobox", { name: "AI connection" }).click()
  await riley.getByRole("option", { name: "Work" }).click()
  await another.getByRole("combobox", { name: "Model" }).fill("other-model")
  await riley.keyboard.press("Escape")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/session-disconnected.png" })
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.waitForTimeout(300)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.screenshot({ path: "test-results/session-disconnected-phone.png" })
  await riley.setViewportSize({ width: 1280, height: 720 })
  await another.getByRole("button", { name: "Use this one" }).click()
  await expect(talk.getByRole("alert")).toContainText("Send a prompt to continue.")
  await riley.getByRole("textbox", { name: "Prompt" }).fill("$ cat kept.txt\nIt is still here.")
  await press(riley, "Send")
  await choose(talk.getByRole("region", { name: "The agent asks" }), "Allow once")
  await expect(talk.getByRole("article", { name: "Reply" })).toHaveText("It is still here.", { timeout: 60_000 })
  await expect(talk.getByRole("alert")).toHaveCount(0)
  await expect(riley.getByText("other-model on Linux containers")).toBeVisible()
  await expect(talk.getByText("From here on with other-model from “Work”")).toBeVisible()

  // In OpenCode, Riley can choose again at any time. Here they only see that.
  const session = pathname.split("/").at(-1)
  swarm.database(
    `INSERT INTO next_models SELECT id, ai_connection_id, 'third-model' FROM sessions WHERE id = '${session}'`,
  )
  await expect(riley.getByText("From the next prompt on: third-model from “Work”")).toBeVisible()
  await expect(riley.getByText("other-model on Linux containers")).toBeVisible()
  await expect(riley.getByRole("combobox")).toHaveCount(0)
  await riley.screenshot({ path: "test-results/session-next-model.png" })

  // Nobody can tell a machine that is offline. This one has no room for more.
  await press(riley, "Delete")
  await dialog(riley).getByRole("button", { name: "Delete" }).click()
  await heading(riley, "Sessions")
  await add("Cabin")
  await start("Cabin", "Seals live ... in the north.")
  await expect(talk.getByRole("article", { name: "Reply" })).toHaveText("Seals live", { timeout: 60_000 })
  await swarm.stopWorker()
  await expect(talk.getByRole("alert")).toContainText("This machine is offline", { timeout: 60_000 })
  await disconnect("Cabin")
  await expect(dialog(riley)).toContainText("the key may still be on: Linux containers.")
  await expect(dialog(riley)).toContainText("To end that now, revoke it at the service.")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/disconnected-offline.png" })
  await riley.keyboard.press("Escape")
  swarm.startWorker()
})

test("Riley uses their own Claude plan", async () => {
  test.setTimeout(240_000)
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "Home server" }).click()
  await expect(alex.getByText("Online", { exact: true })).toBeVisible({ timeout: 60_000 })
  // Administrators don't decide about it. They only read how much memory it needs.
  await expect(alex.getByRole("region", { name: "Settings" })).toBeVisible()
  await expect(alex.getByText("Claude")).toHaveCount(1)
  await expect(alex.getByText("Claude")).toContainText("As a rough guide")

  const ask = async (method: "get" | "post" | "delete", path: string, data?: object) => {
    const answer = await riley.request[method](`/api${path}`, { data, headers: { "sec-fetch-site": "same-origin" } })
    const text = await answer.text()
    expect(answer.ok(), text).toBe(true)
    return text && JSON.parse(text)
  }
  // The machine has no room for another one.
  for (const { id } of (await ask("get", "/sessions")) as { id: string }[]) await ask("delete", `/sessions/${id}`)

  const machines: { id: string; name: string }[] = await ask("get", "/machines")
  const machineId = machines.find(({ name }) => name === "Linux containers")?.id
  let arrive = () => {}
  swarm.download = new Promise((resolve) => (arrive = resolve))
  await riley.goto("/ai")
  const plan = riley.getByRole("region", { name: "Your Claude plans" })
  await expect(plan).toContainText("You aren't signed in to Claude anywhere.")
  await plan.getByRole("link", { name: "Sign in to Claude" }).click()
  await heading(riley, "Sign in to Claude")
  const before = riley.getByRole("alert", { name: "Before you sign in" })
  await expect(before).toContainText("The plan has to be your own, and only you may use it")
  await expect(before).toContainText("Everything that an agent reads for its work goes to Anthropic")
  await expect(before).toContainText("about 260 MB")
  // Riley has only one computer, so nothing asks for it.
  await expect(riley.getByText("This counts for Linux containers. Also for every sandbox there")).toBeVisible()
  await expect(riley.getByRole("radio")).toHaveCount(0)
  await expect(riley.getByRole("textbox", { name: "Name" })).toHaveValue("Your Claude plan")
  await riley.screenshot({ path: "test-results/claude-sign-in-new.png" })
  await press(riley, "Continue")
  await expect(riley.getByRole("status")).toContainText(/ [45]\d% has arrived/, { timeout: 60_000 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-sign-in-download.png" })

  // Riley leaves, and comes back from the list.
  const signIn = riley.url()
  await riley.goto("/ai")
  await expect(plan).toContainText(/ [45]\d% has arrived/)
  await plan.getByRole("link", { name: "Sign in to Your Claude plan" }).click()
  expect(riley.url()).toBe(signIn)
  arrive()
  await expect(riley.getByRole("status")).toContainText("Claude Code is ready", { timeout: 60_000 })
  await press(riley, "Other ways")
  await riley.getByRole("menuitem", { name: "Anthropic Console account, not for agents" }).click()
  await expect(dialog(riley)).toContainText("no agent will use it")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-sign-in-console.png" })
  await dialog(riley).getByRole("button", { name: "Sign in anyway" }).click()
  const terminal = riley.getByRole("region", { name: "Terminal", exact: true })
  const code = riley.getByRole("textbox", { name: "Code from Claude" })
  await expect(terminal).toContainText("Paste code here", { timeout: 20_000 })
  await code.fill("right")
  await riley.keyboard.press("Enter")
  await expect(riley.getByRole("status")).toContainText("so nothing was changed", { timeout: 20_000 })
  await expect(riley.getByRole("status")).toContainText("Agents can't use this account")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-sign-in-pays.png" })
  await press(riley, "Sign in with your plan")

  // Only with keys. A code can be wrong, and what Claude Code prints can't be trusted.
  await expect(terminal).toContainText("Paste code here", { timeout: 20_000 })
  await expect(code).toBeFocused()
  await riley.keyboard.type("https://claude.ai.evil.test/oauth?for=claude.ai")
  await riley.keyboard.press("Enter")
  await expect(riley.getByRole("status")).toContainText("Claude Code ended before that", { timeout: 20_000 })
  await expect(terminal).toContainText("That code isn't valid.")
  const line = terminal.locator(".xterm-rows > div").filter({ hasText: "evil.test" }).last()
  await line.scrollIntoViewIfNeeded()
  const evil = (await line.boundingBox())!
  await riley.mouse.move(evil.x + 280, evil.y + evil.height / 2, { steps: 3 })
  await riley.mouse.click(evil.x + 280, evil.y + evil.height / 2)
  await expect(dialog(riley)).toContainText("Claude Code wrote this address.")
  await expect(dialog(riley).getByRole("alert")).toContainText("This address isn't at claude.ai, claude.com or anthropic.com.")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-sign-in-warning.png" })
  await riley.keyboard.press("Escape")
  await press(riley, "Sign in with your plan")

  // The same one after a reload. Its own link is whole and has no warning.
  await expect(terminal).toContainText("Paste code here", { timeout: 20_000 })
  await expect(terminal).not.toContainText("That code isn't valid.")
  await riley.reload()
  await expect(terminal).toContainText("Paste code here", { timeout: 20_000 })
  await press(riley, "Open the link")
  const link = dialog(riley).getByRole("link", { name: "Open" })
  await expect(link).toHaveAttribute("href", /^https:\/\/claude\.ai\/oauth\/authorize\?kind=plan&state=[0-9a-f]{320}&end=1$/)
  await expect(dialog(riley).getByRole("alert")).toHaveCount(0)
  await riley.keyboard.press("Escape")
  await expect(dialog(riley)).toHaveCount(0)
  await riley.screenshot({ path: "test-results/claude-sign-in.png" })
  await code.fill("right")
  await riley.keyboard.press("Enter")
  await expect(riley.getByRole("status")).toContainText("Your agents on Linux containers can use Your Claude plan now.", { timeout: 60_000 })
  await riley.getByRole("link", { name: "Back to AI connections" }).click()
  await expect(plan.getByText("Signed in", { exact: true })).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-plan.png" })

  // Another one on the same computer, which needs a name of its own.
  await plan.getByRole("link", { name: "Sign in to Claude" }).click()
  await expect(riley.getByText("You already have Your Claude plan there.")).toBeVisible()
  await expect(riley.getByRole("button", { name: "Continue" })).toBeDisabled()
  await riley.getByRole("textbox", { name: "Name" }).fill("your claude plan")
  await press(riley, "Continue")
  await expect(riley.getByText("already a connection")).toBeVisible()
  await riley.getByRole("textbox", { name: "Name" }).fill("Team")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-sign-in-another.png" })
  await press(riley, "Continue")
  await expect(riley.getByText("Team, on Linux containers")).toBeVisible()
  await press(riley, "Sign in with your plan")
  await expect(terminal).toContainText("Paste code here", { timeout: 20_000 })
  await code.fill("right-team")
  await riley.keyboard.press("Enter")
  await expect(riley.getByRole("status")).toContainText("Your agents on Linux containers can use Team now.", { timeout: 60_000 })
  await riley.getByRole("link", { name: "Back to AI connections" }).click()
  await expect(plan.getByText("Signed in", { exact: true })).toHaveCount(2)
  await choose(plan, "More for Team")
  // Riley has it on one computer, so there is nothing else to end.
  await expect(riley.getByRole("menuitem")).toHaveCount(1)
  await riley.getByRole("menuitem", { name: "Rename" }).click()
  await dialog(riley).getByRole("textbox", { name: "Name" }).fill("Team plan")
  await dialog(riley).getByRole("button", { name: "Save" }).click()
  await expect(plan.getByText("Team plan", { exact: true })).toBeVisible()
  await expect(dialog(riley)).toHaveCount(0)
  /** Pictures on a computer and a phone, in light and dark mode. */
  const pictures = async (name: string, prepare = async () => {}) => {
    const before = riley.viewportSize()!
    for (const [device, size] of [["computer", before], ["phone", { width: 390, height: 844 }]] as const) {
      await riley.setViewportSize(size)
      for (const colorScheme of ["light", "dark"] as const) {
        await riley.emulateMedia({ colorScheme })
        await prepare()
        await riley.waitForTimeout(300)
        const overflow = await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
        expect(overflow, `${name} on a ${device}`).toBeLessThanOrEqual(0)
        await riley.screenshot({ path: `test-results/${name}-${device}-${colorScheme}.png` })
      }
    }
    await riley.setViewportSize(before)
    await riley.emulateMedia({ colorScheme: null })
  }
  await pictures("claude-plans", () => plan.scrollIntoViewIfNeeded())
  await riley.goto(`/sessions/new?machine=${machineId}`)
  await pictures("claude-plans-choose", async () => {
    await riley.keyboard.press("Escape")
    await riley.getByRole("combobox", { name: "AI connection" }).click()
    await expect(riley.getByRole("option", { name: "Team plan" })).toBeVisible()
  })
  await riley.keyboard.press("Escape")

  const start = async (prompt: string, name = "Your Claude plan") => {
    await riley.goto(`/sessions/new?machine=${machineId}`)
    await riley.getByRole("combobox", { name: "AI connection" }).click()
    await riley.getByRole("option", { name, exact: true }).click()
    await riley.getByRole("combobox", { name: "Model" }).click()
    await riley.getByRole("option", { name: "Opus" }).click()
    await riley.getByRole("textbox", { name: "Prompt" }).fill(prompt)
    await riley.waitForTimeout(300)
    await riley.screenshot({ path: "test-results/claude-plan-new-session.png" })
    await press(riley, "Start")
  }
  const talk = riley.getByRole("log", { name: "Conversation" })
  const replies = talk.getByRole("article", { name: "Reply" })
  const alert = talk.getByRole("alert")
  const prompt = riley.getByRole("textbox", { name: "Prompt" })
  const another = riley.getByRole("form", { name: "Choose another AI connection" })
  await start("claude: WHO", "Team plan")
  await expect(replies).toHaveText("team heard: claude: WHO", { timeout: 60_000 })
  await start("Hello penguins")
  await expect(replies).toHaveText("Claude opus heard: Hello penguins", { timeout: 60_000 })
  await expect(another).toBeHidden()

  // At its limit, Riley waits or chooses something else. Nothing else decides that.
  await prompt.fill("claude: LIMIT 3600")
  await press(riley, "Send")
  await expect(alert.last()).toContainText("Your Claude plan has reached its limit until", { timeout: 30_000 })
  await expect(another).toBeVisible()
  await expect(prompt).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-plan-limit.png" })
  await pictures("claude-plans-limit", () => another.scrollIntoViewIfNeeded())
  // The other plan is never the way around it.
  await another.getByRole("combobox", { name: "AI connection" }).click()
  await expect(riley.getByRole("option", { name: "Work" })).toBeVisible()
  await expect(riley.getByRole("option", { name: "Team plan" })).toHaveCount(0)
  await riley.keyboard.press("Escape")
  // Also not if the login ends before the limit does. So this ends the limit first.
  await prompt.fill("claude: WHO")
  await press(riley, "Send")
  await expect(replies.last()).toContainText("alex heard: ", { timeout: 60_000 })
  await prompt.fill("claude: REFUSE")
  await press(riley, "Send")
  await expect(alert.last()).toContainText("Your Claude login on this machine has ended", { timeout: 30_000 })
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/claude-plan-ended.png" })

  await another.getByRole("combobox", { name: "AI connection" }).click()
  await expect(riley.getByRole("option", { name: "Team plan" })).toBeVisible()
  await expect(riley.getByRole("option", { name: "Your Claude plan" })).toHaveCount(0)
  await riley.getByRole("option", { name: "Work" }).click()
  await another.getByRole("combobox", { name: "Model" }).fill("test-model")
  await another.getByRole("button", { name: "Use this one" }).click()
  await prompt.fill("Now with Work")
  await press(riley, "Send")
  await expect(replies.last()).toHaveText("Now with Work", { timeout: 60_000 })

  await riley.goto("/ai")
  await expect(plan).toContainText("Your Claude login on this machine has ended")
  for (const name of ["Your Claude plan", "Team plan"]) {
    await expect(plan.getByRole("button", { name: `Sign out of ${name}` })).toBeVisible()
    await choose(plan, `Sign out of ${name}`)
    await expect(dialog(riley)).toContainText("This also deletes its login")
    await dialog(riley).getByRole("button", { name: "Sign out" }).click()
    await expect(plan.getByText(name, { exact: true })).toHaveCount(0, { timeout: 60_000 })
  }
  await expect(plan).toContainText("You aren't signed in to Claude anywhere.", { timeout: 60_000 })
  // Where the next tests go on.
  await alex.getByRole("link", { name: "Linux containers" }).click()
  await heading(alex, "Linux containers")
})

test("Riley uses their own ChatGPT accounts", async () => {
  test.setTimeout(240_000)
  const ask = async (method: "get" | "post", path: string, data?: object) => {
    const answer = await riley.request[method](`/api${path}`, { data, headers: { "sec-fetch-site": "same-origin" } })
    const text = await answer.text()
    expect(answer.ok(), text).toBe(true)
    return text && JSON.parse(text)
  }
  const machines: { id: string; name: string }[] = await ask("get", "/machines")
  const machineId = machines.find(({ name }) => name === "Linux containers")?.id
  const accounts = riley.getByRole("region", { name: "Your ChatGPT accounts" })
  const before = riley.getByRole("alert", { name: "Before you sign in" })
  // OpenCode does this too.
  const add = async (name: string) => {
    const { id } = await ask("post", "/chatgpt-plans", { machineId, name })
    const ready = async () => (await ask("get", "/chatgpt-plans")).find((one: { id: string }) => one.id === id).canSignIn
    await expect.poll(ready, { timeout: 60_000 }).toBe(true)
    return id as string
  }
  const signIn = async (id: string, sub: string) => {
    const { address } = await ask("post", `/chatgpt-plans/${id}/link`, {})
    const sent = await swarm.atOpenAi("sign-in", { address, account: { sub, email: `${sub}@example.com` } })
    await ask("post", `/chatgpt-plans/${id}/finish`, { address: sent.address })
  }
  await riley.goto("/ai")
  await expect(accounts).toContainText("You aren't signed in to ChatGPT anywhere.")
  await accounts.getByRole("link", { name: "Sign in to ChatGPT" }).click()
  await heading(riley, "Sign in to ChatGPT")
  await expect(before).toContainText("“a remote runtime only that user controls”")
  await expect(before).toContainText("whoever has root there could read it")
  await expect(before).toContainText("“Creating multiple accounts, splitting usage, rotating accounts, or otherwise bypassing usage limits”")
  const terms = before.getByRole("link", { name: "OpenAI's terms for this" })
  await expect(terms).toHaveAttribute("href", "https://openai.com/policies/sign-in-with-chatgpt-terms")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/chatgpt-rules.png", fullPage: true })
  await expect(riley.getByText("This counts for Linux containers. Also for every sandbox there")).toBeVisible()
  const name = riley.getByRole("textbox", { name: "Name" })
  await expect(name).toHaveValue("ChatGPT")

  // Someone who changes their mind leaves nothing behind, also after a reload.
  await press(riley, "Continue")
  await expect(riley).toHaveURL(/\/ai\/chatgpt\/[0-9a-f-]{36}\?machine=[0-9a-f-]{36}$/)
  await riley.reload()
  await press(riley, "Cancel")
  await heading(riley, "AI connections")
  // The agent still makes sure of that. Nothing says that there was a login.
  await expect(accounts).not.toContainText("Your login is still on that computer")
  await expect(accounts).toContainText("You aren't signed in to ChatGPT anywhere.", { timeout: 60_000 })

  await accounts.getByRole("link", { name: "Sign in to ChatGPT" }).click()
  await name.fill("Work account")
  await press(riley, "Continue")
  const toOpenAI = riley.getByRole("link", { name: "Continue with ChatGPT" })
  await expect(toOpenAI).toHaveAttribute("href", /^https:\/\/auth\.openai\.com\/api\/accounts\/authorize\?/, { timeout: 60_000 })
  await expect(toOpenAI).toHaveAttribute("target", "_blank")
  const link = (await toOpenAI.getAttribute("href"))!
  await expect(riley.getByText("Click the address at the top, select all of it and copy it.")).toBeVisible()
  await press(riley, "Another device")
  await expect(riley.getByText("iPhone: Tap the address")).toBeVisible()
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/chatgpt-sign-in.png", fullPage: true })

  // What people get wrong says what to do, and doesn't end anything.
  const { address } = await swarm.atOpenAi("sign-in", { address: link, account: { sub: "riley-work", email: "riley-work@example.com" } })
  const sent: string[] = []
  riley.on("request", (request) => request.url().includes("/finish") && sent.push(request.url()))
  const field = riley.getByRole("textbox", { name: "Address of the page that didn't open" })
  const paste = async (text: string) => {
    await field.fill(text)
    await press(riley, "Finish")
  }
  for (const [text, says] of [
    ["", "Paste the address of the page that didn't open."],
    ["127.0.0.1", "That's only the start of the address."],
    [new URL("/ai", riley.url()).href, "That's the address of this page."],
    [link, "That's OpenAI's page from before."],
    [address.slice(0, 80), "The end of the address is missing."],
  ] as const) {
    await paste(text)
    await expect(riley.getByRole("alert").filter({ hasText: says })).toBeVisible()
  }
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/chatgpt-sign-in-mistake.png", fullPage: true })
  expect(sent).toEqual([])
  // Only the agent sees that this part is missing.
  await paste(address.replace(/&client_id=.*/, ""))
  await expect(riley.getByRole("alert").filter({ hasText: "Your sign-in is still open." })).toBeVisible()
  await expect(field).toHaveValue("")
  expect(sent).toHaveLength(1)

  // Riley leaves, and the list leads back to where they were, on a phone too. The address still counts.
  await riley.goto("/ai")
  const row = accounts.getByRole("row", { name: /^Work account/ })
  await expect(row).toContainText("Not finished")
  await row.getByRole("link", { name: "Go on with Work account" }).click()
  const size = riley.viewportSize()!
  await riley.setViewportSize({ width: 375, height: 700 })
  await expect(toOpenAI).toHaveAttribute("href", /^https:/)
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/phone-chatgpt-sign-in.png", fullPage: true })
  await paste(`"${address}"`)
  const done = riley.getByRole("status", { name: "Signed in" })
  await expect(done).toContainText("You signed in as r…@example.com. Your agents on Linux containers can use Work account now.", { timeout: 60_000 })
  await expect(riley.getByRole("link", { name: "Manage usage" })).toHaveAttribute("href", "https://chatgpt.com/settings/usage")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/phone-chatgpt-signed-in.png", fullPage: true })
  await riley.setViewportSize(size)
  // Nothing of it is in an address, or in what the browser keeps.
  const code = new URL(address).searchParams.get("code")!
  expect(sent.join() + riley.url()).not.toContain(code)
  expect(await riley.evaluate(() => JSON.stringify([localStorage, sessionStorage, history.state]))).not.toContain(code)
  await riley.getByRole("link", { name: "Back to AI connections" }).click()

  await signIn(await add("Private"), "riley-private")
  await expect(accounts.getByText("Signed in", { exact: true })).toHaveCount(2, { timeout: 60_000 })
  await expect(before).toBeHidden()

  // The same account again only renews the one that is there, and the page says so.
  await accounts.getByRole("link", { name: "Sign in to ChatGPT" }).click()
  await expect(riley.getByText("You already have Private and Work account there.")).toBeVisible()
  await name.fill("Again")
  await press(riley, "Continue")
  await expect(toOpenAI).toHaveAttribute("href", /^https:/, { timeout: 60_000 })
  // OpenAI refuses it at first. The page says why, as far as anyone knows, and has a new link.
  const refused = (await toOpenAI.getAttribute("href"))!
  await swarm.atOpenAi("set", { refuses: { answer: { error: "invalid_grant" } } })
  const page = await swarm.atOpenAi("sign-in", { address: refused, account: { sub: "riley-private", email: "riley-private@example.com" } })
  await paste(page.address.replace("http://", ""))
  await expect(riley.getByRole("alert").filter({ hasText: "OpenAI didn't accept this sign-in (invalid_grant)." })).toBeVisible()
  await expect(toOpenAI).not.toHaveAttribute("href", refused)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/chatgpt-sign-in-refused.png", fullPage: true })
  await swarm.atOpenAi("set", { refuses: null, knowsClients: true })
  const again = await swarm.atOpenAi("sign-in", {
    address: await toOpenAI.getAttribute("href"),
    account: { sub: "riley-private", email: "riley-private@example.com" },
  })
  await swarm.atOpenAi("set", { knowsClients: false })
  await paste(again.address)
  await expect(done).toContainText("already have here as Private, so Private got the new login, and Again wasn't added.", { timeout: 60_000 })
  await riley.getByRole("link", { name: "Back to AI connections" }).click()
  await expect(accounts.getByText("Signed in", { exact: true })).toHaveCount(2)
  await expect(accounts).not.toContainText("Again")
  await riley.screenshot({ path: "test-results/chatgpt-accounts.png", fullPage: true })

  await riley.goto(`/sessions/new?machine=${machineId}`)
  await riley.getByRole("combobox", { name: "AI connection" }).click()
  await expect(riley.getByRole("option", { name: "Private" })).toBeVisible()
  await riley.getByRole("option", { name: "Work account" }).click()
  await riley.getByRole("combobox", { name: "Model" }).click()
  await riley.getByRole("option", { name: "GPT-6.2 Sol" }).click()
  await riley.getByRole("textbox", { name: "Prompt" }).fill("Hello penguins")
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/chatgpt-new-session.png" })
  await press(riley, "Start")
  const talk = riley.getByRole("log", { name: "Conversation" })
  const replies = talk.getByRole("article", { name: "Reply" })
  const prompt = riley.getByRole("textbox", { name: "Prompt" })
  const another = riley.getByRole("form", { name: "Choose another AI connection" })
  await expect(replies).toHaveText("riley-work heard: Hello penguins", { timeout: 60_000 })

  // At a limit, the session waits, and nothing offers another account.
  await swarm.atOpenAi("limit", { sub: "riley-work", how: "now" })
  await prompt.fill("Hello seals")
  await press(riley, "Send")
  const alert = talk.getByRole("alert").last()
  await expect(alert).toContainText('Your ChatGPT account "Work account" has reached a limit of its plan.', { timeout: 30_000 })
  await expect(alert).toContainText("Send your prompt again later.")
  await expect(another).toBeHidden()
  await expect(prompt).toBeVisible()
  await riley.screenshot({ path: "test-results/chatgpt-limit.png" })
  const session = riley.url()
  await riley.goto("/ai")
  await expect(row).toContainText("Limit reached")
  await expect(row).toContainText("You can still send prompts")
  await riley.screenshot({ path: "test-results/chatgpt-accounts-limit.png", fullPage: true })
  await swarm.atOpenAi("limit", { sub: "riley-work" })
  await riley.goto(session)
  await prompt.fill("Hello whales")
  await press(riley, "Send")
  await expect(replies.last()).toHaveText("riley-work heard: Hello whales", { timeout: 60_000 })

  await riley.goto("/ai")
  await choose(accounts, "More for Work account")
  await riley.getByRole("menuitem", { name: "Rename" }).click()
  await fill(riley, "Name", "Office", "Save")
  const office = accounts.getByRole("row", { name: /^Office/ })
  await expect(office).toContainText("Signed in")
  // OpenAI can't be reached, so Riley has to end it there.
  await swarm.atOpenAi("set", { trouble: { "/api/accounts/oauth/revoke": 503 } })
  await choose(accounts, "Sign out of Office")
  await expect(dialog(riley)).toContainText("Agents that use this account stop")
  await dialog(riley).getByRole("button", { name: "Sign out" }).click()
  const left = riley.getByRole("alert", { name: "OpenAI didn't confirm that you signed out of Office" })
  await expect(left).toBeVisible({ timeout: 60_000 })
  await expect(left).toContainText("Your login was deleted on its computer")
  await expect(left).toContainText("OpenAI couldn't be reached")
  await expect(left).toContainText("Settings > Security and login. Under Login connections, select Sign in with ChatGPT")
  await expect(office).toHaveCount(0)
  await riley.waitForTimeout(300)
  await riley.screenshot({ path: "test-results/chatgpt-sign-out-unconfirmed.png", fullPage: true })
  // It is still there later, until Riley did that.
  await riley.reload()
  await choose(left, "I ended Office in ChatGPT")
  await expect(left).toHaveCount(0)
  await swarm.atOpenAi("set", { trouble: {} })
  await choose(accounts, "Sign out of Private")
  await dialog(riley).getByRole("button", { name: "Sign out" }).click()
  await expect(accounts).toContainText("You aren't signed in to ChatGPT anywhere.", { timeout: 60_000 })
  await expect(left).toHaveCount(0)
  await riley.goto(session)
  await expect(another).toBeVisible()
  await riley.goto("/")
})

test("Riley connects a device", async () => {
  await press(riley, "Account: riley")
  await riley.getByRole("menuitem", { name: "Where you're signed in" }).click()
  await riley.getByRole("link", { name: "Connect a device" }).click()
  await heading(riley, "Connect a device")
  const code = riley.getByRole("textbox", { name: "Code" })
  await code.fill("BBBB-BBBB")
  await press(riley, "Continue")
  await expect(riley.getByText("That code is wrong, already used or too old.")).toBeVisible()
  await riley.screenshot({ path: "test-results/device-code.png" })

  // Its name is only text, whatever it contains.
  const { answer: laptop } = await device("/start", { name: "Riley's laptop <img src=x>\u202e" })
  await code.fill(laptop.code.toLowerCase())
  await press(riley, "Continue")
  const question = riley.getByRole("region", { name: "Let this device sign in as you?" })
  await expect(question.getByText("Riley's laptop img srcx", { exact: true })).toBeVisible()
  await expect(question.getByRole("img")).toHaveCount(0)
  await expect(question.getByText("See the machines you can use")).toBeVisible()
  for (const name of ["Work with your agents", "Give them things from this device", "Use your AI connections, plans and GitHub"])
    await expect(question.getByRole("heading", { name, level: 4 })).toBeVisible()
  await expect(question.getByText("Read all your sessions")).toBeVisible()
  await expect(question.getByText("See which MCP servers all your devices share with your agents")).toBeVisible()
  await expect(question.getByText("Start agents on those machines and tell them what to do")).toBeVisible()
  await expect(question.getByText("Allow what those agents ask before they do it")).toBeVisible()
  await expect(question.getByText("Open ports of your sandboxes on this device, where every program")).toBeVisible()
  await expect(question.getByText("Put files from this device in your sessions' sandboxes")).toBeVisible()
  await expect(question.getByText("Add an AI connection with a key from this device. It stays")).toBeVisible()
  await expect(question.getByText(/own AI plans on a machine's host.* They stay when you sign the device out/)).toBeVisible()
  await expect(question.getByText("Connect your accounts at GitHub, let your personal sandboxes use them, and disconnect them.")).toBeVisible()
  await expect(question.getByText("Start sessions from every repository that those accounts reach, also private ones")).toBeVisible()
  await expect(question.getByText("Have agents work in sandboxes with their login")).toBeVisible()
  await expect(question.getByText("Share MCP servers that you choose on this device, such as a browser")).toBeVisible()
  await expect(question.getByText("which can then act outside their sandbox")).toBeVisible()
  await expect(question.getByText("See your AI keys, or rename or disconnect the connections")).toBeVisible()
  await expect(question.getByText("See your login at GitHub, or change later which sandboxes may use it")).toBeVisible()
  await expect(question.getByText("Use administrator pages, even if you can")).toBeVisible()
  await riley.screenshot({ path: "test-results/device-approve.png", fullPage: true })
  const { width, height } = riley.viewportSize()!
  await riley.setViewportSize({ width: 393, height: 852 })
  await riley.screenshot({ path: "test-results/device-approve-phone.png", fullPage: true })
  await riley.setViewportSize({ width, height })
  expect((await device("/token", { secret: laptop.secret })).answer).toEqual({ state: "waiting" })
  await press(riley, "Allow")
  await expect(riley.getByRole("status")).toContainText("Allowed")
  const { token } = (await device("/token", { secret: laptop.secret })).answer
  expect((await device("/machines", undefined, token)).status).toBe(200)
  const key = { id: crypto.randomUUID(), name: "From the laptop", provider: "openai", key: "sk-secret" }
  expect((await device("/ai-connections", key, token)).status).toBe(200)

  // Signed in already, it can ask for what is new. Its sign-in stays the same.
  await press(riley, "Connect another device")
  swarm.database("UPDATE sign_ins SET agreed_to = 9 WHERE device IS NOT NULL")
  const { answer: more } = await device("/start", { name: "Riley's laptop" }, token)
  await code.fill(more.code)
  await press(riley, "Continue")
  const grows = riley.getByRole("region", { name: "Let this device do more?" })
  await expect(grows).toContainText("It's signed in as you already.")
  // Only what Riley hasn't agreed to yet is new.
  await expect(grows.getByRole("listitem").filter({ hasText: "Connect your accounts at GitHub" })).toContainText("New")
  await expect(grows.getByRole("listitem").filter({ hasText: "sessions of your bots" })).toContainText("New")
  await expect(grows.getByRole("listitem").filter({ hasText: "See the names of all those repositories" })).toContainText("New")
  await expect(grows.getByText("New", { exact: true })).toHaveCount(5)
  await riley.screenshot({ path: "test-results/device-renew.png", fullPage: true })
  // Whoever allowed the sessions of bots already still reads what came after that.
  swarm.database("UPDATE sign_ins SET agreed_to = 11 WHERE device IS NOT NULL")
  await riley.reload()
  await code.fill(more.code)
  await press(riley, "Continue")
  await expect(grows.getByText("New", { exact: true })).toHaveCount(1)
  await expect(grows.getByRole("listitem").filter({ hasText: "See the names of all those repositories" })).toContainText("New")
  await press(riley, "Allow")
  await expect(riley.getByRole("status")).toContainText("Allowed")
  expect((await device("/token", { secret: more.secret })).answer).toEqual({ state: "renewed" })
  expect((await device("/machines", undefined, token)).status).toBe(200)

  await press(riley, "Connect another device")
  const { answer: stranger } = await device("/start", { name: "Not mine" })
  await code.fill(stranger.code)
  await press(riley, "Continue")
  await press(riley, "Refuse")
  await expect(riley.getByRole("status")).toContainText("Refused")
  expect((await device("/token", { secret: stranger.secret })).answer).toEqual({ state: "refused" })

  await riley.getByRole("link", { name: "See where you're signed in" }).click()
  await expect(riley.getByRole("row", { name: /Chrome on .*This browser/ })).toBeVisible()
  await expect(riley.getByRole("row", { name: /Riley's laptop img srcx.*OpenCode/ })).toBeVisible()
  await expect(riley.getByText("Not mine")).toHaveCount(0)
  await riley.screenshot({ path: "test-results/device-listed.png" })
  await press(riley, "Sign out Riley's laptop img srcx")
  await expect(riley.getByText("Riley's laptop img srcx")).toHaveCount(0)
  expect((await device("/machines", undefined, token)).status).toBe(401)

  // What it added stays, and says where it came from.
  await riley.goto("/ai")
  await expect(riley.getByRole("row", { name: /From the laptop.*From OpenCode on Riley's laptop img srcx/ })).toBeVisible()
  await riley.screenshot({ path: "test-results/connection-from-device.png" })
  await press(riley, "More for From the laptop")
  await riley.getByRole("menuitem", { name: "Disconnect" }).click()
  await dialog(riley).getByRole("button", { name: "Disconnect" }).click()
  await expect(riley.getByText("From the laptop", { exact: true })).toHaveCount(0)
})

test("the page for connecting a device waits until Riley signs in", async ({ browser }) => {
  const phone = await open(browser)
  await phone.goto("/device")
  await heading(phone, "Sign in")
  await phone.getByLabel("Username").fill("riley")
  await phone.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await press(phone, "Sign in")
  await heading(phone, "Connect a device")
  await phone.context().close()
})

test("Riley sees exactly what administrators see about their usage", async () => {
  // Shared models would add rows of their own.
  swarm.database(
    `DELETE FROM usage WHERE provider = 'shared';
     INSERT INTO usage (user_id, day, connection_id, provider, model, answers, unfinished, input, output, reasoning,
         cache_read, cache_write, cost, unpriced)
     SELECT id, (now() AT TIME ZONE 'Etc/GMT+12')::date - ago, gen_random_uuid(), provider, model, 1, 0, 40000 * (ago % 7), 900, 100, 2000, 0, cost, cost IS NULL
     FROM users, generate_series(0, 40) ago, (VALUES ('openrouter', 'anthropic/claude-sonnet-4.5', 0.25),
         ('compatible', 'a-model-of-their-own', NULL)) AS one (provider, model, cost)
     WHERE username = 'riley'`,
  )
  // Where people add their connections, they already read what that tells administrators.
  await press(riley, "Account: riley")
  await riley.getByRole("menuitem", { name: "AI connections" }).click()
  await expect(riley.getByText("administrators see its AI service and model for each day")).toBeVisible()
  await riley.screenshot({ path: "test-results/usage-ai-connections.png" })
  await riley.getByRole("link", { name: "usage page" }).click()
  await heading(riley, "Usage")
  const own = riley.getByRole("region", { name: "What administrators see about you" })
  await go(alex, "People")
  await alex.getByRole("link", { name: "What agents use" }).click()
  await heading(alex, "What agents use")
  await expect(alex.getByRole("row", { name: /^riley/ })).toContainText("$7.50 or more")
  await alex.screenshot({ path: "test-results/usage-everyone.png" })
  await alex.getByRole("row", { name: /^riley/ }).getByRole("link").click()
  const theirs = alex.getByRole("region", { name: "What their agents used" })
  const table = (region: Locator, name: string) => region.getByRole("group", { name })
  for (const region of [own, theirs]) await region.getByRole("button", { name: "Show each day" }).click()
  await expect(table(own, "By day").getByRole("row")).toHaveCount(61)
  await expect(table(theirs, "By day").getByRole("row")).toHaveCount(61)
  for (const name of ["By model", "By day"])
    expect(await table(own, name).innerText()).toBe(await table(theirs, name).innerText())
  await expect(theirs).toContainText("Other service")
  await expect(theirs).not.toContainText("a-model-of-their-own")
  await expect(own).toContainText("an estimated $7.50 without models that have no known price")

  // The chart is one bar for each day, and all that it shows is also there as text.
  const chart = own.getByRole("img")
  await expect(chart).toHaveAccessibleName(/^Tokens for each day from .* The most was 486K on /)
  await expect(chart.locator("[title]")).toHaveCount(30)

  // All of it for themselves, and as a file.
  const section = (name: string) => riley.getByRole("region", { name, exact: true })
  await riley.screenshot({ path: "test-results/usage-own.png", fullPage: true })
  await expect(section("In total")).toContainText("without AI plans and models that have no known price")
  await expect(section("Models").getByRole("row", { name: /a-model-of-their-own/ })).toContainText("Other service")
  await expect(section("Sessions").getByRole("row", { name: /^Deleted sessions/ })).toBeVisible()
  const bars = section("By day").getByRole("img")
  await expect(bars).toHaveAccessibleName(/^Tokens for each day/)
  await section("By day").getByRole("radio", { name: "Tokens" }).focus()
  await riley.keyboard.press("ArrowRight")
  await expect(bars).toHaveAccessibleName(/^Estimated cost for each day .* The most was \$/)
  const file = riley.waitForEvent("download")
  await riley.getByRole("link", { name: "Export as CSV" }).press("Enter")
  expect(await readFile(await (await file).path(), "utf8")).toContain("a-model-of-their-own")

  // With only the keyboard.
  await riley.getByRole("radio", { name: "30 days" }).focus()
  await riley.keyboard.press("ArrowLeft")
  await expect(chart.locator("[title]")).toHaveCount(7)
  await own.getByRole("button", { name: "Show each day" }).focus()
  await riley.keyboard.press("Enter")
  await expect(table(own, "By day").getByRole("row")).toHaveCount(15)
  await riley.screenshot({ path: "test-results/usage.png", fullPage: true })
  await alex.screenshot({ path: "test-results/usage-of-person.png", fullPage: true })
  await riley.keyboard.press("Enter")
  await expect(table(own, "By day")).toBeHidden()
  await riley.setViewportSize({ width: 375, height: 700 })
  await riley.reload()
  await riley.getByRole("button", { name: "Show each day" }).click()
  await expect(table(own, "By day").getByRole("row")).toHaveCount(61)
  await riley.screenshot({ path: "test-results/usage-phone.png", fullPage: true })
  expect(await riley.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await riley.setViewportSize({ width: 1280, height: 720 })
  await alex.goto("/hosts")
  await alex.getByRole("link", { name: "Home server" }).click()
  await alex.getByRole("link", { name: "Linux containers" }).click()
})

test("Alex sees all hosts on a map, or in a table", async () => {
  await alex.goto("/hosts")
  const map = alex.getByRole("list", { name: "Hosts", exact: true })
  await expect(map.getByRole("link", { name: "Home server" })).toBeVisible()
  await expect(map.getByText("Online", { exact: true })).toBeVisible()
  await expect(alex.getByText("1 of 1 host online")).toBeVisible()
  await expect(map.getByRole("list", { name: "Machines on Home server" }).getByRole("link", { name: "Linux containers" })).toBeVisible()

  // The page only asks who is there once Alex wants to know.
  const isMachine = (url: URL) => /^\/api\/hosts\/.*machines\//.test(url.pathname)
  let asked = 0
  await alex.route(isMachine, (route) => {
    asked++
    return route.fallback()
  })
  const people = alex.getByRole("list", { name: "People on Linux containers" })
  await expect(people).toBeHidden()
  expect(asked).toBe(0)
  await press(alex, "People on Linux containers")
  await expect(people.getByRole("link", { name: "riley", exact: true })).toBeVisible()
  expect(asked).toBeGreaterThan(0)
  await alex.screenshot({ path: "test-results/hosts-map.png", fullPage: true })

  // Many people don't fill the page. Nothing tells who of them works right now, not even their order or a color.
  await alex.route(isMachine, async (route) => {
    const response = await route.fetch()
    const machine = await response.json()
    const many = Array.from({ length: 12 }, (_, n) => ({ ...machine.people[0], id: `${n}`, username: `person-${n}`, takenSandboxes: n, takenRunning: n, access: n < 11 }))
    await route.fulfill({ response, json: { ...machine, people: many } })
  })
  await expect(people.getByRole("link")).toHaveText(Array.from({ length: 8 }, (_, n) => `person-${n}`), { timeout: 15_000 })
  await people.getByRole("button", { name: "Show 4 more" }).click()
  await expect(people.getByRole("link")).toHaveCount(12)
  await expect(people.getByRole("listitem")).toHaveText(Array.from({ length: 12 }, (_, n) => (n < 11 ? `person-${n}` : "person-11No access")))
  const colors = await people.getByRole("link").evaluateAll((links) => links.map((link) => getComputedStyle(link.parentElement!).borderLeftColor))
  expect(new Set(colors).size).toBe(1)
  // Everything fits on a phone.
  await alex.setViewportSize({ width: 375, height: 700 })
  await expect(alex.getByRole("navigation")).not.toBeInViewport()
  await alex.screenshot({ path: "test-results/hosts-map-phone.png", fullPage: true })
  expect(await alex.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await alex.setViewportSize({ width: 1280, height: 720 })
  await alex.unrouteAll({ behavior: "ignoreErrors" })

  // Nobody knows what runs on a host without a connection.
  const isHosts = (url: URL) => url.pathname === "/api/hosts"
  await alex.route(isHosts, async (route) => {
    const response = await route.fetch()
    const [host] = await response.json()
    const machines = host.machines.map((machine: object) => ({ ...machine, taken: { sandboxes: 3, running: 2, cpuMillis: 0, memoryMb: 0, storageBytes: null } }))
    await route.fulfill({ response, json: [{ ...host, online: false, usage: null, machines }] })
  })
  await expect(map.getByText("Offline", { exact: true })).toBeVisible({ timeout: 15_000 })
  await expect(map.getByText("3 sandboxes", { exact: true }).first()).toBeVisible()
  await expect(map.getByText("2 of 3 sandboxes running")).toHaveCount(0)
  await alex.unrouteAll({ behavior: "ignoreErrors" })

  // The browser remembers the choice.
  await alex.getByText("Table", { exact: true }).click()
  await expect(alex.getByRole("columnheader", { name: "Disk" })).toBeVisible()
  await expect(map).toBeHidden()
  await alex.reload()
  await expect(alex.getByRole("columnheader", { name: "Disk" })).toBeVisible()
  await alex.getByText("Map", { exact: true }).click()
  await expect(map).toBeVisible()
})

test("Alex opens the server after a restore", async () => {
  await go(alex, "Hosts")
  await alex.getByRole("link", { name: "Home server" }).click()
  const unowned = alex.getByRole("region", { name: "Sandboxes without an owner" })
  await expect(alex.getByRole("region", { name: "Settings" })).toBeVisible()
  await expect(unowned).toBeHidden()
  await expect(alex.getByRole("region", { name: "This server is closed" })).toBeHidden()
  swarm.addUnownedSandbox()
  const host = new URL(alex.url()).pathname
  await swarm.restore()

  const signIn = async (page: Page, username: string) => {
    await page.getByLabel("Username").fill(username)
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
    await press(page, "Sign in")
  }
  await riley.goto("/")
  await expect(riley.getByText("only administrators can sign in")).toBeVisible()
  await riley.screenshot({ path: "test-results/closed-sign-in.png" })
  await signIn(riley, "riley")
  await expect(riley.getByRole("alert")).toContainText("closed until an administrator opens it")

  await alex.goto(host)
  await signIn(alex, "alex")
  const closed = alex.getByRole("region", { name: "This server is closed" })
  await expect(closed).toContainText(/restored from a backup of .*2026/)
  await expect(closed).toContainText("may have the normal network again although it was taken away since")
  await expect(closed).toContainText("Give them a new sign-in link there before you open the server")
  await expect(unowned.getByText("You can delete them once the server is open.")).toBeVisible({ timeout: 20_000 })
  await expect(unowned.getByRole("button", { name: "Delete" })).toBeDisabled()
  await alex.screenshot({ path: "test-results/closed.png", fullPage: true })
  await closed.getByRole("link", { name: "People" }).click()
  await heading(alex, "People")
  await alex.setViewportSize({ width: 375, height: 700 })
  // The menu takes a moment to slide away.
  await expect(alex.getByRole("navigation")).not.toBeInViewport()
  await alex.screenshot({ path: "test-results/closed-phone.png", fullPage: true })
  expect(await alex.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
  await alex.setViewportSize({ width: 1280, height: 720 })
  // For the networks of its machines, and for hosts that have to join again.
  await expect(closed.getByRole("link", { name: "Hosts" })).toHaveCount(2)
  await closed.getByRole("link", { name: "Hosts" }).first().click()
  await heading(alex, "Hosts")
  await press(alex, "Open the server")
  await expect(dialog(alex)).toContainText("Everyone can sign in again")
  await alex.screenshot({ path: "test-results/closed-open.png" })
  await dialog(alex).getByRole("button", { name: "Open the server" }).click()
  await expect(closed).toBeHidden()
  await signIn(riley, "riley")
  await heading(riley, "Your machines")
})

test("Alex deletes sandboxes without an owner", async () => {
  await alex.getByRole("link", { name: "Home server" }).click()
  const unowned = alex.getByRole("region", { name: "Sandboxes without an owner" })
  await expect(unowned.getByText("1 sandbox", { exact: true })).toBeVisible({ timeout: 20_000 })
  await expect(unowned.getByText(/on this host$/)).toBeVisible({ timeout: 20_000 })
  await alex.screenshot({ path: "test-results/unowned.png", fullPage: true })
  await unowned.getByRole("button", { name: "Delete" }).click()
  await expect(dialog(alex)).toContainText("ask the people who used this host first")
  await alex.screenshot({ path: "test-results/unowned-delete.png" })
  await dialog(alex).getByRole("button", { name: "Delete" }).click()
  await expect(unowned).toBeHidden({ timeout: 20_000 })
  await alex.getByRole("link", { name: "Linux containers" }).click()
})

test("draining shows to users, and removing asks first", async () => {
  await riley.goto("/")
  await press(alex, "Start draining")
  await expect(alex.getByRole("button", { name: "Stop draining" })).toBeVisible()
  await expect(riley.getByText("Draining, no new work")).toBeVisible({ timeout: 10_000 })

  await alex.getByRole("region", { name: "Settings" }).getByRole("button", { name: "Remove" }).click()
  await dialog(alex).getByRole("button", { name: "Cancel" }).click()
  await expect(dialog(alex)).toBeHidden()
  await heading(alex, "Linux containers")
  await alex.getByRole("region", { name: "Settings" }).getByRole("button", { name: "Remove" }).click()
  await dialog(alex).getByRole("button", { name: "Remove" }).click()
  await heading(alex, "Home server")
  await expect(alex.getByRole("link", { name: "Linux containers" })).toBeHidden()
  await expect(riley.getByText("You don't have access to any machines yet.")).toBeVisible({ timeout: 10_000 })

  await press(alex, "Revoke")
  await dialog(alex).getByRole("button", { name: "Revoke" }).click()
  await expect(alex.getByText("Revoked", { exact: true })).toBeVisible()
})

test("Alex can't remove the only administrator", async () => {
  await go(alex, "People")
  await alex.getByRole("link", { name: "alex", exact: true }).click()
  await press(alex, "Remove")
  await dialog(alex).getByRole("button", { name: "Remove" }).click()
  await expect(alex.getByRole("alert")).toContainText("This is the only administrator who can sign in with a password or passkey.")
  await heading(alex, "alex")
})

test("everyone can read what happens with their data, also before they sign in", async ({ browser }) => {
  const context = await browser.newContext()
  const visitor = await context.newPage()
  await visitor.goto(`${new URL(riley.url()).origin}/privacy/chatgpt`)
  await heading(visitor, "Your data when you use ChatGPT here")
  await expect(visitor.getByText("your login for ChatGPT")).toBeVisible()
  await expect(visitor.getByText("Neither is kept.")).toBeVisible()
  await expect(visitor.getByText("the computers where you signed in to it")).toBeVisible()
  await expect(visitor.getByText("your containers check whether it really is the same one")).toBeVisible()
  await expect(visitor.getByText("on one computer or on all of them")).toBeVisible()
  await visitor.screenshot({ path: "test-results/chatgpt-privacy.png", fullPage: true })
  await context.close()
})

test("every page fits a phone, in light and dark mode", async () => {
  const pages = ["/", "/set-up", "/sessions", "/sessions/new", "/plans", "/new-sessions", "/usage", "/hosts", "/hosts/opencode", "/hosts/agent-text", "/shared-models", "/people", "/people/usage", "/people/bots", "/bots", "/audit", "/ai", "/ai/claude", "/ai/chatgpt", "/git", "/sign-ins", "/ways-to-sign-in", "/device", "/privacy/chatgpt"]
  let on = "/hosts"
  for (const name of ["Home server", "Tower", "Coder"]) {
    if (name === "Tower") on = "/shared-models"
    await alex.goto(on)
    const link = alex.getByRole("link", { name, exact: true })
    on = new URL(await link.evaluate((link: HTMLAnchorElement) => link.href)).pathname
    pages.push(on)
  }
  await alex.setViewportSize({ width: 375, height: 700 })
  const backgrounds = new Set<string>()
  for (const colorScheme of ["light", "dark"] as const) {
    await alex.emulateMedia({ colorScheme })
    for (const path of pages) {
      await alex.goto(path)
      await expect(alex.getByRole("heading", { level: 1 })).toBeVisible()
      await expect(alex.getByLabel("Loading")).toHaveCount(0)
      const overflow = await alex.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
      expect(overflow, path).toBeLessThanOrEqual(0)
      await alex.screenshot({ path: `test-results/${colorScheme}${path.slice(0, 13).replaceAll("/", "-")}.png`, fullPage: true })
    }
    backgrounds.add(await alex.evaluate(() => getComputedStyle(document.body).backgroundColor))
  }
  expect(backgrounds.size).toBe(2)

  // The menu opens, and closes after choosing a page.
  await press(alex, "Menu")
  await go(alex, "People")
  await heading(alex, "People")
  await expect(alex.getByRole("navigation").getByRole("link", { name: "Hosts" })).not.toBeInViewport()
})

import { execFileSync } from "node:child_process"
import { readFileSync } from "node:fs"

import { expect, type Locator, type Page, test } from "@playwright/test"

import { Swarm } from "./swarm"

const TOOLS_IMAGE = new URL("../../crates/server/tests/support/tools.Dockerfile", import.meta.url)
/** Stand-ins for the tools that people sign in to in their sandboxes. */
const TOOLS = `cat > /usr/local/bin/npm <<'END'
#!/bin/sh
if [ "$1" = whoami ]; then
  if [ -f /tmp/signed-in ]; then echo "npm http fetch GET 200 https://a.test/-/whoami" >&2; exit 0; fi
  echo "npm error code ENEEDAUTH" >&2; exit 1
fi
printf 'Login at:\\nhttps://www.npmjs.com/login?next=/login/cli/1\\nPress ENTER to open in the browser...'
read -r key; touch /tmp/signed-in
END
cat > /usr/local/bin/gh <<'END'
#!/bin/sh
case "$*" in
  *--help) ;;
  api*) exit 1 ;;
  *) echo "Press Enter to open https://github.example/login/device"; read -r key; exit 1 ;;
esac
END
chmod +x /usr/local/bin/npm /usr/local/bin/gh`

/** Nothing listens there, so this can't be downloaded. Other runs may use the same Docker. */
const MISSING = `localhost:1/build-box-${crypto.randomUUID()}:1`

test("Riley sets up several machines, leaves, comes back and removes them", async ({ browser }) => {
  test.setTimeout(240_000)
  const swarm = await Swarm.start(false, "setup")
  const context = await browser.newContext({ baseURL: swarm.url })
  const riley = await context.newPage()
  const problems: string[] = []
  riley.on("pageerror", (error) => problems.push(error.message))
  const send = async (method: string, path: string, data?: object) => {
    const response = await riley.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
    expect(response.ok(), `${method} ${path}: ${await response.text()}`).toBe(true)
    const text = await response.text()
    return text && JSON.parse(text)
  }
  const card = (page: Page, name: string) => page.getByRole("region", { name, exact: true })
  const dialog = riley.getByRole("dialog")
  const picture = async (name: string) => {
    await riley.waitForTimeout(300)
    await riley.screenshot({ path: `test-results/${name}.png`, fullPage: true })
  }
  /** Goes on with the Tab key until something has the focus, as someone without a mouse does. */
  const tabTo = async (target: Locator) => {
    await expect(target).toBeEnabled()
    for (let tries = 0; tries < 60; tries++) {
      if (await target.evaluate((one) => one === document.activeElement)) return
      await riley.keyboard.press("Tab")
    }
    throw new Error("the Tab key never got there")
  }
  try {
    const account = { username: "riley", password: "correct horse battery" }
    await send("POST", new URL(swarm.setupLink).pathname, account)
    const [{ id: person }] = await send("GET", "/people")
    const { id: host } = await send("POST", "/hosts", { name: "Home server" })
    // Nobody joins this one, so it stays offline.
    const { id: away } = await send("POST", "/hosts", { name: "Studio" })
    const add = async (on: string, name: string) => {
      await send("POST", `/hosts/${on}/machines`, { name, system: "linux" })
      const all: { id: string; name: string }[] = (await send("GET", `/hosts/${on}`)).machines
      const { id } = all.find((one) => one.name === name)!
      await send("PUT", `/hosts/${on}/machines/${id}/access/person-${person}`)
      return id
    }
    const [linux, box] = [await add(host, "Linux containers"), await add(host, "Build box")]
    await add(away, "Garage")
    await swarm.joinHost(host, (await send("POST", `/hosts/${host}/code`)).code)
    await expect.poll(async () => (await send("GET", `/hosts/${host}`)).online).toBe(true)
    execFileSync("docker", ["build", "-q", "-t", "swarm-test-tools", "-"], { input: readFileSync(TOOLS_IMAGE) })
    await send("PATCH", `/hosts/${host}/machines/${linux}`, {
      sandboxes: await swarm.sandboxes("swarm-test-tools"),
      network: { network: "proxy" },
    })
    await send("PATCH", `/hosts/${host}/machines/${box}`, {
      sandboxes: { backend: "docker", image: MISSING, cpuMillis: 500, memoryMb: 192 },
      network: { network: "proxy" },
    })

    // What OpenCode opens. That alone doesn't set up anything.
    await riley.goto(`/set-up?machine=${linux}`)
    const pick = card(riley, "Not set up yet")
    const choice = (name: string) => pick.getByRole("checkbox", { name, exact: true })
    await expect(choice("Linux containers")).toBeChecked()
    await expect(choice("Garage")).toBeDisabled()
    await expect(pick).toContainText("Offline. You can set it up once it's back.")
    await tabTo(choice("Build box"))
    await riley.keyboard.press("Space")
    await riley.reload()
    await expect(choice("Build box")).toBeChecked()
    await expect(choice("Linux containers")).toBeChecked()
    expect(await send("GET", "/sandboxes")).toEqual([])
    await picture("set-up-pick")

    // One request doesn't arrive, and the other machine starts anyway.
    await riley.route(`**/api/machines/${linux}/set-up`, (route) => route.abort(), { times: 1 })
    await tabTo(pick.getByRole("button", { name: "Set up 2 machines" }))
    await riley.keyboard.press("Enter")
    await expect(pick.getByRole("alert")).toContainText("Can't reach the server.")
    const buildBox = card(riley, "Build box")
    // Docker on a Mac takes 30 seconds to find out that nothing answers there.
    await expect(buildBox).toContainText(`The image ${MISSING} couldn't be downloaded.`, { timeout: 60_000 })
    await expect(buildBox.getByText("Failed", { exact: true })).toBeVisible()
    await picture("set-up-problems")
    await tabTo(pick.getByRole("button", { name: "Try Linux containers again" }))
    await riley.keyboard.press("Enter")
    const containers = card(riley, "Linux containers")
    await expect(containers.getByText("Running", { exact: true })).toBeVisible({ timeout: 30_000 })
    await expect(pick.getByRole("checkbox")).toHaveCount(1)
    // Now the other one can start too.
    execFileSync("docker", ["tag", "alpine:3.20", MISSING])
    await buildBox.getByRole("button", { name: "Start Personal sandbox" }).click()
    await expect(buildBox.getByText("Running", { exact: true })).toBeVisible({ timeout: 60_000 })

    // Signing in to Claude, half of it here and half in another browser.
    let arrive = () => {}
    swarm.download = new Promise((resolve) => (arrive = resolve))
    await containers.getByRole("link", { name: "Sign in to Claude on Linux containers" }).click()
    // One of Riley's two computers, by the names of the machines there.
    const computer = (name: string) => riley.getByRole("checkbox", { name, exact: true })
    await expect(riley.getByRole("checkbox")).toHaveCount(2)
    await expect(computer("Build box and Linux containers")).toBeChecked()
    await expect(computer("Garage")).toBeDisabled()
    await expect(computer("Garage")).not.toBeChecked()
    await picture("claude-sign-in-computers")
    await riley.getByRole("button", { name: "Continue" }).click()
    await expect(riley.getByRole("status")).toContainText(/ [45]\d% has arrived/, { timeout: 60_000 })
    await riley.getByRole("link", { name: "Set up your machines" }).click()
    await expect(containers).toContainText(/ [45]\d% has arrived/)
    await expect(containers).toContainText("Once for this computer. Also counts for: Build box.")
    await expect(buildBox).toContainText("Also counts for: Linux containers.")
    await picture("set-up-download")
    const phone = await (await browser.newContext({ baseURL: swarm.url, viewport: { width: 375, height: 700 } })).newPage()
    await phone.request.post("/api/sign-in", { data: account, headers: { "sec-fetch-site": "same-origin" } })
    await phone.goto("/set-up")
    await expect(card(phone, "Build box")).toContainText(/ [45]\d% has arrived/)
    expect(await phone.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
    await phone.screenshot({ path: "test-results/phone-set-up.png", fullPage: true })
    arrive()
    await card(phone, "Build box").getByRole("link", { name: "Sign in to Your Claude plan on Build box" }).click()
    await phone.getByRole("button", { name: "Sign in with your plan" }).click({ timeout: 60_000 })
    await expect(phone.getByRole("region", { name: "Terminal", exact: true })).toContainText("Paste code here", { timeout: 20_000 })
    await phone.getByRole("textbox", { name: "Code from Claude" }).fill("right")
    await phone.getByRole("button", { name: "Send" }).click()
    await phone.getByRole("link", { name: "Back to Set up your machines" }).click({ timeout: 60_000 })
    await expect(card(phone, "Linux containers").getByText("Signed in", { exact: true })).toBeVisible()
    await expect(containers.getByText("Signed in", { exact: true })).toBeVisible()
    await picture("set-up-done")

    // ChatGPT in the same way, for both machines at once.
    await expect(containers.getByRole("link", { name: "Sign in to ChatGPT on Linux containers" })).toBeVisible()
    await buildBox.getByRole("link", { name: "Sign in to ChatGPT on Build box" }).click()
    await expect(computer("Build box and Linux containers")).toBeChecked()
    await riley.getByRole("textbox", { name: "Name" }).fill("Work")
    await riley.getByRole("button", { name: "Continue" }).click()
    const toOpenAI = riley.getByRole("link", { name: "Continue with ChatGPT" })
    await expect(toOpenAI).toHaveAttribute("href", /^https:/, { timeout: 60_000 })
    await riley.getByRole("link", { name: "Set up your machines" }).click()
    await expect(containers).toContainText(/ChatGPT plan: Work.*Also counts for: Build box\..*Not finished/)
    const [{ id: work }] = await send("GET", "/chatgpt-plans")
    await containers.getByRole("link", { name: "Sign in to Work on Linux containers" }).click()
    await expect(toOpenAI).toHaveAttribute("href", /^https:/, { timeout: 60_000 })
    const address = await toOpenAI.getAttribute("href")
    const sent = await swarm.atOpenAi("sign-in", { address, account: { sub: "riley", email: "riley@example.com" } })
    await riley.getByRole("textbox", { name: "Address of the page that didn't open" }).fill(sent.address)
    await riley.getByRole("button", { name: "Finish" }).click()
    await expect(riley.getByRole("status", { name: "Signed in" })).toContainText("Your agents on Build box and Linux containers can use Work now.", { timeout: 60_000 })
    await riley.getByRole("link", { name: "Back to Set up your machines" }).click()
    await expect(containers.getByText("Signed in", { exact: true })).toHaveCount(2)
    await expect(buildBox.getByText("Signed in", { exact: true })).toHaveCount(2)
    await picture("set-up-chatgpt")
    await send("DELETE", `/chatgpt-plans/${work}`)
    await expect(containers).not.toContainText("ChatGPT plan: Work", { timeout: 60_000 })

    // GitHub is connected once, and then each machine can have it or not.
    await buildBox.getByRole("link", { name: "Connect GitHub for Build box" }).click()
    await riley.getByRole("button", { name: "Connect GitHub", exact: true }).click()
    await expect(riley.getByLabel("Code", { exact: true })).toHaveText(/^ABCD-\d{4}$/)
    // Someone who looks elsewhere meanwhile finds the code again.
    await riley.getByRole("link", { name: "Back to Set up your machines" }).click()
    await buildBox.getByRole("link", { name: "Connect GitHub for Build box" }).click()
    await expect(riley.getByLabel("Code", { exact: true })).toBeVisible()
    swarm.enterCode("riley-example")
    await riley.getByRole("button", { name: "Yes, use it" }).click()
    await expect(riley.getByRole("region", { name: "What riley-example reaches" })).toContainText("riley-example/shop")
    await picture("set-up-github-back")
    await riley.getByRole("link", { name: "Back to Set up your machines" }).click()
    const [onBox, onLinux] = ["Build box", "Linux containers"].map((name) => riley.getByRole("switch", { name: `Use GitHub on ${name}` }))
    await expect(onBox!).toBeChecked()
    await tabTo(onBox!)
    await riley.keyboard.press("Space")
    await expect(onBox!).not.toBeChecked()
    await expect(onLinux!).toBeChecked()
    await riley.reload()
    await expect(onLinux!).toBeChecked()
    await expect(onBox!).not.toBeChecked()
    await picture("set-up-github")
    // Someone who only wants to see the connection isn't sent back.
    await riley.goto("/git")
    await expect(riley.getByRole("region", { name: "What riley-example reaches" })).toBeVisible()
    await expect(riley.getByRole("link", { name: "Back to Set up your machines" })).toHaveCount(0)
    await riley.goto("/set-up")

    // Other tools keep their logins in the sandbox itself, and say whether those work.
    await expect(containers).toContainText("This sandbox's image doesn't have npm.")
    await expect(containers.getByRole("link", { name: /^Sign in to (npm|gh)/ })).toHaveCount(0)
    const inside: { id: string; machineId: string }[] = await send("GET", "/sandboxes")
    const place = inside.find((one) => one.machineId === linux)!.id
    const answer = await riley.request.post(`/api/sandboxes/${place}/commands`, { data: { command: TOOLS }, headers: { "sec-fetch-site": "same-origin" } })
    expect(await answer.text()).toContain('"exit":0')
    await riley.reload()
    await expect(containers).toContainText("only sign in again if gh says that you have to. You probably don't need this")
    await picture("set-up-tools")
    await tabTo(containers.getByRole("link", { name: "Sign in to npm on Linux containers" }))
    await riley.keyboard.press("Enter")
    await expect(riley.getByText("npm keeps the login in this sandbox.")).toBeVisible()
    await riley.getByRole("button", { name: "Sign in to npm" }).click()
    const terminal = riley.getByRole("region", { name: "Terminal", exact: true })
    await expect(terminal).toContainText("Press ENTER")
    // It goes on without the page, which finds it again.
    await riley.reload()
    await expect(terminal).toContainText("Press ENTER")
    await riley.getByRole("button", { name: "Open the link" }).click()
    await expect(dialog).toContainText("https://www.npmjs.com/login?next=/login/cli/1")
    await expect(dialog.getByRole("alert")).toHaveCount(0)
    await picture("set-up-npm")
    await riley.keyboard.press("Escape")
    await expect(dialog).toBeHidden()
    await terminal.click()
    await riley.keyboard.press("Enter")
    await riley.getByRole("link", { name: "Back to Set up your machines" }).click({ timeout: 30_000 })
    await expect(containers.getByRole("link", { name: "Sign in to npm on Linux containers" })).toHaveCount(0)
    await expect(containers.getByText("Signed in", { exact: true })).toHaveCount(2)
    await phone.goto(`/sandboxes/${place}/logins/gh?from=set-up`)
    await expect(phone.getByText("instead of the GitHub connection")).toBeVisible()
    await expect(phone.getByText("so you probably don't need this")).toBeVisible()
    await phone.screenshot({ path: "test-results/phone-set-up-gh-before.png", fullPage: true })
    await phone.getByRole("button", { name: "Sign in to gh" }).click()
    await phone.getByRole("button", { name: "Open the link" }).click({ timeout: 20_000 })
    await expect(phone.getByRole("alert")).toContainText("This address isn't at github.com.")
    await phone.keyboard.press("Escape")
    expect(await phone.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
    await phone.screenshot({ path: "test-results/phone-set-up-gh.png", fullPage: true })
    await phone.getByRole("button", { name: "Cancel" }).click()
    await expect(phone).toHaveURL(/\/set-up$/)
    expect(await send("GET", `/sandboxes/${place}/terminals`)).toEqual([])
    // What the machine doesn't allow is said before anyone tries.
    await expect(containers.getByText("Signing in to gh doesn't work here")).toHaveCount(0)
    await send("PATCH", `/hosts/${host}/machines/${linux}`, {
      network: { network: "proxy", publicInternet: false, destinations: ["api.github.com"] },
    })
    await expect(containers).toContainText("because sandboxes on this machine may not connect to github.com. Ask an administrator to add it")
    await phone.goto(`/sandboxes/${place}/logins/npm?from=set-up`)
    await expect(phone.getByRole("note")).toContainText("may not connect to registry.npmjs.org.")
    await phone.screenshot({ path: "test-results/phone-set-up-npm-blocked.png", fullPage: true })
    // An address can't start anything else.
    await phone.goto(`/sandboxes/${place}/logins/sh`)
    await expect(phone.getByText("Sign in to")).toHaveCount(0)
    await buildBox.getByRole("link", { name: "Open a terminal on Build box" }).click()
    await expect(terminal).toContainText(/[#$]/, { timeout: 20_000 })
    // The list says it in other words than the button for what is left.
    await riley.goto("/")
    await expect(riley.getByRole("cell", { name: "Already set up" }).first()).toBeVisible()
    await riley.goto("/set-up")
    const idle = inside.find((one) => one.machineId === box)!.id
    await send("PATCH", `/sandboxes/${idle}`, { running: false })
    await expect(buildBox).toContainText("Unknown, because the sandbox isn't running.", { timeout: 30_000 })

    // Someone with two sandboxes on a machine still has one card for it.
    await send("POST", `/machines/${linux}/sandboxes`, { name: "Second", personal: true })
    await expect(containers).toHaveCount(1)
    const [first, second] = ["Personal sandbox", "Second"].map((name) => containers.getByRole("group", { name, exact: true }))
    await expect(first!.getByText("Running", { exact: true })).toBeVisible({ timeout: 10_000 })
    await expect(second!.getByText("Stopped", { exact: true })).toBeVisible()
    await expect(second!).toContainText("It can't start now.")
    await expect(second!.getByRole("button", { name: "Start Second" })).toBeDisabled()
    await expect(containers.getByText("Claude plan", { exact: true })).toHaveCount(1)
    await expect(second!.getByRole("switch", { name: "Use GitHub on Linux containers, Second" })).toBeVisible({ timeout: 10_000 })
    await expect(first!.getByRole("switch", { name: "Use GitHub on Linux containers, Personal sandbox" })).toBeChecked()
    await expect(containers.getByRole("button", { name: "Remove Linux containers" })).toHaveCount(0)
    await picture("set-up-two")
    await phone.goto("/set-up")
    await expect(card(phone, "Linux containers").getByRole("group")).toHaveCount(2)
    expect(await phone.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
    await phone.screenshot({ path: "test-results/phone-set-up-two.png", fullPage: true })
    // The other one still needs the login.
    await second!.getByRole("button", { name: "Delete Linux containers, Second" }).click()
    await expect(dialog).toContainText("No session works in it.", { timeout: 30_000 })
    await expect(dialog.getByRole("checkbox")).toHaveCount(0)
    await dialog.getByRole("button", { name: "Delete", exact: true }).click()
    await expect(containers.getByRole("group")).toHaveCount(0, { timeout: 10_000 })

    // The login stays while another machine needs it.
    await buildBox.getByRole("button", { name: "Remove Build box" }).click()
    await expect(dialog).toContainText("No session works in it.", { timeout: 30_000 })
    await expect(dialog.getByRole("checkbox")).toHaveCount(0)
    await dialog.getByRole("button", { name: "Remove", exact: true }).click()
    await expect(choice("Build box")).toBeEnabled({ timeout: 10_000 })
    await expect(choice("Build box")).not.toBeChecked()
    // For Claude and npm.
    await expect(containers.getByText("Signed in", { exact: true })).toHaveCount(2)
    await tabTo(containers.getByRole("button", { name: "Remove Linux containers" }))
    await riley.keyboard.press("Enter")
    await expect(dialog).toContainText("No session works in it.", { timeout: 30_000 })
    await expect(dialog.getByRole("checkbox", { name: "Also sign out of Claude there" })).toBeChecked()
    await expect(dialog).toContainText("No other machine that you set up uses Your Claude plan.")
    await picture("set-up-remove")
    await tabTo(dialog.getByRole("button", { name: "Remove", exact: true }))
    await riley.keyboard.press("Enter")
    await expect(choice("Linux containers")).toBeEnabled({ timeout: 10_000 })
    await expect.poll(() => send("GET", "/claude-plans"), { timeout: 60_000 }).toEqual([])
    expect(problems).toEqual([])
  } finally {
    await swarm.stop()
    // Only the name. A test that failed early never made it.
    if (execFileSync("docker", ["images", "-q", MISSING], { encoding: "utf8" })) execFileSync("docker", ["rmi", MISSING])
  }
})

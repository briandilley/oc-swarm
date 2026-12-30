import { readFile } from "node:fs/promises"

import { devices, expect, test } from "@playwright/test"

import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

// As on a phone in the same network, where nobody vouches for the server's certificate.
test("Alex sets up a new server on a phone and follows a session", async ({ browser }) => {
  test.setTimeout(240_000)
  const swarm = await Swarm.start(true)
  const context = await browser.newContext({ ...devices["iPhone 15"], baseURL: swarm.url, ignoreHTTPSErrors: true })
  const page = await context.newPage()
  // Older versions of Safari may refuse these to such a server, so no page may need them.
  await page.addInitScript(() => {
    window.WebSocket = class {
      constructor() {
        throw new Error("no WebSocket")
      }
    } as unknown as typeof WebSocket
  })
  const send = async (method: string, path: string, data?: object) => {
    const response = await page.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
    expect(response.ok(), `${method} ${path}: ${await response.text()}`).toBe(true)
    const text = await response.text()
    return text && JSON.parse(text)
  }
  try {
    // A browser without an exception stops before it sends anything.
    const stranger = await browser.newPage()
    await expect(stranger.goto(swarm.url)).rejects.toThrow("ERR_CERT_AUTHORITY_INVALID")
    await stranger.close()

    // Someone who leaves out the s ends up in the right place.
    await page.goto(swarm.url.replace("https:", "http:"))
    expect(page.url()).toBe(`${swarm.url}/`)
    await expect(page.getByRole("heading", { name: "This server isn't set up yet" })).toBeVisible()

    expect(swarm.setupLink).toContain(`${swarm.url}/setup/`)
    await page.goto(swarm.setupLink)
    await page.getByLabel("Username").fill("alex")
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
    await page.getByLabel("Repeat password").fill(PASSWORD)
    await page.getByRole("button", { name: "Create administrator" }).click()
    await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()
    const [cookie] = await context.cookies()
    expect(cookie).toMatchObject({ name: "__Host-sign-in", secure: true, httpOnly: true })
    await send("POST", "/sign-out")
    await page.goto("/sign-in")
    await page.getByLabel("Username").fill("alex")
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
    await page.getByRole("button", { name: "Sign in" }).click()
    await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()

    // The host needs nothing but what the page shows.
    const { id: host } = await send("POST", "/hosts", { name: "Studio" })
    await page.goto(`/hosts/${host}`)
    await page.getByRole("button", { name: "Create a code", exact: true }).click()
    const dialog = page.getByRole("dialog")
    const { fingerprint } = await send("GET", "/status")
    await expect(dialog.getByText(`./deploy/host ${swarm.url} --fingerprint ${fingerprint}`, { exact: true })).toBeVisible()
    const hostCode = await dialog.locator("pre").nth(2).innerText()
    await page.screenshot({ path: "test-results/phone-join-command.png" })
    await dialog.getByRole("button", { name: "By hand", exact: true }).click()
    const command = await dialog.getByText("swarm-worker join").innerText()
    expect(command).toBe(`swarm-worker join ${swarm.url} --fingerprint ${fingerprint}`)
    await dialog.getByRole("button", { name: "Copy command by hand" }).scrollIntoViewIfNeeded()
    await page.screenshot({ path: "test-results/phone-join-by-hand.png" })
    await swarm.joinHost(host, hostCode, command)
    await expect.poll(async () => (await send("GET", `/hosts/${host}`)).online).toBe(true)

    // What Alex compares when connecting OpenCode.
    await page.goto("/device")
    await expect(page.getByText(fingerprint.match(/.{4}/g).join(" "))).toBeVisible()
    await page.screenshot({ path: "test-results/phone-fingerprint.png" })

    const [{ id: person }] = await send("GET", "/people")
    await send("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
    const [{ id: machine }] = (await send("GET", `/hosts/${host}`)).machines
    await send("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
    await send("PATCH", `/hosts/${host}/machines/${machine}`, {
      sandboxes: await swarm.sandboxes("alpine:3.20"),
      network: { network: "proxy" },
    })
    const service = { provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
    const { id: connection } = await send("POST", "/ai-connections", { name: "Work", ...service })
    // The stand-in has no certificate.
    swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
    const { id } = await send("POST", "/sessions", {
      machineId: machine,
      aiConnectionId: connection,
      model: "test-model",
      text: "$ echo from-the-phone\nThe first half ... and the second",
    })
    await page.goto(`/sessions/${id}`)
    await page.getByRole("button", { name: "Allow once" }).click({ timeout: 60_000 })
    await expect(page.getByText("The first half", { exact: true })).toBeVisible({ timeout: 20_000 })
    swarm.finishReply()
    await expect(page.getByText("The first half and the second", { exact: true })).toBeVisible()
    await page.screenshot({ path: "test-results/phone-session.png" })

    const session = page.url()

    // Files, both ways.
    await page.getByRole("link", { name: "Files", exact: true }).click()
    const [chooser] = await Promise.all([
      page.waitForEvent("filechooser"),
      page.getByRole("button", { name: "Upload files" }).tap(),
    ])
    const text = "const greeting = 'hello' // from the phone, with more words than fit on one line of it\n"
    await chooser.setFiles({ name: "a-long-name-without-any-place-to-break-it.ts", mimeType: "text/plain", buffer: Buffer.from(text) })
    const table = page.getByRole("table", { name: "Files" })
    await expect(table.getByRole("link")).toHaveText(["a-long-name-without-any-place-to-break-it.ts"])
    const fits = async () =>
      expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0)
    await fits()
    await page.screenshot({ path: "test-results/phone-files.png" })
    const save = async (press: () => Promise<void>) => {
      const [download] = await Promise.all([page.waitForEvent("download"), press()])
      return readFile(await download.path())
    }
    await page.getByRole("button", { name: "Download folder" }).tap()
    await expect(dialog).toContainText("1 file, 87 bytes, as one zip file.")
    await page.waitForTimeout(300)
    await page.screenshot({ path: "test-results/phone-download.png" })
    const zip = await save(() => dialog.getByRole("link", { name: "Download" }).tap())
    expect(zip.subarray(0, 2).toString()).toBe("PK")
    await expect(dialog.getByRole("status")).toHaveText("The server has sent all of it.")
    await dialog.getByRole("button", { name: "Close" }).tap()
    await table.getByRole("link").tap()
    await expect(page.getByLabel("Contents")).toContainText("from the phone")
    await fits()
    await page.screenshot({ path: "test-results/phone-file.png" })
    expect((await save(() => page.getByRole("link", { name: "Download" }).tap())).toString()).toBe(text)

    // A terminal next to the agent, with keys that a phone lacks.
    await page.goto(session)
    await page.getByRole("link", { name: "Open a terminal" }).click()
    const terminal = page.getByRole("region", { name: "Terminal", exact: true })
    await expect(terminal).toContainText(/\/workspace [#$]/, { timeout: 20_000 })
    const protocol = await page.evaluate(() => (performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming).nextHopProtocol)
    expect(protocol).toBe("h2")
    const field = page.getByRole("textbox", { name: "Text to type" })
    const type = async (text: string) => {
      await field.fill(text)
      await page.getByRole("button", { name: "Send" }).click()
      await expect(field).toHaveValue("")
    }
    for (const [name, value] of Object.entries({ autocomplete: "off", autocorrect: "off", autocapitalize: "none", spellcheck: "false" }))
      await expect(field).toHaveAttribute(name, value)
    await type("echo he''llo")
    await expect(terminal).toContainText("hello")
    await page.getByRole("button", { name: "Up", exact: true }).click()
    await page.getByRole("button", { name: "Enter", exact: true }).click()
    await expect(terminal).toContainText(/hello.*hello/)
    await type("sleep 1000 || echo stop''ped")
    await page.getByRole("button", { name: "Ctrl+C" }).click()
    await type("printf 'Password: '; stty -echo; read word; stty echo; echo ${#word} letters")
    await expect(terminal).toContainText("Password: ")
    const isHidden = () => field.evaluate((field) => getComputedStyle(field).getPropertyValue("-webkit-text-security") === "disc")
    expect(await isHidden()).toBe(false)
    await page.getByRole("switch", { name: "Hide what I type" }).click()
    expect(await isHidden()).toBe(true)
    await field.fill("secret")
    await page.screenshot({ path: "test-results/phone-terminal.png" })
    await page.getByRole("button", { name: "Send" }).click()
    await expect(terminal).toContainText("6 letters")
    await expect(terminal).not.toContainText("secret")
    await fits()

    // The phone loses its network, and what runs goes on.
    await type("clear; for n in 1 2 3 4 5 6; do echo tick$n; sleep 1; done")
    await expect(terminal).toContainText("tick1")
    await context.setOffline(true)
    await expect(page.getByText("Can't reach the server.")).toBeVisible({ timeout: 40_000 })
    await context.setOffline(false)
    await expect(terminal).toContainText("tick6", { timeout: 20_000 })
    await expect(page.getByText("Can't reach the server.")).toBeHidden()
    await type("echo aga''in")
    await expect(terminal).toContainText(/tick1.*tick2.*tick3.*tick4.*tick5.*tick6.*again/)

    // Signing in to Claude, with its page in another tab. Nothing here reaches the real one.
    await context.route("https://claude.ai/**", (route) => route.fulfill({ contentType: "text/html", body: "<title>Your code is right</title>" }))
    await page.goto("/ai/claude")
    await page.getByRole("button", { name: "Continue" }).tap()
    await page.getByRole("button", { name: "Sign in with your plan" }).tap({ timeout: 90_000 })
    await expect(terminal).toContainText("Paste code here", { timeout: 20_000 })
    await fits()
    await page.getByRole("button", { name: "Open the link" }).tap()
    await expect(dialog).toContainText("Claude Code wrote this address.")
    await page.waitForTimeout(300)
    await page.screenshot({ path: "test-results/phone-claude-link.png" })
    const [approval] = await Promise.all([context.waitForEvent("page"), dialog.getByRole("link", { name: "Open" }).tap()])
    await expect(approval).toHaveTitle("Your code is right")
    expect(approval.url()).toMatch(/^https:\/\/claude\.ai\/oauth\/authorize\?kind=plan&state=[0-9a-f]{320}&end=1$/)
    // The phone has no network for a moment when Alex comes back.
    await context.setOffline(true)
    await approval.close()
    await expect(page.getByText("Can't reach the server.")).toBeVisible({ timeout: 40_000 })
    await context.setOffline(false)
    await expect(page.getByText("Can't reach the server.")).toBeHidden({ timeout: 20_000 })
    const code = page.getByRole("textbox", { name: "Code from Claude" })
    for (const [name, value] of Object.entries({ autocomplete: "off", autocorrect: "off", autocapitalize: "none", spellcheck: "false" }))
      await expect(code).toHaveAttribute(name, value)
    await code.fill("right")
    await fits()
    await page.screenshot({ path: "test-results/phone-claude.png", fullPage: true })
    await page.getByRole("button", { name: "Send" }).tap()
    await expect(page.getByRole("status")).toContainText("can use Your Claude plan now", { timeout: 60_000 })
  } finally {
    await swarm.stop()
    await context.close()
  }
})

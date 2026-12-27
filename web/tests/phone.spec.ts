import { readFile } from "node:fs/promises"

import { devices, expect, test } from "@playwright/test"

import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

// As on a phone in the same network, where nobody vouches for the server's certificate.
test("Alex sets up a new server on a phone and follows a session", async ({ browser }) => {
  const swarm = await Swarm.start(true)
  const context = await browser.newContext({ ...devices["iPhone 15"], baseURL: swarm.url, ignoreHTTPSErrors: true })
  const page = await context.newPage()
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
    const command = await dialog.getByText("swarm-worker join").innerText()
    const { fingerprint } = await send("GET", "/status")
    expect(command).toBe(`swarm-worker join ${swarm.url} --fingerprint ${fingerprint}`)
    await page.screenshot({ path: "test-results/phone-join-command.png" })
    await swarm.joinHost(host, await dialog.locator("pre").last().innerText(), command)
    await expect.poll(async () => (await send("GET", `/hosts/${host}`)).online).toBe(true)

    // What Alex compares when connecting OpenCode.
    await page.goto("/device")
    await expect(page.getByText(fingerprint.match(/.{4}/g).join(" "))).toBeVisible()
    await page.screenshot({ path: "test-results/phone-fingerprint.png" })

    const [{ id: person }] = await send("GET", "/people")
    await send("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
    const [{ id: machine }] = (await send("GET", `/hosts/${host}`)).machines
    await send("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
    await send("PATCH", `/hosts/${host}/machines/${machine}`, { sandboxes: await swarm.sandboxes("alpine:3.20") })
    const service = { provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
    const { id: connection } = await send("POST", "/ai-connections", { name: "Work", ...service })
    // The stand-in has no certificate.
    swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1'")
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
  } finally {
    await swarm.stop()
    await context.close()
  }
})

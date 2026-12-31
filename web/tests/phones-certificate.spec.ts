import { request } from "node:https"

import { devices, expect, type Page, test } from "@playwright/test"

import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

/** What the app gets for a code, on a phone that trusts nothing or this. */
function connect(url: string, code: string, trusts?: Buffer) {
  const pem = trusts && `-----BEGIN CERTIFICATE-----\n${trusts.toString("base64")}\n-----END CERTIFICATE-----\n`
  return new Promise<number>((done, fail) => {
    const asks = request(`${url}/auth/connect/${code}`, { ca: pem ?? [], headers: { accept: "application/json" }, agent: false })
    asks.on("response", (response) => done(response.resume().statusCode!)).on("error", fail).end()
  })
}

test("without a domain, Alex's phone first has to trust the swarm", async ({ browser }) => {
  const swarm = await Swarm.start(true, "phones_certificate")
  const context = await browser.newContext({ baseURL: swarm.url, ignoreHTTPSErrors: true })
  const page = await context.newPage()
  const button = (name: string) => page.getByRole("button", { name, exact: true })
  const codes: { code: string; urls: string[] }[] = []
  const listen = (page: Page) =>
    page.on("response", async (response) => {
      if (response.url().endsWith("/api/phones/code") && response.request().method() === "POST") codes.push(await response.json())
    })
  listen(page)
  const fits = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)
  try {
    await page.goto(swarm.setupLink)
    await page.getByLabel("Username").fill("alex")
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
    await page.getByLabel("Repeat password").fill(PASSWORD)
    await button("Create administrator").click()
    await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()
    await swarm.restart({ SWARM_PHONES: "/nowhere/keeper.sock", SWARM_PHONES_PORT: "0" })

    // The steps are in the order in which the phone needs them.
    await page.goto("/phones/add")
    const steps = page.getByRole("region", { name: "1. Have the phone trust the swarm" })
    await expect(steps.getByRole("listitem")).toHaveText([/^Get the certificate/, /^Install it/, /^Turn it on. Installing alone isn't enough/])
    await expect(steps.getByRole("img", { name: "QR code for the certificate" })).toBeVisible()
    await expect(page.getByRole("region", { name: "2. Connect OpenCode Mobile" })).toBeVisible()
    await steps.getByText("What this certificate can do, and how to remove it").click()
    await expect(steps.getByText(/^([0-9A-F]{2} ){31}[0-9A-F]{2}$/)).toBeVisible()
    await expect(steps).toContainText("Remove Profile")
    await page.screenshot({ path: "test-results/phone-certificate.png", fullPage: true })
    await steps.getByText("Android", { exact: true }).click()
    await expect(steps.getByRole("listitem")).toHaveText([/^Get the certificate/, /CA certificate/])
    await page.screenshot({ path: "test-results/phone-certificate-android.png", fullPage: true })

    // What the phone's camera opens, with nobody signed in.
    const address = (await steps.getByText(/^http:/).textContent())!
    const phone = await browser.newContext({ ...devices["iPhone 15"] })
    const plain = await phone.newPage()
    await plain.goto(address)
    await expect(plain.getByRole("heading", { name: "Have this phone trust the swarm" })).toBeVisible()
    await plain.screenshot({ path: "test-results/phone-certificate-plain.png", fullPage: true })
    expect(await fits(plain)).toBe(true)
    const file = await plain.getByRole("link", { name: "Get the certificate" }).getAttribute("href")
    const certificate = Buffer.from(await (await fetch(new URL(file!, address))).arrayBuffer())
    await phone.close()

    // The switch is still off.
    await button("Show a QR code").click()
    await expect.poll(() => codes.length).toBe(1)
    const { code, urls } = codes[0]!
    expect(urls).toEqual([address.replace("http:", "https:").replace(/\/$/, "")])
    const hint = page.getByRole("status").filter({ hasText: "A phone broke off the connection" })
    await expect(page.getByRole("img", { name: "QR code for OpenCode Mobile" })).toBeVisible()
    await expect(page.getByText("If an iPhone can't connect at the first try, allow OpenCode in Settings")).toBeVisible()
    await expect(hint).toHaveCount(0)
    await expect(connect(urls[0]!, code)).rejects.toThrow(/certificate/)
    await expect(hint).toContainText("Certificate Trust Settings")
    await page.screenshot({ path: "test-results/phone-not-trusted.png", fullPage: true })

    // Now it's on, and the same code works.
    const answer = connect(urls[0]!, code, certificate)
    await button("Yes, it's mine").click()
    expect(await answer).toBe(200)
    await expect(page.getByRole("status")).toContainText("Your phone is added")
    await button("Add another phone").click()
    await button("Show a QR code").click()
    await expect.poll(() => codes.length).toBe(2)
    await expect(connect(urls[0]!, codes[1]!.code)).rejects.toThrow(/certificate/)
    // Another phone at the same address got through, so nobody knows what this was.
    await page.waitForResponse((response) => response.url().endsWith("/api/phones/code"))
    await page.waitForResponse((response) => response.url().endsWith("/api/phones/code"))
    await expect(hint).toHaveCount(0)

    // On the phone itself, links lead there instead of pictures.
    const own = await browser.newContext({
      ...devices["iPhone 15"],
      baseURL: swarm.url,
      ignoreHTTPSErrors: true,
      storageState: await context.storageState(),
    })
    const small = await own.newPage()
    listen(small)
    await small.goto("/phones/add")
    await expect(small.getByRole("link", { name: "Open the page with the certificate" })).toHaveAttribute("href", address)
    await expect(small.getByRole("img", { name: "QR code for the certificate" })).toHaveCount(0)
    await small.screenshot({ path: "test-results/phone-certificate-phone.png", fullPage: true })
    expect(await fits(small)).toBe(true)
    await small.getByRole("button", { name: "Add this phone" }).click()
    const link = await small.getByRole("link", { name: "Open OpenCode Mobile" }).getAttribute("href")
    expect(new URL(link!).searchParams.getAll("url")).toEqual(urls)
    await own.close()

    // Without encryption, only if an administrator allows it.
    const open = page.getByRole("region", { name: "Or connect without encryption" })
    await page.goto("/phones/add")
    await expect(steps).toBeVisible()
    await expect(open).toHaveCount(0)
    await page.goto("/people")
    const allow = page.getByRole("switch", { name: "Allow phones without encryption" })
    await expect(allow).not.toBeChecked()
    // The input itself is hidden behind what people see of a switch.
    const flip = () => allow.click({ force: true })
    await flip()
    const asks = page.getByRole("dialog")
    await expect(asks).toContainText("their sign-in, all conversations, and what agents write")
    // It fades in.
    await expect(asks).toHaveCSS("opacity", "1")
    await page.screenshot({ path: "test-results/phone-unencrypted-warning.png" })
    await asks.getByRole("button", { name: "Cancel" }).click()
    await expect(allow).not.toBeChecked()
    await flip()
    await asks.getByRole("button", { name: "Allow them" }).click()
    await expect(allow).toBeChecked()
    await expect(asks).toHaveCount(0)
    await page.screenshot({ path: "test-results/phone-unencrypted-people.png", fullPage: true })

    await page.goto("/phones/add")
    await expect(open).toContainText("Others in your network can read along")
    await page.screenshot({ path: "test-results/phone-unencrypted-add.png", fullPage: true })
    await open.getByRole("button", { name: "Show a QR code without encryption" }).click()
    await expect.poll(() => codes.length).toBe(4)
    const last = codes.at(-1)!
    expect(last.urls).toEqual([address.replace(/\/$/, "")])
    const gets = fetch(`${last.urls[0]}/auth/connect/${last.code}`, { headers: { accept: "application/json" } })
    await button("Yes, it's mine").click()
    expect((await gets).status).toBe(200)
    await page.goto("/sign-ins")
    await expect(page.getByRole("row", { name: /OpenCode Mobile, without encryption/ })).toHaveCount(1)
    await page.goto("/people")
    await flip()
    await expect(asks).toContainText("This signs out one phone at once.")
    await asks.getByRole("button", { name: "Stop them" }).click()
    await expect(allow).not.toBeChecked()
    await page.goto("/sign-ins")
    await expect(page.getByRole("row", { name: /OpenCode Mobile/ })).not.toHaveCount(0)
    await expect(page.getByRole("row", { name: /without encryption/ })).toHaveCount(0)

    // The server moved.
    await page.route("**/api/phones", async (route) => {
      const response = await route.fetch()
      const state = await response.json()
      await route.fulfill({ json: { ...state, waits: null, certificate: { ...state.certificate, isNew: true } } })
    })
    await page.goto("/sign-ins")
    await expect(page.getByRole("status")).toContainText("Your phones have to be added again")
    await page.screenshot({ path: "test-results/phone-certificate-new.png", fullPage: true })
  } finally {
    await context.close()
    await swarm.stop()
  }
})

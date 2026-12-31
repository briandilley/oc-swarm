import { devices, expect, type Page, test } from "@playwright/test"

import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

/** What the app sends for a code, and the status and token that it gets. */
async function connect(url: string, code: string) {
  const response = await fetch(`${url}/auth/connect/${code}`, { headers: { accept: "application/json" } })
  return { status: response.status, token: ((await response.json()) as { token?: string }).token }
}

test("Alex adds a phone, and refuses one that isn't theirs", async ({ browser }) => {
  const swarm = await Swarm.start(false, "phones")
  const context = await browser.newContext({ baseURL: swarm.url })
  const page = await context.newPage()
  const button = (name: string) => page.getByRole("button", { name, exact: true })
  /** Codes that the page got, because no test here can read a picture. */
  const codes: { code: string; urls: string[] }[] = []
  const listen = (page: Page) =>
    page.on("response", async (response) => {
      if (response.url().endsWith("/api/phones/code") && response.request().method() === "POST") codes.push(await response.json())
    })
  listen(page)
  const newest = async (count: number) => {
    await expect.poll(() => codes.length).toBe(count)
    return codes.at(-1)!.code
  }
  try {
    await page.goto(swarm.setupLink)
    await page.getByLabel("Username").fill("alex")
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
    await page.getByLabel("Repeat password").fill(PASSWORD)
    await button("Create administrator").click()
    await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()

    // Without anything for phones, no page says anything about them.
    await page.goto("/sign-ins")
    await expect(page.getByRole("link", { name: "Connect a device" })).toBeVisible()
    await expect(page.getByRole("link", { name: "Add a phone" })).toHaveCount(0)
    await page.goto("/phones/add")
    await expect(button("Show a QR code")).toHaveCount(0)
    await page.goto("/people")
    await expect(page.getByRole("heading", { name: "Sign-in provider" })).toBeVisible()
    await expect(page.getByRole("heading", { name: "Phones" })).toHaveCount(0)

    await swarm.restart({ SWARM_PHONES: "/nowhere/keeper.sock" })
    await page.goto("/sign-ins")
    await page.getByRole("link", { name: "Add a phone" }).click()
    await expect(page.getByRole("heading", { name: "Add a phone", level: 1 })).toBeVisible()
    // This is a computer, so there is nothing to open.
    await expect(button("Add this phone")).toHaveCount(0)
    await page.screenshot({ path: "test-results/phone-add.png", fullPage: true })
    await button("Show a QR code").click()
    await expect(page.getByRole("img", { name: "QR code for OpenCode Mobile" })).toBeVisible()
    await expect(page.getByText("tap Scan Code, or Scan Pairing Code")).toBeVisible()
    // With a domain, the app may never need the network at home.
    await expect(page.getByText("Local Network")).toHaveCount(0)
    await page.getByRole("textbox", { name: "What you call this phone" }).fill("Alex's phone")
    await page.screenshot({ path: "test-results/phone-code.png", fullPage: true })
    await page.emulateMedia({ colorScheme: "dark" })
    await page.screenshot({ path: "test-results/phone-code-dark.png", fullPage: true })
    await page.emulateMedia({ colorScheme: null })

    // Someone whose camera opens the link instead of the app learns why, and the code still works.
    const other = await context.newPage()
    await other.goto(`/auth/connect/${await newest(1)}`)
    await expect(other.getByRole("heading", { name: "This is for OpenCode Mobile" })).toBeVisible()
    await other.close()
    let phone = connect(swarm.url, await newest(1))
    const question = page.getByRole("region", { name: "A phone read your code. Is it yours?" })
    await expect(question).toBeVisible()
    await expect(question).toContainText("It gets the sessions of alex.")
    await page.screenshot({ path: "test-results/phone-asks.png", fullPage: true })
    await button("Yes, it's mine").click()
    await expect(page.getByRole("status")).toContainText("Your phone is added")
    await expect(page.getByRole("status")).toContainText("turn on Allow Notifications")
    expect(await phone).toMatchObject({ status: 200, token: expect.stringMatching(/^9999999999\./) })

    // The container isn't there, and the page says so once the phone needs it.
    const wait = page.getByRole("status").filter({ hasText: "Phones can't connect right now" })
    await expect(wait).toHaveCount(0)
    const { token } = await phone
    const headers = { authorization: `Basic ${Buffer.from(`opencode:${token}`).toString("base64")}` }
    expect((await fetch(`${swarm.url}/api/info`, { headers })).status).toBe(503)
    const signedIn = await context.newPage()
    await signedIn.goto("/sign-ins")
    await expect(signedIn.getByRole("status")).toContainText("Phones can't connect right now")
    await signedIn.route("**/api/phones", (route) => route.fulfill({ json: { waits: "full" } }))
    await signedIn.reload()
    await expect(signedIn.getByRole("status")).toContainText("Your phone has to wait")
    await signedIn.screenshot({ path: "test-results/phone-waits.png", fullPage: true })
    await signedIn.close()

    await button("Add another phone").click()
    await button("Show a QR code").click()
    phone = connect(swarm.url, await newest(2))
    await expect(question).toBeVisible()
    await button("Refuse").click()
    await expect(page.getByRole("status")).toContainText("Refused")
    expect((await phone).status).toBe(401)

    // Nobody answers this one.
    await button("Make a new code").click()
    await button("Show a QR code").click()
    phone = connect(swarm.url, await newest(3))
    await expect(question).toBeVisible()
    await expect(page.getByRole("status")).toContainText("This code doesn't work any more", { timeout: 20_000 })
    expect((await phone).status).toBe(401)

    await page.getByRole("link", { name: "See where you're signed in" }).click()
    const row = page.getByRole("row", { name: /Alex's phone.*OpenCode Mobile/ })
    await expect(row).toBeVisible()
    await expect(page.getByRole("row", { name: /OpenCode Mobile/ })).toHaveCount(1)
    await page.screenshot({ path: "test-results/phone-listed.png", fullPage: true })
    await button("Sign out Alex's phone").click()
    await expect(row).toHaveCount(0)

    // Notifications are for everyone, or for nobody.
    await page.goto("/people")
    const notifications = page.getByRole("switch", { name: "Send notifications" })
    await expect(notifications).toBeChecked()
    // This server isn't open to the network, so there is nothing to choose.
    await expect(page.getByRole("switch", { name: "Allow phones without encryption" })).toHaveCount(0)
    await page.getByRole("region", { name: "Phones" }).screenshot({ path: "test-results/phone-notifications.png" })
    await notifications.click({ force: true })
    await expect(notifications).not.toBeChecked()
    await page.reload()
    await expect(notifications).not.toBeChecked()

    // On the phone itself, a button leads to the app, and there is nobody else to ask.
    const own = await browser.newContext({ ...devices["iPhone 15"], baseURL: swarm.url, storageState: await context.storageState() })
    const small = await own.newPage()
    listen(small)
    await small.goto("/phones/add")
    await small.screenshot({ path: "test-results/phone-add-phone.png", fullPage: true })
    await small.getByRole("button", { name: "Add this phone" }).click()
    const link = await small.getByRole("link", { name: "Open OpenCode Mobile" }).getAttribute("href")
    const code = await newest(4)
    const wanted = { code, url: swarm.url, name: "Swarm" }
    expect(link).toBe(`opencode-ios://pair?code=${code}&url=${encodeURIComponent(swarm.url)}&name=Swarm`)
    expect(Object.fromEntries(new URL(link!).searchParams)).toEqual(wanted)
    expect((await connect(swarm.url, code)).status).toBe(200)
    await expect(small.getByRole("status")).toContainText("Your phone is added")
    const overflow = await small.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
    expect(overflow).toBeLessThanOrEqual(0)
    await own.close()
  } finally {
    await context.close()
    await swarm.stop()
  }
})

import { type Browser, expect, type Page, test } from "@playwright/test"

import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

// Each test continues where the last one stopped.
test.describe.configure({ mode: "serial" })

let swarm: Swarm
let alex: Page
let riley: Page
/** Changes what Alex's device does. */
let device: Awaited<ReturnType<typeof withDevice>>
const problems: string[] = []

/** A browser on a device that can keep passkeys, and whose owner unlocks them at once. */
async function withDevice(page: Page) {
  const browser = await page.context().newCDPSession(page)
  await browser.send("WebAuthn.enable")
  const options = {
    protocol: "ctap2",
    transport: "internal",
    hasResidentKey: true,
    hasUserVerification: true,
    isUserVerified: true,
    automaticPresenceSimulation: true,
  } as const
  let { authenticatorId } = await browser.send("WebAuthn.addVirtualAuthenticator", { options })
  return {
    unlocks: (isUserVerified: boolean) =>
      browser.send("WebAuthn.setUserVerified", { authenticatorId, isUserVerified }),
    /** Loses all passkeys. */
    replace: async () => {
      await browser.send("WebAuthn.removeVirtualAuthenticator", { authenticatorId })
      authenticatorId = (await browser.send("WebAuthn.addVirtualAuthenticator", { options })).authenticatorId
    },
  }
}

async function open(browser: Browser, url = swarm.url) {
  const context = await browser.newContext({ baseURL: url, ignoreHTTPSErrors: true })
  const page = await context.newPage()
  page.on("pageerror", (error) => problems.push(error.message))
  page.on("console", (message) => {
    // The browser logs every refused request, and some here are meant to be refused.
    if (message.type() === "error" && !message.text().startsWith("Failed to load resource")) problems.push(message.text())
  })
  return page
}

const heading = (page: Page, name: string) => expect(page.getByRole("heading", { name, level: 1 })).toBeVisible()
const dialog = (page: Page) => page.getByRole("dialog")
async function press(page: Page, name: string) {
  await expect(dialog(page)).toHaveCount(0)
  await page.getByRole("button", { name, exact: true }).click()
}
async function menu(page: Page, account: string, item: string) {
  await press(page, `Account: ${account}`)
  await page.getByRole("menuitem", { name: item }).click()
}
const picture = async (page: Page, name: string) => {
  await page.screenshot({ path: `test-results/passkeys-${name}.png`, fullPage: true, animations: "disabled" })
}

/** Everyone proved long ago who they are. */
const later = () => swarm.database("UPDATE sign_ins SET confirmed_at = now() - interval '11 minutes'")

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(false, "passkeys")
  alex = await open(browser)
  riley = await open(browser)
  device = await withDevice(alex)
  await withDevice(riley)
})

test.afterAll(() => swarm?.stop())

test.afterEach(() => expect(problems).toEqual([]))

test("Alex sets up the server without a password", async () => {
  await alex.goto(swarm.setupLink)
  await expect(alex.getByRole("button", { name: "Use a passkey" })).toBeVisible()
  await picture(alex, "set-up")
  await press(alex, "Use a passkey")
  await expect(alex.getByRole("alert")).toContainText("username")
  await alex.getByLabel("Username").fill("alex")
  await press(alex, "Use a passkey")
  await heading(alex, "Your machines")

  await menu(alex, "alex", "Sign out")
  await heading(alex, "Sign in")
  await picture(alex, "sign-in")
  await press(alex, "Sign in with a passkey")
  await heading(alex, "Your machines")
})

test("Alex adds, renames and removes passkeys", async () => {
  await menu(alex, "alex", "How you sign in")
  await heading(alex, "How you sign in")
  await expect(alex.getByText("You have no password")).toBeVisible()
  const only = alex.getByRole("row", { name: /Chrome on Windows/ })
  await expect(only).toContainText("Can't be removed, because it's your only way to sign in")
  await expect(only.getByRole("button", { name: /^Remove/ })).toHaveCount(0)
  await picture(alex, "only-one")
  // Its device has one already.
  await press(alex, "Add passkey")
  await dialog(alex).getByRole("button", { name: "Continue" }).click()
  await expect(dialog(alex).getByText("You already have a passkey there.")).toBeVisible()
  await alex.keyboard.press("Escape")

  await device.replace()
  await press(alex, "Add passkey")
  await dialog(alex).getByLabel("Name").fill("Security key")
  await picture(alex, "add")
  await dialog(alex).getByRole("button", { name: "Continue" }).click()
  await expect(alex.getByRole("row", { name: /Security key .* Not yet/ })).toBeVisible()
  await press(alex, "Rename Chrome on Windows")
  await dialog(alex).getByLabel("Name").fill("Old laptop")
  await dialog(alex).getByRole("button", { name: "Save" }).click()
  await expect(alex.getByRole("row", { name: /Old laptop/ })).toBeVisible()
  await picture(alex, "ways")
  await press(alex, "Remove Old laptop")
  await expect(dialog(alex)).toContainText("Browsers that are signed in stay signed in.")
  await picture(alex, "remove")
  await dialog(alex).getByRole("button", { name: "Remove" }).click()
  await expect(alex.getByRole("row", { name: /Old laptop/ })).toHaveCount(0)
})

test("Alex confirms that it's them after a while", async () => {
  later()
  const confirm = alex.getByRole("region", { name: "Confirm that it's you" })
  await expect(confirm).toBeVisible({ timeout: 10_000 })
  await expect(alex.getByRole("button", { name: "Add passkey" })).toBeDisabled()
  await expect(confirm.getByLabel("Password", { exact: true })).toHaveCount(0)
  await device.unlocks(false)
  await press(alex, "Use a passkey")
  await expect(confirm.getByRole("alert")).toHaveText(
    "Your browser didn't use a passkey. Try again, or choose another way.",
  )
  await device.unlocks(true)
  await press(alex, "Use a passkey")
  await expect(confirm).toBeHidden()
  await expect(alex.getByRole("button", { name: "Add passkey" })).toBeEnabled()
})

test("Riley replaces a password with a passkey, and gets back in after losing it", async ({ browser }) => {
  await alex.goto("/people")
  await press(alex, "Add person")
  await dialog(alex).getByLabel("Username").fill("riley")
  await dialog(alex).getByRole("button", { name: "Add person" }).click()
  await heading(alex, "riley")
  const createLink = async (button: string) => {
    await press(alex, button)
    const link = await dialog(alex).locator("pre").innerText()
    await dialog(alex).getByRole("button", { name: "Done" }).click()
    return link
  }
  await riley.goto(await createLink("Create a link"))
  await heading(riley, "Choose how you sign in")
  await picture(riley, "link")
  await riley.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await riley.getByLabel("Repeat password").fill(PASSWORD)
  await press(riley, "Save and sign in")
  await heading(riley, "Your machines")

  await riley.goto("/ways-to-sign-in")
  later()
  await riley.reload()
  const confirm = riley.getByRole("region", { name: "Confirm that it's you" })
  await confirm.getByLabel("Password", { exact: true }).fill("wrong horse battery")
  await confirm.getByRole("button", { name: "Confirm" }).click()
  await expect(confirm.getByRole("alert")).toHaveText("That isn't your password.")
  await picture(riley, "confirm")
  await confirm.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await confirm.getByRole("button", { name: "Confirm" }).click()
  await expect(confirm).toBeHidden()
  await expect(riley.getByText("It's your only way to sign in, so you can't remove it.")).toBeVisible()
  await expect(riley.getByRole("button", { name: "Remove password" })).toHaveCount(0)
  await press(riley, "Add passkey")
  await dialog(riley).getByRole("button", { name: "Continue" }).click()
  await expect(riley.getByRole("button", { name: /^Remove Chrome/ })).toBeVisible()
  await press(riley, "Remove password")
  await dialog(riley).getByRole("button", { name: "Remove password" }).click()
  await expect(riley.getByText("You have no password")).toBeVisible()

  // Someone who signed in with the old password doesn't stay.
  await press(riley, "Choose a password")
  await expect(dialog(riley)).toContainText("All your other browsers are signed out, and their terminals end.")
  await picture(riley, "password")
  await dialog(riley).getByLabel("Password", { exact: true }).fill(PASSWORD)
  await dialog(riley).getByLabel("Repeat password").fill("something else entirely")
  await dialog(riley).getByRole("button", { name: "Save password" }).click()
  await expect(dialog(riley).getByText("The two passwords don't match.")).toBeVisible()
  await dialog(riley).getByLabel("Repeat password").fill(PASSWORD)
  await dialog(riley).getByRole("button", { name: "Save password" }).click()
  await expect(riley.getByText("Your other browsers are signed out.")).toBeVisible()
  await expect(riley.getByText("You have a password")).toBeVisible()
  await expect(riley.getByRole("button", { name: "Change password" })).toBeVisible()

  // Lost, so a new device starts over with a link.
  const link = await createLink("Create a link")
  const phone = await open(browser)
  await withDevice(phone)
  await phone.goto("/")
  await press(phone, "Sign in with a passkey")
  await expect(phone.getByRole("alert")).toContainText("Your browser didn't use a passkey.")
  await phone.goto(link)
  await expect(phone.getByText("Your earlier password and passkeys stop working")).toBeVisible()
  await picture(phone, "start-over")
  await press(phone, "Use a passkey")
  await heading(phone, "Your machines")
  await riley.goto("/")
  await heading(riley, "Sign in")
  // Its device still offers the old one.
  await press(riley, "Sign in with a passkey")
  await expect(riley.getByRole("alert")).toContainText("This server doesn't accept that passkey.")
  await phone.context().close()
})

test("pages say where passkeys work, and what is missing if they can't", async ({ browser }) => {
  // The same server at an address that passkeys don't belong to.
  const elsewhere = await open(browser, swarm.url.replace("localhost", "127.0.0.1"))
  await elsewhere.goto("/")
  await heading(elsewhere, "Sign in")
  await expect(elsewhere.getByText(`To use a passkey, open ${swarm.url}.`)).toBeVisible()
  await expect(elsewhere.getByRole("button", { name: /passkey/ })).toHaveCount(0)
  await picture(elsewhere, "other-address")
  await elsewhere.context().close()

  // One with its own certificate and no name, as on a home network.
  const home = await Swarm.start(true, "bare")
  try {
    const page = await open(browser, home.url)
    await withDevice(page)
    await page.goto(home.setupLink)
    await expect(page.getByLabel("Username")).toBeVisible()
    await expect(page.getByRole("button", { name: /passkey/ })).toHaveCount(0)
    await page.getByLabel("Username").fill("alex")
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
    await page.getByLabel("Repeat password").fill(PASSWORD)
    await press(page, "Create administrator")
    await heading(page, "Your machines")
    await page.goto("/ways-to-sign-in")
    await expect(page.getByText("Passkeys don't work at this server's address yet")).toBeVisible()
    await expect(page.getByRole("button", { name: /Add passkey|Remove/ })).toHaveCount(0)
    await picture(page, "not-possible")
    await page.context().close()
  } finally {
    await home.stop()
  }
})

test("a passkey of an earlier address says so", async () => {
  await alex.goto("/ways-to-sign-in")
  swarm.database("UPDATE passkeys SET server_name = 'old.example'")
  await expect(alex.getByText("Only works at old.example")).toBeVisible({ timeout: 10_000 })
  await expect(alex.getByText("Can't be removed before you have a way to sign in here")).toBeVisible()
  later()
  await expect(alex.getByText("You can't change anything here")).toBeVisible({ timeout: 10_000 })
  await picture(alex, "earlier-address")
  await alex.setViewportSize({ width: 375, height: 700 })
  // The page takes a moment to follow the new width.
  const overflow = () => alex.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
  await expect.poll(overflow).toBeLessThanOrEqual(0)
  await picture(alex, "phone")
})

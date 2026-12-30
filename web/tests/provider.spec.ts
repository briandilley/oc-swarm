import { type Browser, expect, type Page, test } from "@playwright/test"

import { CLIENT, Provider } from "./provider"
import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

// Each test continues where the last one stopped.
test.describe.configure({ mode: "serial" })

let swarm: Swarm
let provider: Provider
let alex: Page
let riley: Page
const problems: string[] = []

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
async function signOut(page: Page, name: string) {
  await press(page, `Account: ${name}`)
  await page.getByRole("menuitem", { name: "Sign out" }).click()
  await heading(page, "Sign in")
}
/** Everyone proved long ago who they are. */
const later = () => swarm.database("UPDATE sign_ins SET confirmed_at = now() - interval '11 minutes'")

/** Someone is at the provider now, and chooses an account there. */
async function choose(page: Page, account: string) {
  await heading(page, "Sign in at Authentik")
  await press(page, account)
}

/** Nobody sees in the address what happened, or sends it to others. */
const isAt = (page: Page, path: string) => expect(page).toHaveURL(new URL(path, swarm.url).href)

/** On a computer and a phone, in light and dark mode. */
async function pictures(page: Page, name: string) {
  const before = page.viewportSize()!
  for (const [device, size] of [["computer", before], ["phone", { width: 390, height: 844 }]] as const) {
    await page.setViewportSize(size)
    await page.evaluate(() => scrollTo(0, 0))
    for (const colorScheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme })
      // The page takes a moment to follow the new width.
      const overflow = () => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
      await expect.poll(overflow, `${name} on a ${device}`).toBeLessThanOrEqual(0)
      await page.waitForTimeout(300)
      await page.screenshot({ path: `test-results/provider-${name}-${device}-${colorScheme}.png`, fullPage: true, animations: "disabled" })
    }
  }
  await page.setViewportSize(before)
  await page.emulateMedia({ colorScheme: null })
}

/** What the browser sent when it came back from the other site. */
function wayBack(page: Page) {
  return page.waitForRequest((request) => new URL(request.url()).pathname === "/sign-in/provider").then((request) => request.allHeaders())
}

async function createLink() {
  await alex.goto("/people")
  await alex.getByRole("link", { name: "riley" }).click()
  await heading(alex, "riley")
  await alex.getByRole("button", { name: /^(Create a|Replace) link$/ }).click()
  const link = await dialog(alex).locator("pre").innerText()
  await dialog(alex).getByRole("button", { name: "Done" }).click()
  return link
}

test.beforeAll(async ({ browser }) => {
  swarm = await Swarm.start(false, "provider")
  // Another site than localhost, although it is the same computer.
  provider = await Provider.start("127.0.0.1")
  alex = await open(browser)
  riley = await open(browser)
})

test.afterAll(async () => {
  await swarm?.stop()
  await provider?.stop()
})

test.afterEach(() => expect(problems).toEqual([]))

async function connect(page: Page, to: Provider) {
  await page.getByLabel("Name", { exact: true }).fill("Authentik")
  await page.getByLabel("Address", { exact: true }).fill(to.address)
  await page.getByLabel("Client ID").fill(CLIENT.id)
  await page.getByLabel("Client secret").fill(CLIENT.secret)
  await page.getByLabel("Certificate").fill(to.certificate)
  await press(page, "Connect")
  await expect(page.getByRole("region", { name: "Authentik" })).toBeVisible()
}

async function setUp(page: Page, link: string) {
  await page.goto(link)
  await page.getByLabel("Username").fill("alex")
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await page.getByLabel("Repeat password").fill(PASSWORD)
  await press(page, "Create administrator")
  await heading(page, "Your machines")
}

test("Alex connects a provider", async () => {
  await setUp(alex, swarm.setupLink)
  await alex.goto("/people")
  await alex.getByRole("link", { name: "Connect one" }).click()
  await heading(alex, "Sign-in provider")
  await expect(alex.getByText(`${swarm.url}/sign-in/provider`)).toBeVisible()
  await pictures(alex, "connect")
  await alex.getByLabel("Name", { exact: true }).fill("Authentik")
  await alex.getByLabel("Address", { exact: true }).fill(provider.address)
  await alex.getByLabel("Client ID").fill(CLIENT.id)
  await alex.getByLabel("Client secret").fill(CLIENT.secret)
  // Without its certificate, nobody knows who answers.
  await press(alex, "Connect")
  await expect(alex.getByRole("alert")).toContainText("certificate")
  await connect(alex, provider)
  await expect(alex.getByText("The certificate ends soon")).toBeVisible()
  await expect(alex.getByText("Someone couldn't sign in with it")).toHaveCount(0)
  await pictures(alex, "connected")

  // Alex's own account, with the wrong one first.
  await alex.goto("/ways-to-sign-in")
  await press(alex, "Link account")
  await choose(alex, "sam.home")
  const question = alex.getByRole("region", { name: "Is this your account?" })
  await expect(question.getByText("sam.home")).toBeVisible()
  await isAt(alex, "/ways-to-sign-in")
  await pictures(alex, "link")
  await press(alex, "It isn't mine")
  await expect(question).toBeHidden()
  await expect(alex.getByText("You haven't linked an account")).toBeVisible()
  await press(alex, "Link account")
  await choose(alex, "alex.home")
  await press(alex, "Link this account")
  const account = alex.getByRole("region", { name: "Account at Authentik" })
  await expect(account.getByText("alex.home")).toBeVisible()
  await expect(question).toBeHidden()
  await pictures(alex, "ways")

  // The last password of an administrator stays.
  await press(alex, "Remove password")
  await dialog(alex).getByRole("button", { name: "Remove password" }).click()
  await expect(alex.getByRole("alert")).toContainText("administrator")
  await expect(alex.getByText("You have a password")).toBeVisible()
})

test("Riley starts with a sign-in link and an account there", async () => {
  await alex.goto("/people")
  await press(alex, "Add person")
  await dialog(alex).getByLabel("Username").fill("riley")
  await dialog(alex).getByRole("button", { name: "Add person" }).click()
  await heading(alex, "riley")
  const link = await createLink()
  await riley.goto(link)
  await heading(riley, "Choose how you sign in")
  await pictures(riley, "set-up")

  await press(riley, "Use Authentik")
  await choose(riley, "Cancel")
  await heading(riley, "That didn't work yet")
  await expect(riley.getByText("Open the same sign-in link again. It still works.")).toBeVisible()
  await isAt(riley, "/setup")
  await pictures(riley, "set-up-problem")

  await riley.goto(link)
  await press(riley, "Use Authentik")
  await choose(riley, "riley.home")
  await heading(riley, "Is this your account?")
  await expect(riley.getByText("riley.home")).toBeVisible()
  await isAt(riley, "/setup")
  await pictures(riley, "set-up-found")
  // Nothing in the address was needed.
  await riley.reload()
  await press(riley, "Yes, use this account")
  await heading(riley, "Your machines")
  await isAt(riley, "/")
  await riley.goto("/setup")
  await heading(riley, "Open your sign-in link again")
})

test("Riley signs in there, with cookies that come back from another site", async () => {
  await riley.goto("/")
  await signOut(riley, "riley")
  await pictures(riley, "sign-in")
  // This one shows that the browser really takes the provider for another site.
  await riley.context().addCookies([{ name: "strict", value: "1", url: swarm.url, sameSite: "Strict" }])
  const signingIn = wayBack(riley)
  await press(riley, "Sign in with Authentik")
  await choose(riley, "riley.home")
  await heading(riley, "Your machines")
  await isAt(riley, "/")
  const first = await signingIn
  expect(first["sec-fetch-site"]).toBe("cross-site")
  expect(first.cookie).toMatch(/(^|; )provider=/)
  expect(first.cookie).not.toMatch(/strict=/)

  // Someone who is signed in needs both: the one for the way there, and their own.
  later()
  await riley.goto("/ways-to-sign-in")
  const confirming = wayBack(riley)
  await press(riley, "Confirm with Authentik")
  await choose(riley, "riley.home")
  await expect(riley.getByRole("status")).toContainText("You confirmed that it's you.")
  await isAt(riley, "/ways-to-sign-in")
  const second = await confirming
  expect(second["sec-fetch-site"]).toBe("cross-site")
  expect(second.cookie).toMatch(/(^|; )provider=/)
  expect(second.cookie).toMatch(/(^|; )sign-in=/)
  expect(second.cookie).not.toMatch(/strict=/)
  await expect(riley.getByText("It's your only way to sign in, so you can't unlink it.")).toBeVisible()
  await expect(riley.getByRole("button", { name: "Unlink account" })).toHaveCount(0)
})

test("people come back to the page that they had wanted", async ({ browser }) => {
  const phone = await open(browser)
  // With what comes after it, which `/swarm-preview` in OpenCode needs.
  await phone.goto("/device?preview")
  await press(phone, "Sign in with Authentik")
  await choose(phone, "riley.home")
  await heading(phone, "Connect a device")
  await isAt(phone, "/device?preview")
  // Only once.
  await phone.goto("/")
  await heading(phone, "Your machines")

  // The button works again for someone who comes back without choosing.
  await signOut(phone, "riley")
  await press(phone, "Sign in with Authentik")
  await heading(phone, "Sign in at Authentik")
  await phone.goBack()
  await expect(phone.getByRole("button", { name: "Sign in with Authentik" })).toBeEnabled()
  await press(phone, "Sign in with Authentik")
  await choose(phone, "riley.home")
  await heading(phone, "Your machines")
  await phone.context().close()
})

test("an address that looks like another site leads to our first page", async ({ browser }) => {
  const phone = await open(browser)
  await phone.goto(`${swarm.url}//evil.test/?problem=canceled`)
  await expect(phone.getByRole("alert")).toContainText("You didn't finish signing in at Authentik.")
  await isAt(phone, "/")

  await phone.goto(`${swarm.url}//evil.test/`)
  await press(phone, "Sign in with Authentik")
  await choose(phone, "riley.home")
  await heading(phone, "Your machines")
  await isAt(phone, "/")

  // Also if it was remembered some other way. Browsers read the second one like the first.
  for (const path of ["//evil.test/", "/\\evil.test/"]) {
    await phone.evaluate((path) => sessionStorage.setItem("after-sign-in", path), path)
    await phone.goto("/")
    await heading(phone, "Your machines")
    await isAt(phone, "/")
    expect(await phone.evaluate(() => sessionStorage.getItem("after-sign-in"))).toBeNull()
  }
  await phone.context().close()
})

test("pages say what went wrong, and forget it", async ({ browser }) => {
  const phone = await open(browser)
  const alert = phone.getByRole("alert")
  await phone.goto("/")
  await press(phone, "Sign in with Authentik")
  await choose(phone, "sam.home")
  await expect(alert).toContainText("Nobody here has linked this account at Authentik.")
  await isAt(phone, "/sign-in")
  await pictures(phone, "unknown")
  await phone.reload()
  await heading(phone, "Sign in")
  await expect(alert).toHaveCount(0)

  await press(phone, "Sign in with Authentik")
  await choose(phone, "Cancel")
  await expect(alert).toHaveText("You didn't finish signing in at Authentik. You can also sign in another way.")
  // The next problem replaces it.
  await phone.getByLabel("Username").fill("riley")
  await phone.getByLabel("Password", { exact: true }).fill("wrong horse battery")
  await press(phone, "Sign in")
  await expect(alert).not.toContainText("Authentik")

  // Anyone can write an address, but not what the page says.
  await phone.goto("/sign-in?problem=Call+555-0100")
  await isAt(phone, "/sign-in")
  await expect(alert).toHaveCount(0)
  await expect(phone.getByText("555")).toHaveCount(0)
  await phone.goto("/sign-in?problem=constructor")
  await isAt(phone, "/sign-in")
  await expect(alert).toHaveCount(0)

  // At another address of the server, its cookies would be missing on the way back.
  const elsewhere = await open(browser, swarm.url.replace("localhost", "127.0.0.1"))
  await elsewhere.goto("/")
  await expect(elsewhere.getByText(`To sign in with Authentik, open ${swarm.url}.`)).toBeVisible()
  await expect(elsewhere.getByRole("button", { name: /Authentik/ })).toHaveCount(0)
  await elsewhere.context().close()
  await phone.context().close()
})

test("Riley confirms there, also if it doesn't say when it asked", async () => {
  later()
  // Anyone can write this address, but it doesn't make it so.
  await riley.goto("/ways-to-sign-in?account=confirmed")
  await expect(riley.getByRole("region", { name: "Confirm that it's you" })).toBeVisible()
  await isAt(riley, "/ways-to-sign-in")
  await expect(riley.getByText("You confirmed that it's you.")).toHaveCount(0)
  await pictures(riley, "confirm")
  provider.askedAt = () => Date.now() / 1000 - 3600
  await press(riley, "Confirm with Authentik")
  await choose(riley, "riley.home")
  const alert = riley.getByRole("alert")
  await expect(alert).toContainText("Sign out at Authentik first, and then try again.")
  await pictures(riley, "not-again")
  await press(riley, "Confirm with Authentik")
  await choose(riley, "alex.home")
  await expect(alert).toContainText("That isn't the account that you linked.")

  provider.askedAt = () => null
  await press(riley, "Confirm with Authentik")
  await choose(riley, "riley.home")
  await expect(riley.getByRole("status")).toContainText("You confirmed that it's you.")
  // Someone with a password has a better way.
  await press(riley, "Choose a password")
  await dialog(riley).getByLabel("Password", { exact: true }).fill(PASSWORD)
  await dialog(riley).getByLabel("Repeat password").fill(PASSWORD)
  await dialog(riley).getByRole("button", { name: "Save password" }).click()
  await expect(riley.getByText("You can remove it, because you have an account at Authentik.")).toBeVisible()
  later()
  await riley.reload()
  await press(riley, "Confirm with Authentik")
  await choose(riley, "riley.home")
  await expect(alert).toContainText("Use your password or a passkey instead.")
  const confirm = riley.getByRole("region", { name: "Confirm that it's you" })
  await confirm.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await confirm.getByRole("button", { name: "Confirm", exact: true }).click()
  await expect(confirm).toBeHidden()
  await press(riley, "Remove password")
  await expect(dialog(riley)).toContainText("you only sign in with your account at Authentik.")
  await dialog(riley).getByRole("button", { name: "Remove password" }).click()
  await expect(riley.getByText("You have no password")).toBeVisible()
})

test("Alex sees what needs attention, and removes it", async () => {
  provider.isBroken = true
  await signOut(alex, "alex")
  await press(alex, "Sign in with Authentik")
  await choose(alex, "alex.home")
  await expect(alex.getByRole("alert")).toContainText("Authentik doesn't answer as it should.")
  provider.isBroken = false
  await alex.getByLabel("Username").fill("alex")
  await alex.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await press(alex, "Sign in")
  await heading(alex, "Your machines")

  swarm.database("UPDATE sign_in_provider SET returns_to = 'https://old.example/sign-in/provider', client_secret = NULL")
  await alex.goto("/people")
  await expect(alex.getByText("Authentik needs its client secret again.")).toBeVisible()
  await alex.getByRole("region", { name: "Sign-in provider" }).getByRole("link", { name: "Settings" }).click()
  for (const title of [
    "The client secret is missing",
    "The server has another address now",
    "The certificate ends soon",
    "Someone couldn't sign in with it",
    "Authentik doesn't say when it last asked someone who they are",
  ])
    await expect(alex.getByText(title, { exact: true })).toBeVisible()
  await pictures(alex, "attention")
  await press(alex, "Change")
  await expect(dialog(alex).getByLabel("Address", { exact: true })).toBeDisabled()
  await dialog(alex).getByLabel("Client secret").fill(CLIENT.secret)
  await pictures(alex, "change")
  await dialog(alex).getByRole("button", { name: "Save" }).click()
  await expect(dialog(alex)).toHaveCount(0)
  await expect(alex.getByText("The client secret is missing")).toHaveCount(0)
  await expect(alex.getByText("The server has another address now")).toHaveCount(0)

  await press(alex, "Remove")
  await expect(dialog(alex)).toContainText("riley can't sign in without it")
  await pictures(alex, "remove")
  await dialog(alex).getByRole("button", { name: "Remove" }).click()
  await expect(alex.getByRole("heading", { name: "2. Connect it here" })).toBeVisible()
  await riley.goto("/")
  await heading(riley, "Sign in")
  await expect(riley.getByRole("button", { name: /Authentik/ })).toHaveCount(0)
})

test("the way back also works with HTTPS and its stricter cookies", async ({ browser }) => {
  const home = await Swarm.start(true, "provider_secure")
  const other = await Provider.start("localhost")
  try {
    const page = await open(browser, home.url)
    await setUp(page, home.setupLink)
    await page.goto("/people/sign-in-provider")
    await connect(page, other)
    await page.goto("/ways-to-sign-in")
    const back = wayBack(page)
    await press(page, "Link account")
    await choose(page, "alex.home")
    const { cookie, ...sent } = await back
    expect(sent["sec-fetch-site"]).toBe("cross-site")
    expect(cookie).toMatch(/(^|; )__Host-provider=/)
    expect(cookie).toMatch(/(^|; )__Host-sign-in=/)
    await press(page, "Link this account")
    await signOut(page, "alex")
    await press(page, "Sign in with Authentik")
    await choose(page, "alex.home")
    await heading(page, "Your machines")
    await page.context().close()
  } finally {
    await home.stop()
    await other.stop()
  }
})

import { type Browser, expect, type Page, test } from "@playwright/test"

import { pageOf } from "../../plugin/src/computers.ts"
import { Swarm } from "./swarm"

/** What the hosts are called. Only administrators may ever read that. */
const HOSTS = ["Rack seven", "Rack eight"] as const

/** A swarm where Riley has two machines on one computer and a third one on another. */
async function twoComputers(browser: Browser, database: string) {
  const swarm = await Swarm.start(false, database)
  const riley = await (await browser.newContext({ baseURL: swarm.url })).newPage()
  const send = async (method: string, path: string, data?: object) => {
    const response = await riley.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
    const text = await response.text()
    expect(response.ok(), `${method} ${path}: ${text}`).toBe(true)
    return text && JSON.parse(text)
  }
  try {
    await send("POST", new URL(swarm.setupLink).pathname, { username: "riley", password: "correct horse battery" })
    const [{ id: person }] = await send("GET", "/people")
    const add = async (name: string, machines: string[], join: (id: string, code: string) => Promise<void>) => {
      const { id } = await send("POST", "/hosts", { name })
      await join(id, (await send("POST", `/hosts/${id}/code`)).code)
      const host = async () => await send("GET", `/hosts/${id}`)
      await expect.poll(async () => (await host()).online, { timeout: 60_000 }).toBe(true)
      for (const name of machines) {
        await send("POST", `/hosts/${id}/machines`, { name, system: "linux" })
        const machine = (await host()).machines.find((one: { name: string }) => one.name === name).id
        const sandboxes = { backend: "docker", image: "alpine:3.20", cpuMillis: 500, memoryMb: 192 }
        await send("PATCH", `/hosts/${id}/machines/${machine}`, { sandboxes, network: { network: "proxy" } })
        await send("PUT", `/hosts/${id}/machines/${machine}/access/person-${person}`)
      }
    }
    await add(HOSTS[0], ["Build box", "Linux tower"], (id, code) => swarm.joinHost(id, code))
    await add(HOSTS[1], ["Mac mini"], (id, code) => swarm.joinAnother(id, code))
    return { swarm, riley, send }
  } catch (error) {
    await swarm.stop()
    throw error
  }
}

const press = (page: Page, name: string) => page.getByRole("button", { name, exact: true }).click()
const picture = async (page: Page, name: string) => {
  await page.waitForTimeout(300)
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth), name).toBeLessThanOrEqual(0)
  await page.screenshot({ path: `test-results/${name}.png`, fullPage: true })
}
/** Nobody hears what an administrator calls a computer. */
const namesNoHost = async (page: Page) => {
  for (const name of HOSTS) await expect(page.locator("body")).not.toContainText(name)
}

test("Riley uses the same ChatGPT account on two computers", async ({ browser }) => {
  test.setTimeout(300_000)
  const { swarm, riley, send } = await twoComputers(browser, "computers_chatgpt")
  try {
    const accounts = riley.getByRole("region", { name: "Your ChatGPT accounts" })
    const line = (name: string) => accounts.getByRole("row").filter({ hasText: name })
    const toOpenAi = riley.getByRole("link", { name: "Continue with ChatGPT" })
    const steps = riley.getByRole("listitem")
    const done = riley.getByRole("status", { name: "Signed in" })
    const signIn = async (sub: string) => {
      await expect(toOpenAi).toHaveAttribute("href", /^https:/, { timeout: 60_000 })
      const account = { sub, email: `${sub}@example.com` }
      const { address } = await swarm.atOpenAi("sign-in", { address: await toOpenAi.getAttribute("href"), account })
      await riley.getByRole("textbox", { name: "Address of the page that didn't open" }).fill(address)
      await press(riley, "Finish")
    }

    await riley.goto("/ai/chatgpt")
    await expect(riley.getByRole("group", { name: "Where do you want to use it?" })).toBeVisible()
    await expect(riley.getByRole("checkbox", { name: "Build box and Linux tower" })).toBeChecked()
    await expect(riley.getByRole("checkbox", { name: "Mac mini" })).toBeChecked()
    await picture(riley, "computers-where")
    await riley.getByRole("textbox", { name: "Name" }).fill("Work")
    await press(riley, "Continue")
    await expect(steps.filter({ hasText: "Build box and Linux tower: Now" })).toBeVisible()
    await expect(steps.filter({ hasText: "Mac mini: Not signed in" })).toBeVisible()
    await signIn("riley-work")
    await expect(done).toContainText("Your agents on Build box and Linux tower can use Work now.", { timeout: 60_000 })
    await picture(riley, "computers-between")

    // On the second one, another account counts for nothing, also after a reload.
    await press(riley, "Go on with Mac mini")
    await expect(riley.getByText("Use the same account as on Build box and Linux tower. We check it.")).toBeVisible({ timeout: 60_000 })
    await riley.reload()
    await expect(steps.filter({ hasText: "Mac mini: Now" })).toBeVisible()
    await signIn("riley-private")
    await expect(riley.getByRole("alert").filter({ hasText: "so nothing was saved here" })).toContainText(
      "That is another ChatGPT account than on Build box and Linux tower",
      { timeout: 60_000 },
    )
    await picture(riley, "computers-another-account")
    await namesNoHost(riley)
    await signIn("riley-work")
    await expect(done).toContainText("Work is signed in on all your computers.", { timeout: 60_000 })
    await picture(riley, "computers-done")

    // One entry with a line for each computer. Signing out of one leaves the other alone.
    await riley.getByRole("link", { name: "Back to AI connections" }).click()
    await expect(accounts.getByText("Work", { exact: true })).toHaveCount(1)
    await expect(accounts.getByText("Signed in", { exact: true })).toHaveCount(2)
    await namesNoHost(riley)
    await picture(riley, "computers-list")
    await press(riley, "Sign out of Work on Mac mini")
    await expect(riley.getByRole("dialog")).toContainText("You stay signed in on your other computers.")
    await riley.getByRole("dialog").getByRole("button", { name: "Sign out" }).click()
    await expect(line("Mac mini")).toContainText("Not signed in", { timeout: 60_000 })
    await expect(line("Build box and Linux tower")).toContainText("Signed in")

    // Someone who changes their mind there loses nothing on the first one.
    await riley.getByRole("link", { name: "Sign in to Work on Mac mini" }).click()
    await press(riley, "Continue")
    await expect(toOpenAi).toHaveAttribute("href", /^https:/, { timeout: 60_000 })
    // Until it's finished, the page of a machine there leads back to it.
    const mini = (await send("GET", "/machines")).find((one: { name: string }) => one.name === "Mac mini").id
    await riley.goto(`/machines/${mini}`)
    const hint = riley.getByRole("region", { name: "Sign in to your plans here" })
    await expect(hint).toContainText("ChatGPT plan: Work")
    await expect(hint.getByRole("link", { name: "Sign in to Work on Mac mini" })).toHaveAttribute("href", /^\/ai\/chatgpt\/[^/]+\?machine=/)
    await riley.goBack()
    await expect(toOpenAi).toHaveAttribute("href", /^https:/, { timeout: 60_000 })
    await press(riley, "Cancel")
    await expect(line("Mac mini")).toContainText("Not signed in", { timeout: 60_000 })
    await expect(line("Build box and Linux tower")).toContainText("Signed in")
    await riley.setViewportSize({ width: 390, height: 844 })
    await picture(riley, "phone-computers-list")
    await riley.setViewportSize({ width: 1280, height: 720 })

    // While the first one is offline, only Riley knows. What was another account goes on by itself.
    await swarm.stopWorker()
    await riley.goto("/ai/chatgpt")
    await expect(riley.getByRole("checkbox", { name: "Build box and Linux tower" })).toBeDisabled({ timeout: 60_000 })
    await riley.goto("/ai")
    await riley.getByRole("link", { name: "Sign in to Work on Mac mini" }).click()
    await press(riley, "Continue")
    await expect(riley.getByText("Build box and Linux tower is offline, so we can't check that it's the same account.")).toBeVisible()
    await signIn("riley-private")
    await expect(riley.getByText("Is that the account that you use as Work?")).toBeVisible({ timeout: 60_000 })
    await picture(riley, "computers-unsure")
    // It stays until Riley answers, and the list leads back to it.
    await riley.goto("/ai")
    await expect(line("Mac mini")).toContainText("Is it the same account as on your other computers?")
    await picture(riley, "computers-unsure-list")
    await riley.getByRole("link", { name: "Answer for Work on Mac mini" }).click()
    await expect(riley.getByText("You signed in. Is that the account that you use as Work?")).toBeVisible()
    await press(riley, "Make it an account of its own")
    await riley.getByRole("dialog").getByRole("textbox", { name: "Name" }).fill("Private")
    await riley.getByRole("dialog").getByRole("button", { name: "Save" }).click()
    await expect(done).toContainText("Your agents on Mac mini can use Private now.")
    const plans: { name: string; machines: { name: string }[] }[] = await send("GET", "/chatgpt-plans?byComputer=true")
    expect(plans.map(({ name, machines }) => [name, machines.map(({ name }) => name)]).sort()).toEqual([
      ["Private", ["Mac mini"]],
      ["Work", ["Build box", "Linux tower"]],
    ])

    // It isn't the same account, so nobody can put it together with the other one by mistake.
    await swarm.startWorker()
    await riley.goto("/ai/chatgpt")
    await expect(riley.getByRole("checkbox", { name: "Build box and Linux tower" })).toBeEnabled({ timeout: 60_000 })
    await riley.goto("/ai")
    const dialog = riley.getByRole("dialog")
    const putTogether = async (name: string) => {
      await press(riley, `More for ${name}`)
      await riley.getByRole("menuitem", { name: "Same account as another plan" }).click()
      await expect(dialog.getByRole("radio", { name, exact: true })).toBeChecked()
      await dialog.getByRole("button", { name: "Put them together" }).click()
    }
    await putTogether("Work")
    await expect(dialog.getByRole("alert")).toContainText("These are two different ChatGPT accounts", { timeout: 60_000 })
    await picture(riley, "computers-two-accounts")

    // The same one under two names becomes one entry, and can be two again.
    await riley.reload()
    await press(riley, "Sign out of Private on Mac mini")
    await dialog.getByRole("button", { name: "Sign out" }).click()
    await expect(accounts.getByText("Private", { exact: true })).toHaveCount(0, { timeout: 60_000 })
    await riley.goto("/ai/chatgpt")
    await riley.getByRole("textbox", { name: "Name" }).fill("Mini")
    await press(riley, "Continue")
    await signIn("riley-work")
    await expect(done).toContainText("Your agents on Mac mini can use Mini now.", { timeout: 60_000 })
    await riley.goto("/ai")
    await putTogether("Work")
    await expect(accounts.getByText("Mini", { exact: true })).toHaveCount(0, { timeout: 60_000 })
    await expect(accounts.getByText("Signed in", { exact: true })).toHaveCount(2)
    await press(riley, "More for Work")
    await riley.getByRole("menuitem", { name: "Make it a plan of its own" }).click()
    await dialog.getByRole("radio", { name: "Mac mini" }).check()
    await dialog.getByRole("textbox", { name: "Its name" }).fill("Mini")
    await dialog.getByRole("button", { name: "Save" }).click()
    await expect(accounts.getByText("Mini", { exact: true })).toHaveCount(1)
  } finally {
    await swarm.stop()
  }
})

test("Riley uses the same Claude plan on two computers", async ({ browser }) => {
  test.setTimeout(300_000)
  const { swarm, riley, send } = await twoComputers(browser, "computers_claude")
  try {
    const plans = riley.getByRole("region", { name: "Your Claude plans" })
    const done = riley.getByRole("status", { name: "Signed in" })
    const signIn = async (code: string) => {
      await riley.getByRole("button", { name: "Sign in with your plan" }).click({ timeout: 120_000 })
      const terminal = riley.getByRole("region", { name: "Terminal", exact: true })
      await expect(terminal).toContainText("Paste code here", { timeout: 20_000 })
      await riley.getByRole("textbox", { name: "Code from Claude" }).fill(code)
      await press(riley, "Send")
    }
    await riley.goto("/ai/claude")
    // Whoever changes their mind leaves nothing behind, although the second one gets ready too.
    await press(riley, "Continue")
    await expect(riley.getByRole("button", { name: "Sign in with your plan" })).toBeVisible({ timeout: 120_000 })
    await press(riley, "Cancel")
    await expect(plans).toContainText("You aren't signed in to Claude anywhere.", { timeout: 60_000 })
    // As `/swarm-claude` does it. The page then leads through all computers.
    const machines: { id: string; name: string }[] = await send("GET", "/machines")
    const machine = (name: string) => machines.find((one) => one.name === name)!.id
    const { id } = await send("POST", "/claude-plans", { machineId: machine("Build box"), name: "Your Claude plan" })
    await riley.goto(pageOf(id, machine("Build box"), [machine("Mac mini")]))
    const steps = riley.getByRole("listitem")
    await expect(steps.filter({ hasText: "Build box and Linux tower: Now" })).toBeVisible()
    await expect(steps.filter({ hasText: "Mac mini: Not signed in" })).toBeVisible()
    await signIn("right-riley")
    await expect(done).toContainText("Your agents on Build box and Linux tower can use Your Claude plan now.", { timeout: 60_000 })
    await press(riley, "Go on with Mac mini")
    await expect(riley.getByText("Use the same account as on Build box and Linux tower.")).toBeVisible({ timeout: 120_000 })
    await signIn("right-riley")
    // Nobody compares these, so Riley says it.
    await expect(riley.getByText("Did you use the same Claude account as on Build box and Linux tower? We can't see that.")).toBeVisible({ timeout: 60_000 })
    await picture(riley, "computers-claude-same")
    await riley.reload()
    await press(riley, "Yes")
    await expect(done).toContainText("Your Claude plan is signed in on all your computers.")
    await namesNoHost(riley)

    // OpenCode from before opens the page without a computer. It has nothing left to ask then.
    const [address] = riley.url().split("?")
    await riley.goto(address!)
    await expect(riley.getByText("Your Claude plan is signed in on all your computers.")).toBeVisible()
    await riley.getByRole("link", { name: "Back to AI connections" }).click()
    await press(riley, "Sign out of Your Claude plan on Mac mini")
    await riley.getByRole("dialog").getByRole("button", { name: "Sign out" }).click()
    await expect(plans.getByRole("row").filter({ hasText: "Mac mini" })).toContainText("Not signed in", { timeout: 60_000 })

    // Riley's machine there says so too, and so does the page where they set it up. Both lead right to that plan.
    const toMini = riley.getByRole("link", { name: "Sign in to Your Claude plan on Mac mini", exact: true })
    const hint = riley.getByRole("region", { name: "Sign in to your plans here" })
    await riley.goto(`/machines/${machine("Mac mini")}`)
    await expect(hint).toContainText("Not signed in on this computer. Signed in on Build box and Linux tower.")
    await picture(riley, "computers-machine")
    await riley.setViewportSize({ width: 390, height: 844 })
    await picture(riley, "phone-computers-machine")
    await riley.setViewportSize({ width: 1280, height: 720 })
    await toMini.click()
    await expect(riley.getByText("Your Claude plan, on Mac mini")).toBeVisible()
    await riley.goto(`/machines/${machine("Linux tower")}`)
    await expect(riley.getByRole("heading", { name: "Linux tower" })).toBeVisible()
    await expect(hint).toHaveCount(0)
    await send("POST", `/machines/${machine("Mac mini")}/set-up`)
    await riley.goto("/set-up")
    await expect(riley.getByRole("region", { name: "Mac mini", exact: true })).toContainText(
      "Not signed in on this computer. Signed in on Build box and Linux tower.",
      { timeout: 60_000 },
    )
    await picture(riley, "computers-set-up")
    await toMini.click()
    await expect(riley.getByText("Your Claude plan, on Mac mini")).toBeVisible()

    await riley.goto(address!)
    await expect(riley.getByText("On which computer do you want to sign in?")).toBeVisible()
    await riley.getByRole("link", { name: "Mac mini" }).click()
    await expect(riley.getByText("Your Claude plan, on Mac mini")).toBeVisible()
    await press(riley, "Continue")
    await signIn("right-riley")
    await press(riley, "Yes")

    await riley.goto("/ai")
    await press(riley, "More for Your Claude plan")
    await riley.getByRole("menuitem", { name: "Sign out everywhere" }).click()
    await expect(riley.getByRole("dialog")).toContainText("Agents that use it stop on all your computers")
    await riley.getByRole("dialog").getByRole("button", { name: "Sign out everywhere" }).click()
    await expect(plans).toContainText("You aren't signed in to Claude anywhere.", { timeout: 60_000 })
  } finally {
    await swarm.stop()
  }
})

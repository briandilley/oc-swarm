import { expect, type Page, test } from "@playwright/test"

import { addBot } from "./a-bot"
import { Slack } from "./slack"
import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

let swarm: Swarm
let slack: Slack

test.beforeAll(async () => {
  slack = await Slack.start()
  swarm = await Swarm.start(false, "bot_sessions")
})
test.afterAll(async () => {
  await swarm?.stop()
  await slack?.stop()
})

/** Asks the server as whoever is signed in on a page. */
const as = (page: Page) => (method: string, path: string, body?: object) =>
  page.evaluate(
    async ([method, path, body]) => {
      const headers = { "content-type": "application/json" }
      const answer = await fetch(`/api${path}`, { method, headers, ...(body && { body: JSON.stringify(body) }) })
      const text = await answer.text()
      if (!answer.ok) throw new Error(`${path}: ${text}`)
      return text && JSON.parse(text)
    },
    [method, path, body] as const,
  )

test("Alex reads and writes in a thread of their bot, and sees before who reads that", async ({ browser }) => {
  test.setTimeout(180_000)
  const page = await (await browser.newContext({ baseURL: swarm.url })).newPage()
  const problems: string[] = []
  page.on("pageerror", (error) => problems.push(error.message))
  await page.goto(swarm.setupLink)
  await page.getByLabel("Username").fill("alex")
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await page.getByLabel("Repeat password").fill(PASSWORD)
  await page.getByRole("button", { name: "Create administrator" }).click()
  await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()
  await swarm.restart({ SWARM_TEST_SLACK: slack.address })
  const alex = as(page)
  const [{ id: person }] = await alex("GET", "/people")
  const { id: host } = await alex("POST", "/hosts", { name: "Tower" })
  await alex("POST", `/hosts/${host}/machines`, { name: "Linux", system: "linux" })
  const machine = (await alex("GET", `/hosts/${host}`)).machines[0].id
  await alex("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
  await swarm.joinHost(host, (await alex("POST", `/hosts/${host}/code`)).code)
  await expect.poll(async () => (await alex("GET", `/hosts/${host}`)).online, { timeout: 30_000 }).toBe(true)
  const sandboxes = await swarm.sandboxes("alpine:3.20")
  await alex("PATCH", `/hosts/${host}/machines/${machine}`, { sandboxes, network: { network: "proxy" }, shares: swarm.shares })

  // Nothing of it is there for people without a bot.
  await page.goto("/sessions")
  await expect(page.getByText("No sessions yet.")).toBeVisible()
  await expect(page.getByRole("heading", { name: "Sessions of your bots" })).toHaveCount(0)
  await alex("PATCH", `/people/${person}`, { mayHaveBots: true })
  const bot = await addBot(swarm, slack, alex, machine)
  const thread = slack.write("U1", "<@UBOT> $ echo kept > notes.txt\nHello there", { channel: "C1" })
  const says = (text: string) => expect.poll(() => slack.in(thread).join("\n"), { timeout: 60_000 }).toContain(text)
  await says("Hello there\nDone.")

  await page.goto("/sessions")
  await page.getByRole("row", { name: /Checking the kernel Thread in Slack .* Fern Linux/ }).getByRole("link", { name: "Checking the kernel" }).click()
  const talk = page.getByRole("log", { name: "Conversation" })
  await expect(talk.getByText("Hello there", { exact: true })).toBeVisible()
  const reads = page.getByText("Everyone in the Slack thread reads what you write here.")
  await expect(reads).toBeVisible()
  for (const name of ["Delete", "Files", "Changes", "Preview", "Add files"]) await expect(page.getByRole("button", { name })).toHaveCount(0)
  for (const name of ["Files", "Open its sandbox", "Open a terminal"]) await expect(page.getByRole("link", { name })).toHaveCount(0)
  await expect(page.getByText("Works without asking", { exact: true })).toHaveCount(0)
  expect(slack.in(thread).join("\n")).not.toContain("web page")
  for (const [device, width] of [["computer", 1280], ["phone", 390]] as const)
    for (const colorScheme of ["light", "dark"] as const) {
      await page.setViewportSize({ width, height: 844 })
      await page.emulateMedia({ colorScheme })
      await expect(reads).toBeVisible()
      await page.waitForTimeout(300)
      await page.screenshot({ path: `test-results/bot-session-${device}-${colorScheme}.png` })
    }
  await page.setViewportSize({ width: 1280, height: 844 })

  await page.getByRole("textbox", { name: "Prompt" }).fill("Thanks for that")
  await page.getByRole("button", { name: "Send" }).click()
  await says("Alex wrote on the swarm's web page")
  await expect(talk.getByText("Thanks for that", { exact: true })).toBeVisible()

  await alex("PATCH", `/bots/${bot}`, { commands: "always" })
  slack.write("U1", "$ echo two\nTwo of them", { channel: "C1", thread })
  const question = page.getByRole("region", { name: "The agent asks" })
  await expect(question.getByText("echo two")).toBeVisible({ timeout: 30_000 })
  await expect(question.getByRole("button", { name: "Allow this and everything after it" })).toHaveCount(0)
  await question.getByRole("button", { name: "Allow once" }).click()
  await says("Allowed once by <@U1>.")
  await says("Two of them\nDone.")

  // The bot's page has the list too.
  await page.getByRole("link", { name: "Fern" }).click()
  const sessions = page.getByRole("region", { name: "Its sessions" })
  await expect(sessions.getByRole("link", { name: "Checking the kernel" })).toBeVisible()
  await sessions.getByRole("link", { name: "Checking the kernel" }).click()
  await expect(reads).toBeVisible()

  // Someone else has nothing of it, also as an administrator.
  const other = await alex("POST", "/people", { username: "riley" })
  await alex("PATCH", `/people/${other.id}`, { administrator: true })
  const { link } = await alex("POST", `/people/${other.id}/link`)
  const riley = await (await browser.newContext({ baseURL: swarm.url })).newPage()
  await riley.goto(link)
  await riley.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await riley.getByLabel("Repeat password").fill(PASSWORD)
  await riley.getByRole("button", { name: "Save and sign in" }).click()
  await expect(riley.getByRole("heading", { name: "Your machines" })).toBeVisible()
  await riley.goto("/sessions")
  await expect(riley.getByText("No sessions yet.")).toBeVisible()
  await expect(riley.getByRole("heading", { name: "Sessions of your bots" })).toHaveCount(0)
  await riley.goto(new URL(page.url()).pathname)
  await expect(riley.getByRole("heading", { name: "Page not found" })).toBeVisible()

  // An open page ends along with the bot.
  await alex("PUT", `/all-bots/${bot}/stopped`, { stopped: true })
  await expect(page.getByRole("heading", { name: "Page not found" })).toBeVisible()
  expect(problems).toEqual([])
})

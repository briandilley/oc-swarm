import { expect, type Page, test } from "@playwright/test"

import { APP_TOKEN, BOT_TOKEN, Slack } from "./slack"
import { SlackGitHub } from "./slack-github"
import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

let swarm: Swarm
let slack: Slack
let github: SlackGitHub

test.beforeAll(async () => {
  slack = await Slack.start()
  github = await SlackGitHub.start()
  swarm = await Swarm.start(false, "slack")
})
test.afterAll(async () => {
  await swarm?.stop()
  await slack?.stop()
  await github?.stop()
})

const press = (page: Page, name: string) => page.getByRole("button", { name, exact: true }).click()
const part = (page: Page, name: string) => page.getByRole("region", { name, exact: true })

/** On a computer and a phone, in light and dark mode. */
async function pictures(page: Page, name: string) {
  const before = page.viewportSize()!
  for (const [device, size] of [["computer", before], ["phone", { width: 390, height: 844 }]] as const) {
    await page.setViewportSize(size)
    for (const colorScheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme })
      const overflow = () => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
      await expect.poll(overflow, `${name} on a ${device}`).toBeLessThanOrEqual(0)
      await page.waitForTimeout(300)
      await page.screenshot({ path: `test-results/slack-${name}-${device}-${colorScheme}.png`, fullPage: true, animations: "disabled" })
    }
  }
  await page.setViewportSize(before)
  await page.emulateMedia({ colorScheme: null })
}

test("Alex connects the bot, chooses what it uses and turns on a channel", async ({ browser }) => {
  const context = await browser.newContext({ baseURL: swarm.url })
  const page = await context.newPage()
  const problems: string[] = []
  page.on("pageerror", (error) => problems.push(error.message))
  await page.goto(swarm.setupLink)
  await page.getByLabel("Username").fill("alex")
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
  await page.getByLabel("Repeat password").fill(PASSWORD)
  await press(page, "Create administrator")
  const send = (path: string, data: object) =>
    page.evaluate(
      async ([path, data]) => {
        const answer = await fetch(`/api${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(data) })
        if (!answer.ok) throw new Error(`${path}: ${await answer.text()}`)
        const text = await answer.text()
        return text && JSON.parse(text)
      },
      [path, data] as const,
    )
  await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()
  const host = await send("/hosts", { name: "Tower" })
  for (const name of ["Linux", "Old machine"]) await send(`/hosts/${host.id}/machines`, { name, system: "linux" })
  swarm.database("UPDATE machines SET backend = 'docker', network = CASE name WHEN 'Linux' THEN 'proxy' ELSE 'normal' END")

  // Now, because each start prints another setup link until there is an account.
  await swarm.restart({ SWARM_TEST_SLACK: slack.address, SWARM_TEST_GITHUB: github.address })
  await page.goto("/")
  await page.getByRole("link", { name: "Slack bot" }).click()
  await expect(page.getByText('"socket_mode_enabled": true')).toBeVisible()
  await pictures(page, "connect")
  await page.getByLabel("App-level token").fill("xapp-wrong")
  await page.getByLabel("Bot token").fill(BOT_TOKEN)
  await press(page, "Connect")
  await expect(page.getByRole("alert")).toContainText("Slack doesn't accept this token")
  await page.getByLabel("App-level token").fill(APP_TOKEN)
  await press(page, "Connect")
  await expect(part(page, "Alex's greenhouse").getByText("Connected", { exact: true })).toBeVisible({ timeout: 30_000 })

  const machine = part(page, "Machine")
  await expect(machine.getByText("Old machine: Its sandboxes don't use the proxy")).toBeVisible()
  await machine.getByRole("combobox").click()
  await expect(page.getByRole("option", { name: "Old machine" })).toHaveAttribute("data-combobox-disabled", "true")
  await page.getByRole("option", { name: "Linux" }).click()
  await expect(machine.getByRole("combobox")).toHaveValue("Linux")

  const model = part(page, "Model")
  await press(page, "Add connection")
  const form = page.getByRole("dialog")
  await form.getByLabel("Name").fill("Key for Slack")
  await form.getByLabel("API key").fill("sk-planted-0123456789")
  await form.getByRole("button", { name: "Add", exact: true }).click()
  await expect(model.getByRole("cell", { name: "Key for Slack", exact: true })).toBeVisible()
  await expect(model.getByRole("combobox", { name: "AI connection" })).toHaveValue("Key for Slack")
  await model.getByRole("combobox", { name: "Model" }).fill("some-model")
  await press(page, "Save model")
  await expect(page.getByRole("button", { name: "Save model" })).toBeDisabled()

  const channels = part(page, "Channels")
  await expect(channels.getByLabel("#with-customers")).toBeDisabled()
  await expect(channels.getByText("shared with others outside")).toBeVisible()
  await channels.getByLabel("#greenhouse", { exact: true }).click()
  await expect(channels.getByLabel("#greenhouse", { exact: true })).toBeChecked()

  // Through GitHub's own pages and back.
  const code = part(page, "GitHub")
  await code.getByLabel("Organization", { exact: true }).fill("greenhouse-team")
  await press(page, "Connect GitHub")
  await expect(code.getByText("Its app at GitHub is called swarm-bot-abc.")).toBeVisible()
  await expect(code.getByLabel("Open pull requests")).toBeChecked()
  await code.getByLabel("Merge too").click()
  await expect(code.getByText("One click can change your main branch")).toBeVisible()
  await pictures(page, "merge")
  await code.getByLabel("Only read").click()
  await expect(code.getByLabel("Only read")).toBeChecked()
  await press(page, "Choose repositories for #greenhouse")
  const chooser = page.getByRole("dialog")
  await chooser.getByLabel("Select all 3").click()
  await expect(chooser.getByText("Private and public together")).toBeVisible()
  await pictures(page, "repositories")
  await chooser.getByLabel("Search").fill("web")
  await chooser.getByLabel("Select all 1 found").click()
  await expect(chooser.getByText("Private and public together")).toHaveCount(0)
  await press(page, "Save repositories")
  await expect(channels.getByText("2 repositories")).toBeVisible()

  const people = part(page, "People")
  const work = people.getByRole("radiogroup", { name: "Give it work and stop it" })
  await work.getByLabel("Certain people").click()
  await expect(page.getByRole("button", { name: "Save people" })).toBeDisabled()
  await people.getByRole("combobox").click()
  await page.getByRole("option", { name: "riley" }).click()
  await page.keyboard.press("Escape")
  await press(page, "Save people")
  await expect(page.getByRole("button", { name: "Save people" })).toBeDisabled()
  const commands = part(page, "Commands")
  await commands.getByLabel("Ask outside a list").click()
  await commands.getByLabel("Commands that need nobody").fill("npm test; ls")
  await press(page, "Save commands")
  await expect(commands.getByRole("alert")).toContainText("can't be on the list")
  await commands.getByLabel("Commands that need nobody").fill("npm test\nls")
  await press(page, "Save commands")
  await expect(page.getByRole("button", { name: "Save commands" })).toBeDisabled()
  const limit = part(page, "Daily limit")
  await expect(limit.getByText("There is no limit yet")).toBeVisible()
  await limit.getByLabel("Tokens for each channel in a day").fill("2000000")
  await press(page, "Save limit")
  await expect(limit.getByText("There is no limit yet")).toHaveCount(0)
  await expect(channels.getByText(/^0 tokens on .+, limit 2M$/)).toBeVisible()
  // One channel can be different, and begins like the others.
  await press(page, "Settings for #greenhouse")
  const settings = page.getByRole("dialog")
  await settings.getByLabel("Its own settings").click()
  await expect(settings.getByLabel("Tokens in a day")).toHaveValue("2,000,000")
  await expect(settings.getByLabel("Ask outside a list")).toBeChecked()
  await settings.getByLabel("Tokens in a day").fill("500000")
  await settings.getByLabel("Never ask").click()
  await pictures(page, "settings")
  await press(page, "Save settings")
  await expect(channels.getByText(/^0 tokens on .+, limit 500K, with its own settings$/)).toBeVisible()
  await press(page, "Settings for #greenhouse")
  await settings.getByLabel("Another model").click()
  await expect(page.getByRole("button", { name: "Save settings" })).toBeDisabled()
  await settings.getByLabel("Another model").click()
  await settings.getByLabel("Its own settings").click()
  await press(page, "Save settings")
  await expect(channels.getByText(/^0 tokens on .+, limit 2M$/)).toBeVisible()
  await page.reload()
  await expect(people.getByText("riley")).toBeVisible()
  await expect(commands.getByLabel("Commands that need nobody")).toHaveValue("npm test\nls")
  await expect(channels.getByLabel("#greenhouse", { exact: true })).toBeChecked()
  await expect(model.getByRole("combobox", { name: "Model" })).toHaveValue("some-model")
  await pictures(page, "connected")
  // Taking one away works without GitHub.
  github.isAway = true
  await press(page, "Choose repositories for #greenhouse")
  await expect(chooser.getByText("You can still take repositories away.")).toBeVisible()
  await chooser.getByLabel("greenhouse-team/notes").click()
  await press(page, "Save repositories")
  await expect(channels.getByText("greenhouse-team/shop")).toBeVisible()
  await press(page, "Disconnect GitHub")
  await press(page, "Disconnect")
  await expect(page.getByRole("link", { name: "delete the app at GitHub" })).toHaveAttribute("href", /swarm-bot-abc/)
  await page.keyboard.press("Escape")
  await expect(page.getByRole("button", { name: "Connect GitHub" })).toBeVisible()
  await channels.getByLabel("#greenhouse", { exact: true }).click()
  await press(page, "Turn off")
  await expect(channels.getByLabel("#greenhouse", { exact: true })).not.toBeChecked()

  // Its tokens count like a person's, but it has no page like one.
  await page.goto("/people/usage")
  await page.getByRole("link", { name: "Slack bot" }).last().click()
  await expect(part(page, "Alex's greenhouse")).toBeVisible()
  await page.goto("/hosts")
  await press(page, "People on Linux")
  await page.getByRole("list", { name: "People on Linux" }).getByRole("link", { name: "Slack bot" }).click()
  await expect(part(page, "Alex's greenhouse")).toBeVisible()
  await page.goto("/people")
  await expect(page.getByRole("link", { name: "alex" })).toBeVisible()
  await expect(page.getByRole("main").getByText("Slack bot")).toHaveCount(0)
  await page.goto("/audit")
  await expect(page.getByText("Turned off the Slack bot in a channel")).toBeVisible()
  await page.goto("/slack-bot")
  await press(page, "Remove")
  await page.getByRole("dialog").getByRole("button", { name: "Remove" }).click()
  await expect(part(page, "1. Create the app in Slack")).toBeVisible()
  expect(problems).toEqual([])
})

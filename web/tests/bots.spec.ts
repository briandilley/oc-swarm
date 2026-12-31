import { expect, type Page, test } from "@playwright/test"

import { BotGitHub } from "./bot-github"
import { ALEX, Discord, TOKEN } from "./discord"
import { APP_TOKEN, BOT_TOKEN, Slack } from "./slack"
import { Swarm } from "./swarm"

const PASSWORD = "correct horse battery"

let swarm: Swarm
let slack: Slack
let gitHub: BotGitHub

test.beforeAll(async () => {
  slack = await Slack.start()
  gitHub = await BotGitHub.start()
  swarm = await Swarm.start(false, "bots")
})
test.afterAll(async () => {
  await swarm?.stop()
  await slack?.stop()
  await gitHub?.stop()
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
      await page.screenshot({ path: `test-results/bots-${name}-${device}-${colorScheme}.png`, fullPage: true, animations: "disabled" })
    }
  }
  await page.setViewportSize(before)
  await page.emulateMedia({ colorScheme: null })
}

test("Alex sets up a bot step by step, and chooses who may talk to it", async ({ browser }) => {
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
        const text = await answer.text()
        if (!answer.ok) throw new Error(`${path}: ${text}`)
        return text && JSON.parse(text)
      },
      [path, data] as const,
    )
  await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()
  const host = await send("/hosts", { name: "Tower" })
  for (const name of ["Linux", "Old machine"]) await send(`/hosts/${host.id}/machines`, { name, system: "linux" })
  swarm.database("UPDATE machines SET backend = 'docker', network = CASE name WHEN 'Linux' THEN 'proxy' ELSE 'normal' END")
  swarm.database("INSERT INTO runner_grants (machine_id, user_id) SELECT m.id, u.id FROM machines m, users u")
  // Now, because each start prints another setup link until there is an account.
  await swarm.restart({ SWARM_TEST_SLACK: slack.address, SWARM_TEST_GITHUB: gitHub.address })

  // Nobody may have bots before an administrator says so, and nothing shows them.
  await page.goto("/people")
  await expect(page.getByRole("link", { name: "Bots", exact: true })).toHaveCount(0)
  await page.getByRole("link", { name: "alex", exact: true }).click()
  await press(page, "Give")
  const dialog = page.getByRole("dialog")
  await dialog.getByRole("button", { name: "Give" }).click()
  await page.getByRole("link", { name: "Bots", exact: true }).click()
  await expect(page.getByText("No bots yet.")).toBeVisible()
  await press(page, "New bot")
  await dialog.getByLabel("Name").fill("Fern")
  await dialog.getByRole("button", { name: "Continue" }).click()
  await expect(page.getByRole("heading", { name: "Fern", level: 1 })).toBeVisible()

  await expect(page.getByText("Step 1 of 4")).toBeVisible()
  await expect(page.getByText('"socket_mode_enabled": true')).toBeVisible()
  await pictures(page, "connect")
  await page.getByLabel("App-level token").fill("xapp-wrong")
  await page.getByLabel("Bot token").fill(BOT_TOKEN)
  await press(page, "Connect")
  await expect(page.getByRole("alert")).toContainText("Slack doesn't accept this token")
  await page.getByLabel("App-level token").fill(APP_TOKEN)
  await press(page, "Connect")

  await expect(page.getByText("Step 2 of 4")).toBeVisible()
  await press(page, "Make a code")
  const code = page.getByText(/^[A-Z0-9]{4}-[A-Z0-9]{4}$/)
  await expect(code).toBeVisible()
  await pictures(page, "code")
  const connected = "SELECT 1 / count(*) FROM bots WHERE home_name <> ''"
  await expect(() => swarm.database(connected)).toPass()
  await expect(async () => slack.write("U2", (await code.textContent())!)).toPass()
  await expect(page.getByText("riley (U2) sent the code in Slack.")).toBeVisible({ timeout: 20_000 })
  await pictures(page, "is-this-you")
  await press(page, "No, that's someone else")
  await press(page, "Make a code")
  await expect(code).toBeVisible()
  slack.write("U1", (await code.textContent())!)
  await press(page, "Yes, that's me")

  await expect(page.getByText("Step 3 of 4")).toBeVisible()
  const machine = part(page, "Machine")
  await expect(machine.getByText("Old machine: Its sandboxes don't use the proxy")).toBeVisible()
  await machine.getByRole("combobox").click()
  await expect(page.getByRole("option", { name: "Old machine" })).toHaveAttribute("data-combobox-disabled", "true")
  await page.getByRole("option", { name: "Linux" }).click()

  await expect(page.getByText("Step 4 of 4")).toBeVisible()
  const model = part(page, "Model")
  await press(page, "Add connection")
  await dialog.getByLabel("Name").fill("Key for Fern")
  await dialog.getByLabel("API key").fill("sk-planted-0123456789")
  await dialog.getByRole("button", { name: "Add", exact: true }).click()
  await expect(model.getByRole("cell", { name: "Key for Fern", exact: true })).toBeVisible()
  await expect(model.getByRole("combobox", { name: "AI connection" })).toHaveValue("Key for Fern")
  await model.getByRole("combobox", { name: "Model" }).fill("some-model")
  await pictures(page, "model")
  await press(page, "Save model")

  await expect(part(page, "Alex's greenhouse").getByText("Connected", { exact: true })).toBeVisible({ timeout: 30_000 })
  const guests = part(page, "Who may talk to it")
  await expect(guests.getByRole("row", { name: "alex You" })).toBeVisible()
  // With only its owner there, a plan of theirs is possible.
  await expect(model.getByRole("button", { name: "Sign in to Claude" })).toBeEnabled()
  await press(page, "Add person")
  await dialog.getByRole("combobox").fill("ri")
  await page.getByRole("option", { name: "riley" }).click()
  await dialog.getByRole("button", { name: "Add", exact: true }).click()
  await expect(guests.getByRole("row", { name: "riley Person" })).toBeVisible()
  await expect(model.getByRole("button", { name: "Sign in to Claude" })).toBeDisabled()

  await press(page, "Add channel")
  await dialog.getByRole("combobox").click()
  await page.getByRole("option", { name: "#greenhouse" }).click()
  await expect(dialog.getByText("Anyone in the workspace can read this channel, and join it.")).toBeVisible()
  await expect(dialog.getByText("This channel has 1 guest, who can read what the bot writes.")).toBeVisible()
  await pictures(page, "channel")
  await dialog.getByRole("button", { name: "Add", exact: true }).click()
  await expect(guests.getByRole("row", { name: "#greenhouse Everyone in this channel" })).toBeVisible()
  await press(page, "Change #greenhouse")
  await dialog.getByLabel("Tokens in a day").fill("500000")
  await dialog.getByLabel("Allow commands").click()
  await dialog.getByRole("button", { name: "Save" }).click()
  await expect(guests.getByText("allow commands, use 500K tokens a day")).toBeVisible()

  // The owner of an organization makes its app at GitHub, without an account here.
  const github = part(page, "GitHub")
  await github.getByLabel("In an organization that someone else owns").click()
  await github.getByLabel("Organization", { exact: true }).fill("greenhouse-team")
  await press(page, "Make a link")
  const link = github.getByText(/\/bot-app\//)
  await expect(link).toBeVisible()
  await pictures(page, "link")
  const address = (await link.textContent())!
  const elsewhere = await (await browser.newContext({ baseURL: swarm.url })).newPage()
  elsewhere.on("pageerror", (error) => problems.push(error.message))
  await elsewhere.goto(address)
  await expect(elsewhere.getByRole("heading", { name: "An app for Fern" })).toBeVisible()
  await expect(elsewhere.getByText("alex")).toHaveCount(0)
  await pictures(elsewhere, "app")
  await press(elsewhere, "Continue at GitHub")
  await expect(elsewhere.getByRole("heading", { name: "Create GitHub App" })).toBeVisible()
  const back = (await elsewhere.getByRole("link").getAttribute("href"))!
  await elsewhere.getByRole("link").click()
  await expect(elsewhere.getByRole("heading", { name: "Install" })).toBeVisible()
  await elsewhere.getByRole("link").click()
  await expect(elsewhere.getByRole("heading", { name: "Done" })).toBeVisible()
  await expect(elsewhere.getByRole("link")).toHaveCount(0)
  await elsewhere.goto(back)
  await expect(elsewhere.getByRole("alert")).toContainText("The link is too old or was used already.")
  await elsewhere.goto(address)
  await expect(elsewhere.getByRole("alert")).toContainText("Ask for a new one.")

  await expect(github.getByText("Show who you are at GitHub")).toBeVisible({ timeout: 20_000 })
  await pictures(page, "who")
  await press(page, "Continue at GitHub")
  await page.getByRole("link", { name: "Go on" }).click()
  await expect(github.getByText("alex-example")).toBeVisible()
  await github.getByLabel("greenhouse-team/shop").click()
  await expect(github.getByText("salaries")).toHaveCount(0)
  await expect(github.getByText("Private and public together")).toHaveCount(0)
  await github.getByLabel("greenhouse-team/site").click()
  await expect(github.getByText("Private and public together")).toBeVisible()
  await press(page, "Save repositories")
  await expect(page.getByRole("button", { name: "Save repositories" })).toBeDisabled()
  await github.getByLabel("Merge too").click()
  await expect(github.getByLabel("Merge too")).toBeChecked()
  await expect(github.getByLabel("Merge too")).toBeEnabled()
  await press(page, "Change #greenhouse")
  await dialog.getByLabel(/^Merge/).click()
  await dialog.getByLabel("Only some repositories").click()
  await dialog.getByLabel("greenhouse-team/site").click()
  await pictures(page, "rights")
  await dialog.getByRole("button", { name: "Save" }).click()
  await expect(guests.getByText("allow commands, merge, use 1 of 2 repositories, use 500K tokens a day")).toBeVisible()

  await page.getByRole("textbox", { name: "Instructions" }).fill("Help with the web shop.")
  await press(page, "Save instructions")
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
  await limit.getByLabel("Tokens in a day").fill("2000000")
  await press(page, "Save limit")
  await expect(page.getByText("0 of 2M")).toBeVisible()
  await page.reload()
  await expect(page.getByRole("textbox", { name: "Instructions" })).toHaveValue("Help with the web shop.")
  await expect(commands.getByLabel("Commands that need nobody")).toHaveValue("npm test\nls")
  await expect(model.getByRole("combobox", { name: "Model" })).toHaveValue("some-model")
  await pictures(page, "ready")

  await press(page, "Disconnect")
  await dialog.getByRole("button", { name: "Disconnect" }).click()
  await expect(dialog.getByText("The app is still at GitHub.")).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(github.getByLabel("In my own account")).toBeChecked()

  await press(page, "Remove riley")
  await dialog.getByRole("button", { name: "Remove" }).click()
  await expect(guests.getByRole("row", { name: "riley Person" })).toHaveCount(0)
  await page.getByRole("link", { name: "Bots", exact: true }).first().click()
  await expect(page.getByRole("row", { name: "Fern Slack, Alex's greenhouse Works 0" })).toBeVisible()
  await pictures(page, "list")

  // Administrators see everyone's bots, and can stop each.
  await page.goto("/people")
  await page.getByRole("link", { name: "All bots" }).click()
  await expect(page.getByRole("row", { name: "Fern alex Slack Linux 0 May work" })).toBeVisible()
  await press(page, "Stop Fern of alex")
  await dialog.getByRole("button", { name: "Stop" }).click()
  await expect(page.getByText("Stopped", { exact: true })).toBeVisible()
  await pictures(page, "all")
  await page.goto("/bots")
  await expect(page.getByText("Turned off")).toBeVisible()
  await page.getByRole("link", { name: "Fern" }).click()
  await expect(page.getByText("An administrator stopped this bot.")).toBeVisible()
  await page.goto("/people/bots")
  await press(page, "Let it work: Fern of alex")
  await expect(page.getByText("May work")).toBeVisible()

  // Something is missing later, and Alex can still take people away.
  swarm.database("UPDATE bots SET ai_connection_id = NULL")
  await page.goto("/bots")
  await page.getByRole("link", { name: "Fern" }).click()
  await expect(part(page, "Model")).toHaveCount(1)
  await expect(guests.getByRole("row", { name: "#greenhouse Everyone in this channel" })).toBeVisible()
  await expect(page.getByText("Step 4 of 4")).toHaveCount(0)
  await pictures(page, "missing")
  await press(page, "Delete")
  await dialog.getByRole("button", { name: "Delete" }).click()
  await expect(page.getByText("No bots yet.")).toBeVisible()
  expect(problems).toEqual([])
})

test("Alex sets up a bot in Discord, and adds a channel and a role", async ({ browser }) => {
  const discord = await Discord.start()
  const own = await Swarm.start(false, "discord")
  try {
    const context = await browser.newContext({ baseURL: own.url })
    const page = await context.newPage()
    const problems: string[] = []
    page.on("pageerror", (error) => problems.push(error.message))
    await page.goto(own.setupLink)
    await page.getByLabel("Username").fill("alex")
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD)
    await page.getByLabel("Repeat password").fill(PASSWORD)
    await press(page, "Create administrator")
    await expect(page.getByRole("heading", { name: "Your machines" })).toBeVisible()
    own.database("UPDATE users SET may_have_bots = true")
    await own.restart({ SWARM_TEST_DISCORD: discord.address, SWARM_TEST_DISCORD_LOOKS: "1" })

    await page.goto("/bots")
    await press(page, "New bot")
    const dialog = page.getByRole("dialog")
    await dialog.getByLabel("Name").fill("Fern")
    await dialog.getByLabel("Discord").click()
    await pictures(page, "discord-new")
    await dialog.getByRole("button", { name: "Continue" }).click()
    await expect(page.getByText("Your bot in Discord")).toBeVisible()
    await expect(page.getByRole("link", { name: "Discord's Developer Portal" })).toHaveAttribute("href", "https://discord.com/developers/applications")
    await pictures(page, "discord-connect")

    // One thing after the other, with where to correct it.
    const says = page.getByRole("alert")
    await page.getByLabel("Bot token").fill("wrong")
    await press(page, "Connect")
    await expect(says).toContainText("Discord doesn't accept this token")
    await expect(says.getByRole("link")).toHaveCount(0)
    await page.getByLabel("Bot token").fill(TOKEN)
    await press(page, "Connect")
    await expect(says).toContainText("Message Content Intent")
    await expect(says.getByRole("link", { name: "Open its app in Discord" })).toHaveAttribute("href", /\/100000000000000002\/bot$/)
    discord.reads = true
    await press(page, "Connect")
    await expect(says).toContainText("The bot is in no server yet.")
    await expect(says.getByRole("link", { name: "Add it to your server" })).toHaveAttribute("href", /client_id=100000000000000002&scope=bot&permissions=309237746688$/)
    await pictures(page, "discord-server")
    discord.isInServer = true
    discord.isPublic = true
    await press(page, "Connect")

    await expect(page.getByText("Step 2 of 4")).toBeVisible()
    await press(page, "Make a code")
    const code = page.getByText(/^[A-Z0-9]{4}-[A-Z0-9]{4}$/)
    await expect(page.getByText("press Fern in the list of members")).toBeVisible()
    await expect(async () => discord.write(ALEX, (await code.textContent())!)).toPass()
    await expect(page.getByText(`Alex (${ALEX}) sent the code in Discord.`)).toBeVisible({ timeout: 20_000 })
    await press(page, "Yes, that's me")
    await expect(page.getByText("Step 3 of 4")).toBeVisible()

    // It works although others could add it, and the page says how to end that.
    const note = page.getByRole("alert").filter({ hasText: "Anyone can add this bot to their own server." })
    await expect(note).toContainText("Look at this in Discord")
    await expect(note.getByRole("link")).toHaveAttribute("href", /\/bot$/)

    // The rest of the page shows once a bot was set up before.
    own.database("UPDATE bots SET instructions = 'Help with the web shop.'")
    const guests = part(page, "Who may talk to it")
    await expect(guests.getByRole("row", { name: "Alex You" })).toBeVisible()
    await expect(page.getByRole("button", { name: "Change token", exact: true })).toBeVisible()
    await press(page, "Add role")
    await dialog.getByRole("combobox").click()
    await expect(page.getByRole("option")).toHaveText(["@Greenhouse team"])
    await page.getByRole("option", { name: "@Greenhouse team" }).click()
    await expect(dialog.getByText("Whoever may give this role in Discord decides")).toBeVisible()
    await pictures(page, "discord-role")
    await dialog.getByRole("button", { name: "Add", exact: true }).click()
    await expect(guests.getByRole("row", { name: "@Greenhouse team Everyone with this role" })).toBeVisible()

    await press(page, "Add channel")
    await dialog.getByRole("combobox").click()
    await page.getByRole("option", { name: "#greenhouse" }).click()
    await expect(dialog.getByText("Everyone in the server can read this channel, about 1,200 people.")).toBeVisible()
    await dialog.getByRole("combobox").click()
    await page.getByRole("option", { name: "#orders" }).click()
    await expect(dialog.getByText("These roles can read it: Greenhouse team (12).")).toBeVisible()
    await pictures(page, "discord-channel")
    await dialog.getByRole("button", { name: "Add", exact: true }).click()
    await expect(guests.getByRole("row", { name: "#orders Everyone in this channel" })).toBeVisible()

    await press(page, "Add person")
    await dialog.getByRole("combobox").fill("ri")
    await page.getByRole("option", { name: "Riley" }).click()
    await dialog.getByRole("button", { name: "Add", exact: true }).click()
    await expect(guests.getByRole("row", { name: "Riley Person" })).toBeVisible()
    await pictures(page, "discord-ready")
    expect(problems).toEqual([])
  } finally {
    await own.stop()
    await discord.stop()
  }
})

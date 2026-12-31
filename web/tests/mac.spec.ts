import { readFile } from "node:fs/promises"
import { join } from "node:path"

import { expect, test } from "@playwright/test"

import { Accounts } from "./accounts"
import { Swarm } from "./swarm"

test.skip(process.platform !== "darwin", "only macOS can confine an agent like that")

/** The worker downloads Node for agents first. */
const PATIENCE = 90_000

test("an agent works on a Mac without Docker", async ({ browser }) => {
  test.setTimeout(300_000)
  const accounts = await Accounts.start()
  // With a database of its own, because the pages after this one need theirs empty.
  const swarm = await Swarm.start(false, "mac")
  const context = await browser.newContext({ baseURL: swarm.url })
  const page = await context.newPage()
  const send = async (method: string, path: string, data?: object) => {
    const response = await page.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
    const text = await response.text()
    expect(response.ok(), `${method} ${path}: ${text}`).toBe(true)
    return text && JSON.parse(text)
  }
  const dialog = page.getByRole("dialog")
  const press = async (name: string) => {
    await expect(dialog).toHaveCount(0)
    await page.getByRole("button", { name, exact: true }).click()
  }
  const picture = async (name: string) => {
    await page.waitForTimeout(400)
    await page.screenshot({ path: `test-results/mac-${name}.png`, fullPage: true })
  }
  try {
    await send("POST", new URL(swarm.setupLink).pathname, { username: "alex", password: "correct horse battery" })
    const [{ id: person }] = await send("GET", "/people")
    const { id: host } = await send("POST", "/hosts", { name: "Mac" })
    const { code } = await send("POST", `/hosts/${host}/code`)
    await swarm.joinHost(host, code, undefined, accounts.socket)

    // Alex turns it on, and sets up a machine with it.
    await page.goto(`/hosts/${host}`)
    const section = page.getByRole("region", { name: "Sandboxes directly on this host" })
    await section.getByRole("button", { name: "Turn on" }).click({ timeout: 30_000 })
    await dialog.getByRole("radio", { name: "No, on another computer" }).check()
    await dialog.getByRole("button", { name: "Turn on" }).click()
    await expect(section.getByText("On", { exact: true })).toBeVisible()
    await expect(page.getByText("agents run together in one account directly on this Mac")).toBeVisible()
    await picture("host")
    await press("Add machine")
    await dialog.getByLabel("Name").fill("Mac")
    await dialog.getByRole("combobox", { name: "System" }).click()
    await page.getByRole("option", { name: "macOS" }).click()
    await dialog.getByRole("button", { name: "Add machine" }).click()
    await page.getByRole("row", { name: /Mac macOS/ }).getByRole("link", { name: "Mac" }).click()
    await press("Set up sandboxes")
    await dialog.getByRole("combobox", { name: "Made with" }).click()
    await page.getByRole("option", { name: "Directly on the host" }).click()
    await dialog.getByRole("button", { name: "Save" }).click()
    await press("Choose network")
    await dialog.getByRole("radio", { name: "Normal network" }).check()
    await picture("network")
    await dialog.getByRole("button", { name: "Save" }).click()
    await expect(dialog).toHaveCount(0)
    const machine = new URL(page.url()).pathname
    await picture("machine")
    await send("PUT", `${machine}/access/person-${person}`)
    await send("PATCH", machine, { shares: swarm.shares })
    const service = { provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
    await send("POST", "/ai-connections", { name: "Work", ...service })
    // The stand-in has no certificate.
    swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")

    // Alex asks an agent there, which works in a sandbox of its own.
    await page.goto(`/machines/${machine.split("/").at(-1)}`)
    await page.getByRole("link", { name: "Start session" }).click()
    await page.getByRole("combobox", { name: "Model" }).fill("test-model")
    await page.getByRole("textbox", { name: "Prompt" }).fill("$ uname; echo hello > notes.txt; pwd\nI wrote notes.txt on this Mac.")
    await picture("new-session")
    await press("Start")
    const talk = page.getByRole("log", { name: "Conversation" })
    await talk.getByRole("button", { name: "Allow once" }).click({ timeout: PATIENCE })
    const reply = talk.getByRole("article", { name: "Reply" })
    await expect(reply).toHaveText("I wrote notes.txt on this Mac.", { timeout: 60_000 })
    await talk.getByRole("button", { name: /uname/ }).click()
    await expect(talk.getByText("Darwin", { exact: false }).first()).toBeVisible()
    await picture("session")

    // It takes a connection that is newer than itself.
    await send("POST", "/ai-connections", { name: "Newer", ...service })
    swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
    await page.goto(`/machines/${machine.split("/").at(-1)}`)
    await page.getByRole("link", { name: "Start session" }).click()
    await page.getByRole("combobox", { name: "AI connection" }).click()
    await page.getByRole("option", { name: "Newer" }).click()
    await page.getByRole("combobox", { name: "Model" }).fill("test-model")
    await page.getByRole("textbox", { name: "Prompt" }).fill("Here too.")
    await press("Start")
    await expect(reply).toHaveText("Here too.", { timeout: 60_000 })

    // One account is for the agent, and one for each sandbox. The file is only in the first.
    const made = [...accounts.made.values()]
    const sandboxes = made.filter(({ isAgent }) => !isAgent)
    expect([made.length, sandboxes.length]).toEqual([3, 2])
    const notes = sandboxes.map(({ folder }) => readFile(join(folder, "workspace/notes.txt"), "utf8").catch(() => "nothing"))
    expect((await Promise.all(notes)).sort()).toEqual(["hello\n", "nothing"])
  } finally {
    await swarm.stop()
    await accounts.stop()
  }
})

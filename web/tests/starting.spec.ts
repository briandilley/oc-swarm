import { expect, test } from "@playwright/test"

import { onQemu, Swarm } from "./swarm"

test.skip(!onQemu, "containers start at once. ./check runs this with virtual machines where it can")

test("the page says that a sandbox is still starting", async ({ browser }) => {
  const swarm = await Swarm.start()
  const context = await browser.newContext({ baseURL: swarm.url })
  const page = await context.newPage()
  const send = async (method: string, path: string, data?: object) => {
    const response = await page.request.fetch(`/api${path}`, { method, data, headers: { "sec-fetch-site": "same-origin" } })
    expect(response.ok(), `${method} ${path}: ${await response.text()}`).toBe(true)
    const text = await response.text()
    return text && JSON.parse(text)
  }
  try {
    await send("POST", new URL(swarm.setupLink).pathname, { username: "alex", password: "correct horse battery" })
    const [{ id: person }] = await send("GET", "/people")
    const { id: host } = await send("POST", "/hosts", { name: "Home server" })
    await send("POST", `/hosts/${host}/machines`, { name: "Virtual machines", system: "linux" })
    await swarm.joinHost(host, (await send("POST", `/hosts/${host}/code`)).code)
    await expect.poll(async () => (await send("GET", `/hosts/${host}`)).online).toBe(true)
    const [{ id: machine }] = (await send("GET", `/hosts/${host}`)).machines
    await send("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
    await send("PATCH", `/hosts/${host}/machines/${machine}`, {
      sandboxes: await swarm.sandboxes("alpine:3.20"),
      network: { network: "proxy" },
    })
    const service = { provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
    const { id: connection } = await send("POST", "/ai-connections", { name: "Work", ...service })
    // The stand-in has no certificate.
    swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")

    const held = swarm.holdNextVirtualMachine()
    const { id } = await send("POST", "/sessions", {
      machineId: machine,
      aiConnectionId: connection,
      model: "test-model",
      text: "$ echo slow-start\nThere at last",
    })
    const goOn = await held
    try {
      await page.goto(`/sessions/${id}`)
      await expect(page.getByText("Starting", { exact: true })).toBeVisible()
      await expect(page.getByText("Getting the agent and its sandbox ready")).toBeVisible()
      // Longer than the agent itself needs, and the page still says so.
      await page.waitForTimeout(15_000)
      await expect(page.getByText("Starting", { exact: true })).toBeVisible()
      await expect(page.getByText("Getting the agent and its sandbox ready")).toBeVisible()
      await page.screenshot({ path: "test-results/session-starting.png" })
      await page.getByRole("link", { name: "Open its sandbox" }).click()
      await expect(page.getByText("Starting", { exact: true })).toBeVisible()
      await page.screenshot({ path: "test-results/sandbox-starting.png" })
      await page.goBack()
    } finally {
      goOn()
    }
    await page.getByRole("button", { name: "Allow once" }).click({ timeout: 60_000 })
    await expect(page.getByText("There at last")).toBeVisible({ timeout: 20_000 })
    await expect(page.getByText("Getting the agent and its sandbox ready")).toBeHidden()
  } finally {
    await swarm.stop()
  }
})

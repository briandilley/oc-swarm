import { defineConfig, devices } from "@playwright/test"

export default defineConfig({
  testDir: "tests",
  workers: 1,
  timeout: 120_000,
  reporter: "list",
  use: { ...devices["Desktop Chrome"], trace: "retain-on-failure" },
})

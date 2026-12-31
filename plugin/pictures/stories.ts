// What Riley and the agents say in the pictures. The agents really do it, in a copy of `greenhouse`.

import type { Story } from "./ai.ts"

export const REPOSITORY = "https://git.example.com/riley/greenhouse.git"
const [TOWER, VMS] = ["Linux tower", "Test VMs"]

const FLAKY: Story = {
  prompt: "The readings test fails about once in twenty runs. Find out why and fix it.",
  title: "Fix the flaky test",
  replies: [
    { says: "I'll look at the test and at the code that it checks.", uses: [["grep", { pattern: "lastHour" }], ["read", { path: "src/readings.ts" }], ["read", { path: "tests/readings.test.ts" }]] },
    {
      says: "The test and `lastHour` each ask for the time. If a millisecond passes in between, the oldest reading is just over an hour old and gets left out. I'll let the test pass its own time.",
      uses: [
        [
          "edit",
          {
            path: "src/readings.ts",
            oldString: "lastHour(readings: Reading[]) {\n  const since = Date.now() - HOUR",
            newString: "lastHour(readings: Reading[], now = Date.now()) {\n  const since = now - HOUR",
          },
        ],
        ["edit", { path: "tests/readings.test.ts", oldString: "lastHour(readings).length", newString: "lastHour(readings, now).length" }],
      ],
    },
    { uses: [["shell", { command: "npm test -- readings" }]] },
    { says: "Fixed. `lastHour` now takes the time as an argument, and the test uses one time for everything. The readings test passes, and the dashboard works as before." },
  ],
}

const CHARTS: Story = {
  prompt: "Update the dashboard's chart library to its latest version, and fix what breaks.",
  title: "Update the chart library",
  replies: [
    { says: "I'll see where the dashboard draws something.", uses: [["read", { path: "src/dashboard.ts" }], ["read", { path: "package.json" }]] },
    { says: "Reading what changed between the two versions", stays: true },
  ],
}

const SENSORS: Story = {
  prompt: "Write a short guide in the README for adding a sensor.",
  title: "Write a guide for new sensors",
  replies: [
    { uses: [["read", { path: "README.md" }], ["read", { path: "src/readings.ts" }]] },
    {
      uses: [
        [
          "edit",
          {
            path: "README.md",
            oldString: "shows it on a web dashboard.\n",
            newString: "shows it on a web dashboard.\n\n## Add a sensor\n\n1. Give it a name.\n2. Send a reading every minute, with `at` and `celsius`.\n3. Look for it on the dashboard.\n",
          },
        ],
      ],
    },
    { says: "The README has a new part, “Add a sensor”, with three steps: name the sensor, send a reading every minute, and look for it on the dashboard." },
  ],
}

/** On the laptop itself. */
const FROST: Story = {
  prompt: "Have the dashboard warn about frost below 3 °C.",
  title: "Warn about frost",
  replies: [
    { says: "I'll look at how the dashboard sums up the last hour.", uses: [["read", { path: "src/dashboard.ts" }]] },
    {
      uses: [
        [
          "edit",
          {
            path: "src/dashboard.ts",
            oldString: "  return `Between",
            newString: "  if (Math.min(...recent) < 3) return `Frost warning: ${Math.min(...recent)} °C`\n  return `Between",
          },
        ],
      ],
    },
    { says: "Done. Below 3 °C, the dashboard now says “Frost warning” and how cold it was. Everything else looks as before." },
  ],
}

const HUMIDITY: Story = {
  prompt: "Keep the humidity of each reading, next to its temperature. Sensors that don't measure it leave it out.",
  title: "Store the humidity",
  replies: [
    { uses: [["read", { path: "src/readings.ts" }]] },
    { uses: [["edit", { path: "src/readings.ts", oldString: "celsius: number }", newString: "celsius: number; humidity?: number }" }]] },
    { says: "Each reading can have a humidity now.\n\nRunning all tests next.", stays: true },
  ],
}
const SHOW_HUMIDITY: Story = {
  prompt: "Show the humidity of the last hour on the dashboard. “Store the humidity” adds it to each reading.",
  title: "Show it on the dashboard",
  replies: [{ uses: [["read", { path: "src/dashboard.ts" }]] }, { uses: [["shell", { command: "npm test -- dashboard" }]] }, { says: "The dashboard shows the humidity." }],
}
const PLAN: Story = {
  prompt: "Add humidity to the greenhouse. Split it between two agents on my machines.",
  title: "Add humidity",
  replies: [
    {
      says: "This splits well: one agent stores the humidity, and another one shows it.",
      uses: [
        [
          "remote_plan",
          {
            tasks: [
              { title: HUMIDITY.title, prompt: HUMIDITY.prompt, machine: TOWER, connection: "Shared local models", model: "Qwen3 Coder 30B", repository: REPOSITORY },
              { title: SHOW_HUMIDITY.title, prompt: SHOW_HUMIDITY.prompt, machine: VMS, connection: "Shared local models", model: "gpt-oss 120B", repository: REPOSITORY },
            ],
          },
        ],
      ],
    },
    { says: "The plan is ready. Read it with /swarm-plan. Both agents start once you approve it, and I'll sum up what they did." },
  ],
}

/** With a model that costs something, for the picture of what a session used. */
const EMPTY: Story = {
  prompt: "What does the dashboard say while there are no readings? Suggest something more helpful.",
  title: "Improve the empty dashboard",
  replies: [
    { says: "I'll look at what it says now.", uses: [["read", { path: "src/dashboard.ts" }], ["read", { path: "src/readings.ts" }], ["read", { path: "README.md" }]] },
    {
      says: "It only says “No readings in the last hour”. Nobody learns from that what to do.",
      uses: [
        [
          "edit",
          { path: "src/dashboard.ts", oldString: "No readings in the last hour", newString: "No readings in the last hour. Check that the sensors have power." },
        ],
      ],
    },
    { says: "Without readings, the dashboard now also says to check that the sensors have power." },
  ],
}

/** In Slack, where someone asks Riley's bot. */
const THREAD: Story = {
  prompt: "The sensor by the door has sent nothing since this morning. What can I check before I climb up there?",
  title: "Silent sensor by the door",
  replies: [
    {
      says: "Check these from below first:\n\n1. Is its light on? If not, the battery is empty.\n2. Does the sensor beside it still send? If neither does, restart the receiver.\n\nIf the light is on and the other one sends, pair this sensor again: hold its button until the light blinks.",
    },
  ],
}

export const STORIES = { FLAKY, CHARTS, SENSORS, FROST, PLAN, HUMIDITY, SHOW_HUMIDITY, EMPTY, THREAD }

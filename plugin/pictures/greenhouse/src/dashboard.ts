import { lastHour, type Reading } from "./readings.ts"

/** What the dashboard says about the last hour. */
export function summary(readings: Reading[]) {
  const recent = lastHour(readings).map(({ celsius }) => celsius)
  if (!recent.length) return "No readings in the last hour"
  return `Between ${Math.min(...recent)} and ${Math.max(...recent)} °C`
}

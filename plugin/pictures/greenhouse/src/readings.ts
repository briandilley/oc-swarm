export type Reading = { at: number; celsius: number }

export const HOUR = 60 * 60 * 1000

/** The readings of the last hour, oldest first. */
export function lastHour(readings: Reading[]) {
  const since = Date.now() - HOUR
  return readings.filter(({ at }) => at >= since)
}

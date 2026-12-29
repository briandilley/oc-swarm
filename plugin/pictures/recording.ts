export const [COLUMNS, ROWS] = [110, 32]
export const RECORDINGS = new URL("../../web/test-results/pictures/", import.meta.url).pathname

/** What OpenCode sent to its terminal, and after how many milliseconds. A still is all of it up to some part. */
export type Recording = { data: [after: number, data: string][]; stills: Record<string, number> }

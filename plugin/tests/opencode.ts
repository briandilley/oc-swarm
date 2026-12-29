import { join } from "node:path"

/** The OpenCode that the tests use. `TEST_OPENCODE=newer` takes the one in that folder instead. */
export const opencode = join(import.meta.dirname, "..", process.env.TEST_OPENCODE ?? "", "node_modules/.bin/opencode")

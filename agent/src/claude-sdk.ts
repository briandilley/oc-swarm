// Takes the place of Anthropic's package in the bundle, because its license doesn't let us
// pass it on. The worker downloads the original next to Claude Code. These load it once
// they are used, which is only for a Claude plan, so everything else works without it.

import { createRequire } from "node:module"

import { SDK } from "./claude-programs"

const load = createRequire(import.meta.url)
const original =
  (name: string) =>
  (...input: unknown[]) =>
    load(SDK)[name](...input)

export const query = original("query")
export const getSessionInfo = original("getSessionInfo")
export const getSessionMessages = original("getSessionMessages")
export const forkSession = original("forkSession")
export const deleteSession = original("deleteSession")

// How tokens and costs look. The server's web pages use this file too.

/** What agents used. Costs are estimates in US dollars. */
export type Used = {
  input: number
  output: number
  reasoning: number
  cacheRead: number
  cacheWrite: number
  /** Missing without any known price. */
  cost: number | null
  /** Whether some of it has no known price, so the cost leaves that out. */
  unpriced: boolean
}
/** Of one session. */
export type SessionUsed = Used & {
  /** Whether a Claude or ChatGPT plan is part of it, which has no cost. */
  plan: boolean
}

export const tokensOf = (used: Used) => used.input + used.output + used.reasoning + used.cacheRead + used.cacheWrite

/** People can fake their own numbers, so these may be far too large. */
export const amount = (count: number) => {
  if (count >= 1e15) return "over 999T"
  if (count < 10_000) return count.toLocaleString()
  return count.toLocaleString(undefined, { notation: "compact", maximumFractionDigits: 1 })
}
export const dollars = (cost: number) => {
  if (cost >= 1e9) return "over $1B"
  if (cost < 0.01) return "under $0.01"
  return cost.toLocaleString(undefined, { style: "currency", currency: "USD" })
}

/** All of it in one sentence, which says what the cost leaves out. */
export function inWords(used: SessionUsed) {
  const tokens = `${amount(tokensOf(used))} tokens`
  const leftOut = [used.plan && "AI plans", used.unpriced && "models that have no known price"].filter(Boolean)
  if (used.cost !== null)
    return `${tokens}, an estimated ${dollars(used.cost)}${leftOut.length ? ` without ${leftOut.join(" and ")}` : ""}`
  if (used.unpriced) return `${tokens}. No cost is known`
  // Nobody bills for shared models, and nothing else is left.
  return used.plan ? `${tokens} of an AI plan` : tokensOf(used) > 0 ? `${tokens} of shared local models` : tokens
}

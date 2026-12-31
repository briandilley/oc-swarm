// Addresses of Git repositories, as people copy them from anywhere. The server's web pages use this file too.

/** The server's limit. */
const LONGEST_ADDRESS = 500

/** Without a branch, it's the repository's usual one. */
export type Repository = { address: string; branch: string }

/** What someone entered. */
export type Typed = {
  /** Where a sandbox can clone it. */
  address: string
  /** What the address has after `tree/` or `blob/`: a branch, and maybe a file or folder in it. */
  within?: string
  /** What it leads to instead of a branch, so that nobody gets another one without a word. */
  not?: "pull request" | "commit"
}

/** What GitHub's pages for branches and files have in their address. */
const WITHIN = new Set(["tree", "blob", "blame", "raw", "edit", "commits"])
const COMMIT = /^[0-9a-f]{40}$/

/** Reads what someone typed or pasted: an address in any form, that of a page at GitHub, or only the name there.
 * Otherwise says what is wrong with it. */
export function typedAddress(typed: string): Typed | { problem: string } {
  let text = typed.trim()
  // A name of an owner has no dot, so this is no address of another host.
  if (/^[\w-]+\/[\w.-]+\/?$/.test(text)) text = `https://github.com/${text}`
  // As browsers show it.
  else if (/^[\w-]+(\.[\w-]+)+(:\d+)?\//.test(text)) text = `https://${text}`
  const page = /^https?:\/\//i.test(text) && URL.canParse(text) ? new URL(text) : undefined
  if (!page || !/^(www\.)?github\.com$/.test(page.hostname)) return webAddress(text)
  const [owner, name, kind, ...rest] = page.pathname.split("/").filter(Boolean)
  const repository = name?.replace(/\.git$/, "")
  if (!owner || !repository) return { problem: "isn't complete" }
  const read = webAddress(`https://github.com/${owner}/${repository}`)
  if ("problem" in read) return read
  if (kind === "pull" && rest.length) return { ...read, not: "pull request" }
  if (kind === "commit") return { ...read, not: "commit" }
  if (!kind || !WITHIN.has(kind)) return read
  const within = decoded(rest.join("/")).replace(/^refs\/(heads|tags)\//, "")
  if (COMMIT.test(within.split("/")[0]!)) return { ...read, not: "commit" }
  return within ? { ...read, within } : read
}

/** The branch that such an address means. It can have a `/` in its name, so only a list of all can tell. */
export const branchIn = (within: string, names: string[]) =>
  names.filter((name) => within === name || within.startsWith(`${name}/`)).sort((one, other) => other.length - one.length)[0]

/** The name of a repository at GitHub in small letters, or the address of one elsewhere. The same one can be written in
 * several ways. */
export function nameOf(address: string) {
  if (!URL.canParse(address)) return address
  const { hostname, pathname } = new URL(address)
  const path = pathname.replace(/^\/+|\/+$/g, "").replace(/\.git$/, "")
  return hostname === "github.com" ? path.toLowerCase() : `${hostname}/${path}`
}

const decoded = (text: string) => {
  try {
    return decodeURIComponent(text)
  } catch {
    return text
  }
}

/**
 * Turns the address of a remote into one that a sandbox could clone from, without any
 * username, password or token in it. Otherwise says what is wrong with the address.
 */
export function webAddress(remote: string): { address: string } | { problem: string } {
  const local = { problem: "only works on this computer" }
  let text = remote.trim()
  // Has Git run a program of that name.
  if (/^[^/:]*::/.test(text)) return local
  let ssh = /^(ssh|git\+ssh|ssh\+git):\/\//i.test(text)
  if (ssh) {
    if (!URL.canParse(text)) return { problem: "isn't complete" }
    // Its port is only for SSH.
    const { hostname, pathname } = new URL(text)
    text = `https://${hostname}${pathname}`
  } else if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(text)) {
    // Such as git@github.com:alex/shop.git. One letter is a drive on Windows.
    const [, host, path] = /^(?:[^/]*@)?([^/:@]{2,}):\/*(.*)$/.exec(text) ?? []
    if (!host) return local
    text = `https://${host}/${path}`
    ssh = true
  }
  if (/^file:/i.test(text)) return local
  if (!/^https:/i.test(text)) return { problem: "doesn't start with https://" }
  if (!URL.canParse(text)) return { problem: "isn't complete" }
  const url = new URL(text)
  url.username = url.password = ""
  // These hosts have another name for SSH where its usual port is blocked.
  if (ssh) url.hostname = url.hostname.replace(/^(?:alt)?ssh\.(github\.com|gitlab\.com|bitbucket\.org)$/, "$1")
  if (url.search || url.hash) return { problem: "has a ? or #" }
  // Leaves out numbers, private networks and short names from the person's SSH settings.
  const top = url.hostname.replace(/\.$/, "").match(/\.([a-z]+|xn--[a-z0-9-]+)$/)?.[1]
  if (!top || ["local", "localhost", "internal", "lan", "home"].includes(top))
    return { problem: "has no public host name" }
  if (url.pathname === "/") return { problem: "isn't complete" }
  if (url.href.length > LONGEST_ADDRESS) return { problem: "is too long" }
  return { address: url.href }
}

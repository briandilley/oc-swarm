import { Alert, Anchor, Autocomplete, type AutocompleteProps, Badge, Combobox, Group, Loader, Text } from "@mantine/core"
import { useDebouncedValue } from "@mantine/hooks"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { useEffect, useState } from "react"
import { Link } from "react-router"

import { branchIn, typedAddress, type Typed } from "../../../plugin/src/address"
import {
  aboutListed,
  type Branches,
  type Checked,
  matching,
  NO_ANSWER,
  type Note,
  notesOf,
  ORGANIZATION,
  type Repositories,
  usedAt,
} from "../../../plugin/src/repositories"
import { inLine } from "../../../plugin/src/text"
import { request } from "../api"

const MOST_SHOWN = 50
/** Stands below the others if there are more. Nobody can choose it. */
const OTHERS = "Type to find the others"

/** Whether the server has to say that an address may not have a password in it. */
const hasLogin = (typed: string) => /^https?:\/\/[^/]*@/i.test(typed.trim())

/** What someone entered, if it is the address of a page at GitHub and not of a repository. */
const pageAt = (typed: string) => {
  const read = typedAddress(typed)
  return "address" in read && (read.within || read.not) && !hasLogin(typed) ? read : undefined
}

/** What a session starts with: a repository and its branch, and what the server knows about both. */
export function useStart(before: { repository: string; branch: string } | null, machine: string | undefined, sandbox: string | null) {
  const [repository, setRepository] = useState(before?.repository ?? "")
  const [branch, setBranch] = useState(before?.branch ?? "")
  /** From the address of a page, until the names of all branches say what part of it is one. */
  const [within, setWithin] = useState<string>()
  const [not, setNot] = useState<Typed["not"]>()
  const [looks, setLooks] = useState(false)

  const read = typedAddress(repository)
  // Whatever else is wrong with it, the server says.
  const address = "address" in read && !hasLogin(repository) ? read.address : repository.trim()
  const [settled] = useDebouncedValue(address, 400)
  // Only when the form opens, and not again and again while it is open. GitHub allows so many requests, and the person's
  // own `gh` needs them too.
  const once = { refetchInterval: false, refetchOnWindowFocus: false } as const
  const list = useQuery<Repositories>({
    queryKey: [`/git-connections/repositories${sandbox ? `?${new URLSearchParams({ sandbox })}` : ""}`],
    placeholderData: keepPreviousData,
    ...once,
  })
  const checked = useQuery<Checked>({
    queryKey: ["/git-connections/for", settled, sandbox, machine],
    queryFn: () => request<Checked>("POST", "/git-connections/for", { repository: settled, sandbox, machine }),
    enabled: Boolean(settled && machine) && "address" in typedAddress(settled),
    // An administrator may change the rules meanwhile. This asks for one repository, and the server remembers the answer.
    refetchInterval: 60_000,
  })
  const isAtGitHub = settled.startsWith("https://github.com/") && "address" in typedAddress(settled)
  const branches = useQuery<Branches>({
    queryKey: ["/git-connections/branches", settled],
    queryFn: () => request<Branches>("POST", "/git-connections/branches", { repository: settled }),
    enabled: isAtGitHub && (looks || within !== undefined),
    retry: false,
    ...once,
  })
  const isKnown = settled === address && (branches.data !== undefined || branches.isError)
  useEffect(() => {
    if (within === undefined || !isKnown) return
    // Without the names, the person sees what this took, and can change it.
    setBranch(branchIn(within, branches.data?.names ?? []) ?? within)
    setWithin(undefined)
  }, [within, isKnown, branches.data])

  /** Takes the repository and the branch out of the address of a page. Returns whether it was one. */
  const tidy = () => {
    const page = pageAt(repository)
    if (page) {
      setRepository(page.address)
      setBranch("")
      setWithin(page.within)
      setNot(page.not)
    }
    return Boolean(page)
  }
  const change = (typed: string) => {
    setRepository(typed)
    setWithin(undefined)
    setNot(undefined)
  }
  return {
    ...{ repository, address, branch, list, branches, tidy, change, setBranch, setLooks },
    /** What the address leads to instead of a branch, until the person names one. */
    not: branch.trim() ? undefined : not,
    checked: settled === address && address ? checked.data : undefined,
    ready: within === undefined && (!not || Boolean(branch.trim())),
  }
}

/** Has the person choose one of their repositories, or enter any address. `kept` is what else they have entered, for when
 * they come back from connecting GitHub. */
export function RepositoryField({ start, kept }: { start: ReturnType<typeof useStart>; kept: object }) {
  const { repository, address, list, checked, change, tidy, setBranch } = start
  const all = list.data?.repositories ?? []
  const accounts = list.data?.accounts ?? []
  const byAddress = new Map(all.map((one) => [one.address, one]))
  const count = all.filter(({ accounts }) => accounts.length > 0).length + accounts.reduce((sum, { more }) => sum + more, 0)
  // Whoever opens it again wants to see the others too.
  const found = byAddress.has(repository) ? all : matching(all, address === repository.trim() ? repository : address)
  const shown = found.slice(0, MOST_SHOWN).map((one) => one.address)
  const about = count
    ? `Choose one of your ${count.toLocaleString("en")} repositories, or paste any address.`
    : "Paste the address of any repository."
  const option: AutocompleteProps["renderOption"] = ({ option: { value } }) => {
    const one = byAddress.get(value)
    if (!one)
      return (
        <Text size="xs" c="dimmed">
          {value}
        </Text>
      )
    const more = [aboutListed({ ...one, private: false }, accounts), usedAt(one.usedAt)].filter(Boolean).join(" · ")
    return (
      <div style={{ minWidth: 0 }}>
        <Group gap="xs">
          <Text size="sm" style={{ overflowWrap: "anywhere" }}>
            {inLine(one.name)}
          </Text>
          {one.private && (
            <Badge size="xs" variant="default">
              Private
            </Badge>
          )}
        </Group>
        {more && (
          <Text size="xs" c="dimmed">
            {more}
          </Text>
        )}
      </div>
    )
  }
  return (
    <div>
      <Autocomplete
        label="Git repository (optional)"
        description={`${about} The agent starts with a copy of it, or with an empty folder if you leave this empty.`}
        placeholder="https://github.com/alex/shop"
        data={[...shown, ...(found.length > shown.length ? [{ value: OTHERS, disabled: true }] : [])]}
        // These are the ones that fit already, the best ones first.
        filter={({ options }) => options}
        renderOption={option}
        rightSection={list.isFetching ? <Loader size="xs" aria-label="Loading your repositories" /> : <Combobox.Chevron />}
        rightSectionPointerEvents="none"
        value={repository}
        onChange={change}
        onOptionSubmit={() => setBranch("")}
        onBlur={tidy}
        maxLength={1000}
        inputMode="url"
        autoCapitalize="none"
        autoComplete="off"
        spellCheck={false}
      />
      <Missing start={start} kept={kept} />
      {checked?.problem ? (
        <Alert color="yellow" mt="xs" role="status">
          This won't work: {inLine(checked.problem)}
        </Alert>
      ) : (
        checked?.hint && (
          <Text size="xs" c="dimmed" mt={6} role="status">
            {inLine(checked.hint)}
          </Text>
        )
      )}
    </div>
  )
}

/** Why repositories aren't in the list, and what helps. */
function Missing({ start: { list }, kept }: { start: ReturnType<typeof useStart>; kept: object }) {
  const notes = list.data ? notesOf(list.data) : list.isError ? [{ ...NO_ANSWER, title: "Your repositories couldn't be loaded" }] : []
  const helps = ({ helps, about }: Note) => {
    if (helps === "organization") return `${about}: ${ORGANIZATION}`
    if (helps === "connect")
      return (
        <Anchor component={Link} to="/git?from=session" state={kept} inherit>
          Connect it again
        </Anchor>
      )
    return (
      <>
        {about}.{" "}
        {about === NO_ANSWER.about && (
          <Anchor component="button" type="button" onClick={() => void list.refetch()} inherit>
            Try again
          </Anchor>
        )}
      </>
    )
  }
  // Whoever just connected one still has the list from before, until the new one is here.
  if (list.data?.accounts.length === 0 && list.isFetching) return null
  if (list.data?.accounts.length === 0)
    return notes.map(({ title }) => (
      <Anchor key={title} component={Link} to="/git?from=session" state={kept} fz="xs" display="block" mt={6}>
        {title}
      </Anchor>
    ))
  return notes.map((note) => (
    <Text key={note.title} size="xs" c="dimmed" mt={6} style={{ overflowWrap: "anywhere" }}>
      {note.title}. {helps(note)}
    </Text>
  ))
}

export function BranchField({ start }: { start: ReturnType<typeof useStart> }) {
  const { address, branch, branches, list, not, ready, setBranch, setLooks } = start
  const { usual = null, names = [] } = branches.data ?? {}
  const known = usual ?? list.data?.repositories.find((one) => one.address === address)?.branch
  const typed = branch.trim().toLowerCase()
  const all = [...(usual ? [usual] : []), ...names.filter((name) => name !== usual)]
  const found = !typed || names.includes(branch.trim()) ? all : all.filter((name) => name.toLowerCase().includes(typed))
  const shown = found.slice(0, MOST_SHOWN)
  return (
    <Autocomplete
      label={not ? "Branch" : "Branch (optional)"}
      placeholder={known ? `${known}, the usual one` : "The repository's usual one"}
      data={[...shown, ...(found.length > shown.length ? [{ value: OTHERS, disabled: true }] : [])]}
      filter={({ options }) => options}
      renderOption={({ option: { value } }) => (
        <Text size="sm" c={value === OTHERS ? "dimmed" : undefined} style={{ overflowWrap: "anywhere" }}>
          {inLine(value)}
          {value === usual && (
            <Text span size="xs" c="dimmed">
              {" "}
              The usual one
            </Text>
          )}
        </Text>
      )}
      description={branches.isError ? "GitHub isn't answering, so there is no list of branches. You can still type one." : undefined}
      error={not && `This is a ${not}. Enter its branch.`}
      rightSection={branches.isFetching || (!ready && !not) ? <Loader size="xs" aria-label="Loading its branches" /> : names.length > 0 && <Combobox.Chevron />}
      rightSectionPointerEvents="none"
      value={branch}
      onChange={setBranch}
      onFocus={() => setLooks(true)}
      maxLength={200}
      autoCapitalize="none"
      autoComplete="off"
      spellCheck={false}
    />
  )
}

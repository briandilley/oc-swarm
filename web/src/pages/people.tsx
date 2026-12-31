import { Anchor, Badge, Button, Divider, Group, Select, Switch, Table, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"
import { Link, useNavigate, useParams } from "react-router"

import { client, type Group as PeopleGroup, type Person, request, type SignInProvider, type Status, useApi, useChange } from "../api"
import {
  confirm,
  Empty,
  Facts,
  List,
  Loaded,
  NameForm,
  openForm,
  Page,
  reveal,
  Section,
  Setting,
  When,
} from "../parts"
import { SharesOf } from "./limits"
import { AllowUnencrypted } from "./unencrypted-phones"
import { UsageOfPerson } from "./usage"

function PersonStatus({ person }: { person: Person }) {
  if (person.active)
    return (
      <Badge variant="light" color="green">
        Can sign in
      </Badge>
    )
  return (
    <Badge variant="light" color="gray">
      {person.linkExpiresAt ? "Hasn't used their link yet" : "Needs a link"}
    </Badge>
  )
}

export function People({ status }: { status: Status }) {
  const people = useApi<Person[]>("/people")
  const groups = useApi<PeopleGroup[]>("/groups")
  const provider = useApi<{ provider: SignInProvider | null }>("/sign-in-provider")
  const navigate = useNavigate()
  const add = (title: string, label: string, button: string, path: string, body: (name: string) => object) =>
    openForm(
      title,
      <NameForm
        label={label}
        button={button}
        save={async (name) => {
          const { id } = await request<{ id: string }>("POST", path, body(name))
          modals.closeAll()
          navigate(`${path}/${id}`)
        }}
      />,
    )
  return (
    <Page
      title="People"
      action={
        <Group gap="xs">
          <Button component={Link} to="/people/bots" variant="default">
            All bots
          </Button>
          <Button component={Link} to="/people/usage" variant="default">
            What agents use
          </Button>
          <Button onClick={() => add("Add a person", "Username", "Add person", "/people", (username) => ({ username }))}>
            Add person
          </Button>
        </Group>
      }
    >
      <Loaded query={people}>
        {(everyone) => (
          <List head={["Username", "Status", "Role"]}>
            {everyone.map((person) => (
              <Table.Tr key={person.id}>
                <Table.Td>
                  <Anchor component={Link} to={`/people/${person.id}`}>
                    {person.username}
                  </Anchor>
                </Table.Td>
                <Table.Td>
                  <PersonStatus person={person} />
                </Table.Td>
                <Table.Td>{person.administrator && "Administrator"}</Table.Td>
              </Table.Tr>
            ))}
          </List>
        )}
      </Loaded>
      <Section
        title="Groups"
        about="Give a group access to a machine, and everyone in it can use it."
        action={
          <Button
            size="xs"
            variant="default"
            onClick={() => add("Add a group", "Name", "Add group", "/groups", (name) => ({ name }))}
          >
            Add group
          </Button>
        }
      >
        <Loaded query={groups}>
          {(all) =>
            all.length === 0 ? (
              <Empty>No groups yet.</Empty>
            ) : (
              <List head={["Group", "Members"]}>
                {all.map((group) => (
                  <Table.Tr key={group.id}>
                    <Table.Td>
                      <Anchor component={Link} to={`/groups/${group.id}`}>
                        {group.name}
                      </Anchor>
                    </Table.Td>
                    <Table.Td>{group.members.map((member) => member.username).join(", ") || "Nobody yet"}</Table.Td>
                  </Table.Tr>
                ))}
              </List>
            )
          }
        </Loaded>
      </Section>
      <Section
        title="Sign-in provider"
        about="Let people sign in with accounts that they already have elsewhere, such as at Authentik or Keycloak."
        action={
          <Button component={Link} to="/people/sign-in-provider" size="xs" variant="default">
            {provider.data?.provider ? "Settings" : "Connect one"}
          </Button>
        }
      >
        <Loaded query={provider}>
          {({ provider }) =>
            provider ? (
              <Text style={{ overflowWrap: "anywhere" }}>
                {provider.name}
                {provider.hasSecret ? " is connected." : " needs its client secret again."}
              </Text>
            ) : (
              <Empty>None yet.</Empty>
            )
          }
        </Loaded>
      </Section>
      {status.phones && <Phones />}
    </Page>
  )
}

function Phones() {
  const path = "/phones/notifications"
  const shown = useApi<{ on: boolean }>(path)
  const turn = useChange((on: boolean) => request("PATCH", path, { on }))
  return (
    <Section title="Phones" about="For everyone who uses the swarm from OpenCode Mobile.">
      <Loaded query={shown}>
        {({ on }) => (
          <Setting
            title="Send notifications"
            about="Phones then tell people when an agent asks something, is done or has worked for hours, also while the app is closed. They go through a service of the app's maker, because only that reaches a closed app. It can't read them. It sees which phone gets one, when, and this server's internet address. Android phones hear of all sessions of their person unless they limit it, so for them it sees roughly when someone works. Even if this is off, a phone that allows notifications tells that service that it exists, but not where the swarm is. An iPhone then offers to install a plugin, which people can ignore."
          >
            <Switch
              aria-label="Send notifications"
              checked={on}
              disabled={turn.isPending}
              onChange={(event) => turn.mutate(event.currentTarget.checked)}
            />
          </Setting>
        )}
      </Loaded>
      <AllowUnencrypted />
    </Section>
  )
}

export function PersonPage() {
  const person = useApi<Person>(`/people/${useParams().id}`)
  return <Loaded query={person}>{(person) => <PersonDetails person={person} />}</Loaded>
}

function PersonDetails({ person }: { person: Person }) {
  const path = `/people/${person.id}`
  const navigate = useNavigate()
  const groups = useApi<PeopleGroup[]>("/groups")
  const theirs = (groups.data ?? []).filter((group) => group.members.some((member) => member.id === person.id))
  const createLink = useChange(() => request<{ link: string }>("POST", `${path}/link`), {
    done: ({ link }) =>
      reveal({
        title: `Link for ${person.username}`,
        about: `Send this link to ${person.username} privately. Anyone who has it can sign in as them. It works once, for three days, and won't be shown again.`,
        items: [{ label: "Link", value: link }],
      }),
  })
  const cancelLink = useChange(() => request("DELETE", `${path}/link`))
  const setAdministrator = useChange((administrator: boolean) => request("PATCH", path, { administrator }))
  const setMayAddModels = useChange((mayAddModels: boolean) => request("PATCH", path, { mayAddModels }))
  const setMayHaveBots = useChange((mayHaveBots: boolean) => request("PATCH", path, { mayHaveBots }))
  const remove = useChange(() => request("DELETE", path), { done: () => navigate("/people") })

  let aboutLink
  if (person.linkExpiresAt)
    aboutLink = (
      <>
        A link is waiting to be used. It expires <When at={person.linkExpiresAt} />.
      </>
    )
  else if (person.active)
    aboutLink = "Create one if they forgot their password or lost their other ways to sign in. What they sign in with now works until they use the link, and then ends."
  else aboutLink = "They need a link to choose how they sign in."

  return (
    <Page title={person.username} up={[{ to: "/people", label: "People" }]}>
      <Facts
        facts={[
          ["Status", <PersonStatus person={person} />],
          ["Role", person.administrator ? "Administrator" : "User"],
          [
            "Groups",
            theirs.length === 0
              ? "None"
              : theirs.map((group, n) => (
                  <span key={group.id}>
                    {n > 0 && ", "}
                    <Anchor component={Link} to={`/groups/${group.id}`} size="sm">
                      {group.name}
                    </Anchor>
                  </span>
                )),
          ],
        ]}
      />
      <SharesOf id={person.id} />
      <UsageOfPerson id={person.id} />
      <Section title="Settings">
        <Setting title="Sign-in link" about={aboutLink}>
          <Group gap="xs">
            {person.linkExpiresAt && (
              <Button size="xs" variant="default" onClick={() => cancelLink.mutate()}>
                Cancel link
              </Button>
            )}
            <Button
              size="xs"
              variant={person.active || person.linkExpiresAt ? "default" : "filled"}
              loading={createLink.isPending}
              onClick={() => createLink.mutate()}
            >
              {person.linkExpiresAt ? "Replace link" : "Create a link"}
            </Button>
          </Group>
        </Setting>
        <Divider />
        <Setting
          title="Administrator role"
          about="Administrators manage people, hosts and machines, and can read the audit log. The role doesn't let them use a machine."
        >
          <Button
            size="xs"
            variant="default"
            onClick={() =>
              confirm({
                title: person.administrator
                  ? `Take the administrator role from ${person.username}?`
                  : `Make ${person.username} an administrator?`,
                text: person.administrator
                  ? "They keep their account and their access to machines."
                  : "They will be able to manage everyone, including you.",
                action: person.administrator ? "Take the role away" : "Make administrator",
                run: () => setAdministrator.mutate(!person.administrator),
              })
            }
          >
            {person.administrator ? "Take away" : "Make administrator"}
          </Button>
        </Setting>
        <Divider />
        <Setting
          title="Model servers"
          about={
            person.administrator
              ? "Administrators can always add model servers and share their models."
              : person.mayAddModels
                ? "They can add self-hosted model servers and choose who uses the models. That lets them point the swarm at addresses in your private network, and at the model servers that your hosts reach."
                : "They can't add self-hosted model servers."
          }
        >
          {!person.administrator && (
            <Button
              size="xs"
              variant="default"
              onClick={() =>
                person.mayAddModels
                  ? confirm({
                      title: `Stop ${person.username} from adding model servers?`,
                      text: "Those they added stay, with everyone's access. From then on, only administrators can change or remove them.",
                      action: "Stop",
                      run: () => setMayAddModels.mutate(false),
                    })
                  : confirm({
                      title: `Let ${person.username} add model servers?`,
                      text: "They will be able to point the swarm at addresses in your private network, and it sends requests there from the swarm server. They can also use the model servers that your hosts reach, as each host's page lists them. To share models, they also see everyone's username and the names of all groups.",
                      action: "Allow",
                      run: () => setMayAddModels.mutate(true),
                    })
              }
            >
              {person.mayAddModels ? "Stop" : "Allow"}
            </Button>
          )}
        </Setting>
        <Divider />
        <Setting
          title="Bots"
          about={
            person.mayHaveBots
              ? "They can have bots in Slack or Discord that work on their machines, and choose who gives them work."
              : "They can't have bots."
          }
        >
          <Button
            size="xs"
            variant="default"
            onClick={() =>
              person.mayHaveBots
                ? confirm({
                    title: `Take bots away from ${person.username}?`,
                    text: "Their bots stop working at once. They stay, with all their settings, and can work again if you give the permission back.",
                    action: "Take away",
                    run: () => setMayHaveBots.mutate(false),
                  })
                : confirm({
                    title: `Let ${person.username} have bots?`,
                    text: "People without an account here can then have agents work on this person's machines, if this person lets them. A bot only works where sandboxes use the proxy and don't run directly on the host. Its sandboxes count toward this person's limits. Each bot at work also takes about 1 GB of memory on the host.",
                    action: "Give",
                    run: () => setMayHaveBots.mutate(true),
                  })
            }
          >
            {person.mayHaveBots ? "Take away" : "Give"}
          </Button>
        </Setting>
        <Divider />
        <Setting title="Remove" about="This signs them out everywhere and removes their access and sandboxes.">
          <Button
            size="xs"
            color="red"
            variant="light"
            onClick={() =>
              confirm({
                title: `Remove ${person.username}?`,
                text: "This also deletes their sandboxes and all files in them, and can't be undone. If you invite them again, they start from nothing. Model servers that they added stay, and you can remove them under Shared models. Their bots stay too, but can't work any more.",
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
    </Page>
  )
}

export function GroupPage() {
  const group = useApi<PeopleGroup>(`/groups/${useParams().id}`)
  return <Loaded query={group}>{(group) => <GroupDetails group={group} />}</Loaded>
}

function GroupDetails({ group }: { group: PeopleGroup }) {
  const path = `/groups/${group.id}`
  const navigate = useNavigate()
  const people = useApi<Person[]>("/people")
  const [chosen, setChosen] = useState<string | null>(null)
  const add = useChange((id: string) => request("PUT", `${path}/members/${id}`), { done: () => setChosen(null) })
  const take = useChange((id: string) => request("DELETE", `${path}/members/${id}`))
  const remove = useChange(() => request("DELETE", path), { done: () => navigate("/people") })
  const others = (people.data ?? [])
    .filter((person) => !group.members.some((member) => member.id === person.id))
    .map((person) => ({ value: person.id, label: person.username }))
  return (
    <Page title={group.name} up={[{ to: "/people", label: "People" }]}>
      <Section title="Members">
        {group.members.length === 0 ? (
          <Empty>Nobody yet.</Empty>
        ) : (
          <List head={["Username", ""]}>
            {group.members.map((member) => (
              <Table.Tr key={member.id}>
                <Table.Td>{member.username}</Table.Td>
                <Table.Td ta="right">
                  <Button
                    size="xs"
                    variant="default"
                    aria-label={`Remove ${member.username}`}
                    onClick={() => take.mutate(member.id)}
                  >
                    Remove
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </List>
        )}
        <Group align="end" mt="md">
          <Select
            label="Person"
            placeholder="Choose who to add"
            data={others}
            value={chosen}
            onChange={setChosen}
            searchable
            nothingFoundMessage="Nobody else to add"
            style={{ flex: 1 }}
          />
          <Button disabled={!chosen} loading={add.isPending} onClick={() => chosen && add.mutate(chosen)}>
            Add to group
          </Button>
        </Group>
      </Section>
      <Section title="Settings">
        <Setting title="Name" about={group.name}>
          <Button
            size="xs"
            variant="default"
            onClick={() =>
              openForm(
                "Rename group",
                <NameForm
                  label="Name"
                  button="Rename"
                  initial={group.name}
                  save={async (name) => {
                    await request("PATCH", path, { name })
                    modals.closeAll()
                    await client.invalidateQueries()
                  }}
                />,
              )
            }
          >
            Rename
          </Button>
        </Setting>
        <Divider />
        <Setting title="Remove" about="Members lose any access they only have through this group.">
          <Button
            size="xs"
            color="red"
            variant="light"
            onClick={() =>
              confirm({
                title: `Remove ${group.name}?`,
                text: "Members lose any access they only have through this group.",
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
    </Page>
  )
}

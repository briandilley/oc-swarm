import { Anchor, List, Stack, Text } from "@mantine/core"
import type { ReactNode } from "react"

import { DISCONNECT } from "../../../plugin/src/chatgpt"
import { Page, Section } from "../parts"

/**
 * What happens with people's data when they sign in to ChatGPT. OpenAI's terms ask for this, before
 * anyone does. It also opens without signing in here. Every sentence has to be true for the code,
 * so change both together. See ADR 0033.
 */
export function ChatgptPrivacy() {
  return (
    <Page
      title="Your data when you use ChatGPT here"
      about="You can let your agents use your own ChatGPT plan. This says what happens with your data then."
    >
      <Part title="Who is responsible">
        <Text size="sm">
          This server belongs to whoever set it up. They and its administrators are responsible for it, not the authors of
          OpenCode Swarm, who get no data from it, and not OpenAI. If you have a question or want something deleted, ask the
          administrator who invited you.
        </Text>
      </Part>
      <Part title="What is kept, and where">
        <Items
          items={[
            "On the computer where your agents run with it, in a container that is only yours: your login for ChatGPT. It is two secret codes from OpenAI, never your password. Next to it are an ID that OpenAI gave this app for you, a code that recognizes your account without naming it, and a random number that tells OpenAI which container this is.",
            "On this server: the name that you give the account, the computers where you signed in to it, and for each of them its models, and whether it works or has reached a limit. Never your login.",
            "In both places: the conversations with your agents, and how many tokens they used.",
            "OpenAI also sends your email address, and maybe your name. You see the address once, shortened like r…@example.com. Neither is kept.",
          ]}
        />
      </Part>
      <Part title="Who could see it">
        <Items
          items={[
            "Other people here see none of it. On their pages, administrators see how many tokens you used each day with ChatGPT and with which model, but not your account, your login or your conversations.",
            "Whoever has full control of the computer with your container could read your login and the conversations there.",
            "Whoever runs this server could read the names of your accounts and your conversations in its database. When you sign in, the link and OpenAI's answer pass through this server. They are of no use to it, unless someone changed the server to get your login. So only sign in if you trust whoever runs it.",
            "If you sign in to the same account on another of your computers, or put two entries together, your containers check whether it really is the same one. For that, the code that recognizes your account and the random number of one container pass through this server to the other. Neither this server nor the other container keeps them. Nobody can sign in with them, and they contain neither your name nor your email address.",
          ]}
        />
      </Part>
      <Part title="What goes to OpenAI">
        <Items
          items={[
            "Your prompts, and everything that your agents read for their work, such as files, code and the output of commands.",
            "What your agents are told about where they work, such as the name of the machine and what its sandbox has. The administrators of this swarm wrote it.",
            "The name OpenCode Swarm, the random number of your container, and the internet address of its computer.",
            "Each request asks OpenAI not to store the answer. What else OpenAI does with your data is between you and OpenAI.",
          ]}
        />
        <Text size="sm">
          See{" "}
          <Anchor href="https://openai.com/policies/privacy-policy" target="_blank" rel="noreferrer" inherit>
            OpenAI's privacy policy
          </Anchor>
          .
        </Text>
      </Part>
      <Part title="What is never in the logs">
        <Text size="sm">
          Your login, the link to sign in, OpenAI's answer to it, and your email address. Logs can say that signing in or a
          request failed, and why.
        </Text>
      </Part>
      <Part title="How to sign out, and how long things stay">
        <Items
          items={[
            "Sign out under AI connections at any time, on one computer or on all of them. Your agents there then stop using the account, and your login there is ended at OpenAI and deleted. After the last one, this server forgets the account's name. If a computer is offline, that happens once it is back.",
            "The same happens when you can't use any machine on that computer any more.",
            "If OpenAI doesn't confirm the end, your login is deleted anyway. This server then keeps the account's name to remind you, until you say that you ended the login in ChatGPT.",
            "If an administrator removes you or that computer from here, your login is deleted with your container, once its computer is connected. But nobody ends it at OpenAI. Do that in ChatGPT.",
            "A login that nobody uses ends at OpenAI after 30 days.",
            "Conversations stay until you delete them. The numbers of tokens stay until an administrator removes you. Backups can have copies for longer.",
            "Signing out doesn't delete anything that OpenAI already has.",
          ]}
        />
        <Text size="sm">To end a login yourself: {DISCONNECT}</Text>
      </Part>
    </Page>
  )
}

const Part = ({ title, children }: { title: string; children: ReactNode }) => (
  <Section title={title}>
    <Stack gap="xs">{children}</Stack>
  </Section>
)

const Items = ({ items }: { items: string[] }) => (
  <List size="sm" spacing="xs">
    {items.map((item) => (
      <List.Item key={item}>{item}</List.Item>
    ))}
  </List>
)

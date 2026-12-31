import {
  Alert,
  Anchor,
  AppShell,
  Box,
  Burger,
  Button,
  Center,
  Group,
  Loader,
  Menu,
  NavLink,
  Stack,
  Text,
  UnstyledButton,
} from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"
import {
  IconChartBar,
  IconChevronDown,
  IconCpu,
  IconDevices,
  IconFingerprint,
  IconGitBranch,
  IconHistory,
  IconKey,
  IconLogout,
  IconMessages,
  IconPlugConnected,
  IconRobot,
  IconServer,
  IconStack2,
  IconUsers,
} from "@tabler/icons-react"
import type { ReactNode } from "react"
import { Link, Navigate, Route, Routes, useLocation, useNavigate } from "react-router"

import { PRIVACY } from "../../plugin/src/chatgpt"
import { client, request, type Status, useApi, useChange } from "./api"
import { confirm, NotFound, Trouble, When } from "./parts"
import { useWantedPage } from "./provider"
import { MachineTextPage, SwarmTextPage } from "./pages/agent-text"
import { AiConnections } from "./pages/ai"
import { AuditLog } from "./pages/audit"
import { AllBots } from "./pages/all-bots"
import { BotApp } from "./pages/bot-github"
import { BotPage, Bots } from "./pages/bots"
import { ChatgptSignInPage, NewChatgptSignIn } from "./pages/chatgpt"
import { ClaudeSignInPage, NewClaudeSignIn } from "./pages/claude"
import { ConnectDevice } from "./pages/device"
import { FilesPage } from "./pages/files"
import { GitConnections } from "./pages/git"
import { HostPage, Hosts, MachineSettingsPage } from "./pages/hosts"
import { LoginPage } from "./pages/logins"
import { MachinePage, Machines } from "./pages/machines"
import { ModelServerPage, ModelServers, SharedModelPage } from "./pages/models"
import { NewSessions } from "./pages/new-sessions"
import { GroupPage, People, PersonPage } from "./pages/people"
import { AgentPlanPage, AgentPlans } from "./pages/plans"
import { AddPhone, PhoneLink } from "./pages/phones"
import { Programs } from "./pages/programs"
import { SignInProviderPage } from "./pages/provider"
import { ChatgptPrivacy } from "./pages/privacy"
import { SandboxPage } from "./pages/sandbox"
import { SetUpMachines } from "./pages/setup"
import { NewSession, SessionPage, Sessions } from "./pages/sessions"
import { AccountForLink, NotSetUp, SetUp, SignInPage, SignIns } from "./pages/sign-in"
import { SharedTools } from "./pages/shared"
import { SharedPreviewPage } from "./pages/shared-previews"
import { TerminalsPage } from "./pages/terminals"
import { Usage, UsageOfEveryone } from "./pages/usage"
import { WaysToSignIn } from "./pages/ways"

export function App() {
  const status = useApi<Status>("/status", 60)
  const { pathname } = useLocation()

  // For whoever has the link, also without an account here.
  if (pathname.startsWith("/bot-app/"))
    return (
      <Routes>
        <Route path="/bot-app/:link" element={<BotApp status={status.data} />} />
        <Route path="*" element={<NotFound />} />
      </Routes>
    )
  if (pathname.startsWith("/setup/")) return <SetUp status={status.data} />
  if (status.isPending)
    return (
      <Center h="100vh">
        <Loader aria-label="Loading" />
      </Center>
    )
  if (!status.data) return <Trouble error={status.error} retry={() => status.refetch()} />
  // People read this before they sign in anywhere.
  if (!status.data.user && pathname === PRIVACY)
    return (
      <Box p="lg">
        <ChatgptPrivacy />
      </Box>
    )
  if (!status.data.setUp) return <NotSetUp />
  // The way back from the sign-in provider, for whoever left with a sign-in link.
  if (pathname === "/setup") return <AccountForLink provider={status.data.signInProvider?.name} />
  if (status.data.phones && pathname.startsWith("/auth/connect/")) return <PhoneLink />
  if (!status.data.user) return <SignInPage status={status.data} />

  const { user, closed, backupMadeAt, version } = status.data
  return (
    <Shell user={user} version={version}>
      {closed && <Closed backupMadeAt={backupMadeAt} />}
      <Routes>
        <Route path="/" element={<Machines administrator={user.administrator} />} />
        <Route path="/set-up" element={<SetUpMachines />} />
        <Route path="/machines/:id" element={<MachinePage />} />
        <Route path="/sandboxes/:id" element={<SandboxPage />} />
        <Route path="/sandboxes/:id/files" element={<FilesPage />} />
        <Route path="/sandboxes/:id/terminals" element={<TerminalsPage />} />
        <Route path="/sandboxes/:id/logins/:tool" element={<LoginPage />} />
        <Route path="/sessions" element={<Sessions />} />
        <Route path="/sessions/new" element={<NewSession />} />
        <Route path="/sessions/:id" element={<SessionPage />} />
        <Route path="/new-sessions" element={<NewSessions />} />
        <Route path="/plans" element={<AgentPlans />} />
        <Route path="/plans/:id" element={<AgentPlanPage />} />
        <Route path="/usage" element={<Usage />} />
        <Route path="/ai" element={<AiConnections />} />
        <Route path="/ai/claude" element={<NewClaudeSignIn />} />
        <Route path="/ai/claude/:id" element={<ClaudeSignInPage />} />
        <Route path="/ai/chatgpt" element={<NewChatgptSignIn />} />
        <Route path="/ai/chatgpt/:id" element={<ChatgptSignInPage />} />
        <Route path="/bots" element={<Bots />} />
        <Route path="/bots/:id" element={<BotPage />} />
        <Route path="/bots/:bot/claude" element={<NewClaudeSignIn />} />
        <Route path="/bots/:bot/claude/:id" element={<ClaudeSignInPage />} />
        <Route path="/bots/:bot/chatgpt" element={<NewChatgptSignIn />} />
        <Route path="/bots/:bot/chatgpt/:id" element={<ChatgptSignInPage />} />
        <Route path="/git" element={<GitConnections />} />
        <Route path="/shared-previews/:link" element={<SharedPreviewPage />} />
        <Route path="/shared-tools" element={<SharedTools />} />
        <Route path="/phones/add" element={<AddPhone status={status.data} />} />
        <Route path="/ways-to-sign-in" element={<WaysToSignIn username={user.username} status={status.data} />} />
        <Route path="/sign-ins" element={<SignIns status={status.data} />} />
        <Route path="/device" element={<ConnectDevice />} />
        {user.mayAddModels && (
          <>
            <Route path="/shared-models" element={<ModelServers administrator={user.administrator} />} />
            <Route path="/shared-models/:id" element={<ModelServerPage />} />
            <Route path="/shared-models/:server/models/:id" element={<SharedModelPage />} />
          </>
        )}
        {user.administrator && (
          <>
            <Route path="/hosts" element={<Hosts />} />
            <Route path="/hosts/opencode" element={<Programs />} />
            <Route path="/hosts/agent-text" element={<SwarmTextPage />} />
            <Route path="/hosts/:id" element={<HostPage />} />
            <Route path="/hosts/:host/machines/:id" element={<MachineSettingsPage />} />
            <Route path="/hosts/:host/machines/:id/agent-text" element={<MachineTextPage />} />
            <Route path="/people" element={<People status={status.data} />} />
            <Route path="/people/usage" element={<UsageOfEveryone />} />
            <Route path="/people/bots" element={<AllBots />} />
            <Route path="/people/sign-in-provider" element={<SignInProviderPage />} />
            <Route path="/people/:id" element={<PersonPage />} />
            <Route path="/groups/:id" element={<GroupPage />} />
            <Route path="/audit" element={<AuditLog />} />
          </>
        )}
        <Route path={PRIVACY} element={<ChatgptPrivacy />} />
        <Route path="/sign-in" element={<Navigate to="/" replace />} />
        <Route path="*" element={<NotFound />} />
      </Routes>
    </Shell>
  )
}

const LINKS = [
  { to: "/", label: "Machines", icon: IconStack2 },
  { to: "/sessions", label: "Sessions", icon: IconMessages },
  { to: "/bots", label: "Bots", icon: IconRobot, bots: true },
  { to: "/usage", label: "Usage", icon: IconChartBar },
  { to: "/hosts", label: "Hosts", icon: IconServer, administrator: true },
  { to: "/shared-models", label: "Shared models", icon: IconCpu, addsModels: true },
  { to: "/people", label: "People", icon: IconUsers, administrator: true },
  { to: "/audit", label: "Audit log", icon: IconHistory, administrator: true },
]

/** Until an administrator has looked through what a restored backup brought back. */
function Closed({ backupMadeAt }: { backupMadeAt: string | null }) {
  const open = useChange(() => request("POST", "/open"))
  return (
    <Alert role="region" color="yellow" title="This server is closed" mb="lg" maw={960}>
      <Stack gap="xs" align="flex-start">
        <Text size="sm">
          It was restored from a backup
          {backupMadeAt && (
            <>
              {" "}
              of <When at={backupMadeAt} />
            </>
          )}
          . Only administrators can sign in, and no work runs until you open it.
        </Text>
        <Text size="sm">
          What was removed or changed since the backup is back, such as people, access, old passwords and passkeys,
          unlinked accounts at the sign-in provider, and disconnected AI keys. First look through <Anchor component={Link} to="/people" size="sm">People</Anchor>, and remove whoever
          shouldn't be there or be an administrator any more.
        </Text>
        <Text size="sm">
          Did someone change their password, remove a passkey or unlink an account since the backup? Give them a new
          sign-in link there before you open the server. The old ones work until they use it.
        </Text>
        <Text size="sm">
          A machine may have the normal network again although it was taken away since. Look under{" "}
          <Anchor component={Link} to="/hosts" size="sm">Hosts</Anchor> how the sandboxes of each machine connect. Agents may
          also install system packages again in containers where that was turned off, or be allowed to work without asking
          where you had turned that off. Access
          to models and removed model servers are back too, under{" "}
          <Anchor component={Link} to="/shared-models" size="sm">Shared models</Anchor>.
        </Text>
        <Text size="sm">
          Hosts that joined after the backup are refused until they join again as new hosts. Add them under{" "}
          <Anchor component={Link} to="/hosts" size="sm">Hosts</Anchor>.
        </Text>
        <Button
          size="xs"
          loading={open.isPending}
          onClick={() =>
            confirm({
              title: "Open the server?",
              text: "Everyone can sign in again, and hosts delete what was removed here. After that, don't restore another backup, because it could miss something. Nothing that was stopped starts by itself.",
              action: "Open the server",
              run: open.mutate,
            })
          }
        >
          Open the server
        </Button>
      </Stack>
    </Alert>
  )
}

function Shell({ user, version, children }: { user: NonNullable<Status["user"]>; version?: string; children: ReactNode }) {
  const [open, menu] = useDisclosure()
  const { pathname } = useLocation()
  const navigate = useNavigate()
  useWantedPage()
  const signOut = useChange(() => request("POST", "/sign-out"), {
    done: () => {
      client.clear()
      navigate("/")
    },
  })
  const isHere = (to: string) =>
    to === "/"
      ? pathname === "/" || pathname === "/set-up" || pathname.startsWith("/machines/") || pathname.startsWith("/sandboxes/")
      : pathname.startsWith(to) ||
        (to === "/sessions" && pathname.startsWith("/plans")) ||
        (to === "/people" && pathname.startsWith("/groups/"))

  return (
    <AppShell
      header={{ height: 56 }}
      navbar={{ width: 220, breakpoint: "sm", collapsed: { mobile: !open } }}
      padding={{ base: "md", sm: "xl" }}
    >
      <AppShell.Header px="md">
        <Group h="100%" justify="space-between" wrap="nowrap">
          <Group gap="sm" wrap="nowrap">
            <Burger opened={open} onClick={menu.toggle} hiddenFrom="sm" size="sm" aria-label="Menu" />
            <Anchor component={Link} to="/" fw={600} c="inherit" underline="never">
              OpenCode Swarm
            </Anchor>
          </Group>
          <Menu position="bottom-end" width={240}>
            <Menu.Target>
              <UnstyledButton aria-label={`Account: ${user.username}`}>
                <Group gap={6} wrap="nowrap">
                  <Text size="sm">{user.username}</Text>
                  <IconChevronDown size={14} />
                </Group>
              </UnstyledButton>
            </Menu.Target>
            <Menu.Dropdown>
              <Menu.Item component={Link} to="/ai" leftSection={<IconKey size={16} />}>
                AI connections
              </Menu.Item>
              <Menu.Item component={Link} to="/git" leftSection={<IconGitBranch size={16} />}>
                Git connections
              </Menu.Item>
              <Menu.Item component={Link} to="/shared-tools" leftSection={<IconPlugConnected size={16} />}>
                Tools you share
              </Menu.Item>
              <Menu.Item component={Link} to="/new-sessions" leftSection={<IconMessages size={16} />}>
                How your sessions work
              </Menu.Item>
              <Menu.Item component={Link} to="/ways-to-sign-in" leftSection={<IconFingerprint size={16} />}>
                How you sign in
              </Menu.Item>
              <Menu.Item component={Link} to="/sign-ins" leftSection={<IconDevices size={16} />}>
                Where you're signed in
              </Menu.Item>
              <Menu.Item leftSection={<IconLogout size={16} />} onClick={() => signOut.mutate()}>
                Sign out
              </Menu.Item>
              {version && (
                <>
                  <Menu.Divider />
                  <Menu.Label style={{ overflowWrap: "anywhere" }}>OpenCode Swarm {version}</Menu.Label>
                </>
              )}
            </Menu.Dropdown>
          </Menu>
        </Group>
      </AppShell.Header>
      <AppShell.Navbar p="sm">
        {LINKS.filter(
          (link) => (!link.administrator || user.administrator) && (!link.addsModels || user.mayAddModels) && (!link.bots || user.bots),
        ).map(({ to, label, icon: Icon }) => (
          <NavLink
            key={to}
            component={Link}
            to={to}
            label={label}
            leftSection={<Icon size={18} stroke={1.6} />}
            active={isHere(to)}
            aria-current={isHere(to) ? "page" : undefined}
            onClick={menu.close}
            style={{ borderRadius: "var(--mantine-radius-md)" }}
          />
        ))}
      </AppShell.Navbar>
      <AppShell.Main>{children}</AppShell.Main>
    </AppShell>
  )
}

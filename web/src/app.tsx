import { Anchor, AppShell, Box, Burger, Center, Group, Loader, Menu, NavLink, Text, UnstyledButton } from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"
import {
  IconChartBar,
  IconChevronDown,
  IconDevices,
  IconGitBranch,
  IconHistory,
  IconKey,
  IconLogout,
  IconMessages,
  IconPlugConnected,
  IconServer,
  IconStack2,
  IconUsers,
} from "@tabler/icons-react"
import type { ReactNode } from "react"
import { Link, Navigate, Route, Routes, useLocation, useNavigate } from "react-router"

import { PRIVACY } from "../../plugin/src/chatgpt"
import { client, request, type Status, useApi, useChange } from "./api"
import { NotFound, Trouble } from "./parts"
import { AiConnections } from "./pages/ai"
import { AuditLog } from "./pages/audit"
import { ConnectDevice } from "./pages/device"
import { FilesPage } from "./pages/files"
import { GitConnections } from "./pages/git"
import { HostPage, Hosts, MachineSettingsPage } from "./pages/hosts"
import { MachinePage, Machines } from "./pages/machines"
import { GroupPage, People, PersonPage } from "./pages/people"
import { ChatgptPrivacy } from "./pages/privacy"
import { SandboxPage } from "./pages/sandbox"
import { NewSession, SessionPage, Sessions } from "./pages/sessions"
import { NotSetUp, SetUp, SignInPage, SignIns } from "./pages/sign-in"
import { SharedTools } from "./pages/shared"
import { TerminalsPage } from "./pages/terminals"
import { Usage, UsageOfEveryone } from "./pages/usage"

export function App() {
  const status = useApi<Status>("/status", 60)
  const { pathname } = useLocation()

  if (pathname.startsWith("/setup/")) return <SetUp />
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
  if (!status.data.user) return <SignInPage />

  const { user } = status.data
  return (
    <Shell user={user}>
      <Routes>
        <Route path="/" element={<Machines administrator={user.administrator} />} />
        <Route path="/machines/:id" element={<MachinePage />} />
        <Route path="/sandboxes/:id" element={<SandboxPage />} />
        <Route path="/sandboxes/:id/files" element={<FilesPage />} />
        <Route path="/sandboxes/:id/terminals" element={<TerminalsPage />} />
        <Route path="/sessions" element={<Sessions />} />
        <Route path="/sessions/new" element={<NewSession />} />
        <Route path="/sessions/:id" element={<SessionPage />} />
        <Route path="/usage" element={<Usage />} />
        <Route path="/ai" element={<AiConnections />} />
        <Route path="/git" element={<GitConnections />} />
        <Route path="/shared-tools" element={<SharedTools />} />
        <Route path="/sign-ins" element={<SignIns />} />
        <Route path="/device" element={<ConnectDevice />} />
        {user.administrator && (
          <>
            <Route path="/hosts" element={<Hosts />} />
            <Route path="/hosts/:id" element={<HostPage />} />
            <Route path="/hosts/:host/machines/:id" element={<MachineSettingsPage />} />
            <Route path="/people" element={<People />} />
            <Route path="/people/usage" element={<UsageOfEveryone />} />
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
  { to: "/usage", label: "Usage", icon: IconChartBar },
  { to: "/hosts", label: "Hosts", icon: IconServer, administrator: true },
  { to: "/people", label: "People", icon: IconUsers, administrator: true },
  { to: "/audit", label: "Audit log", icon: IconHistory, administrator: true },
]

function Shell({ user, children }: { user: NonNullable<Status["user"]>; children: ReactNode }) {
  const [open, menu] = useDisclosure()
  const { pathname } = useLocation()
  const navigate = useNavigate()
  const signOut = useChange(() => request("POST", "/sign-out"), {
    done: () => {
      client.clear()
      navigate("/")
    },
  })
  const isHere = (to: string) =>
    to === "/"
      ? pathname === "/" || pathname.startsWith("/machines/") || pathname.startsWith("/sandboxes/")
      : pathname.startsWith(to) || (to === "/people" && pathname.startsWith("/groups/"))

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
          <Menu position="bottom-end" width={200}>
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
              <Menu.Item component={Link} to="/sign-ins" leftSection={<IconDevices size={16} />}>
                Where you're signed in
              </Menu.Item>
              <Menu.Item leftSection={<IconLogout size={16} />} onClick={() => signOut.mutate()}>
                Sign out
              </Menu.Item>
            </Menu.Dropdown>
          </Menu>
        </Group>
      </AppShell.Header>
      <AppShell.Navbar p="sm">
        {LINKS.filter((link) => !link.administrator || user.administrator).map(({ to, label, icon: Icon }) => (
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

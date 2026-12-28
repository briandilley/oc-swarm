import { Alert, Button, Code, Group, List, SegmentedControl, Stack, Text } from "@mantine/core"
import { useState } from "react"

import type { PhoneCertificate } from "../api"
import { Section } from "../parts"
import { QrCode } from "./qr-code"

/** What someone does once on each phone, if the swarm has no domain. The page that the phone gets has the same steps. */
export function TrustCertificate({ certificate, touch }: { certificate: PhoneCertificate; touch: boolean }) {
  const [system, setSystem] = useState(/Android/.test(navigator.userAgent) ? "Android" : "iPhone")
  const name = <strong>{certificate.name}</strong>
  return (
    <Section
      title="1. Have the phone trust the swarm"
      about="Once for each phone, because this swarm has no domain. If you did this on the phone already, go on with step 2."
    >
      <Stack>
        <SegmentedControl
          aria-label="Which phone"
          data={["iPhone", "Android"]}
          value={system}
          onChange={setSystem}
          style={{ alignSelf: "flex-start" }}
        />
        <Group align="flex-start" gap="xl">
          {!touch && <QrCode text={certificate.page} label="QR code for the certificate" size={180} />}
          <List type="ordered" size="sm" spacing="sm" style={{ flex: "1 1 16rem" }}>
            <List.Item>
              <strong>Get the certificate.</strong>{" "}
              {touch ? (
                <>Open this page on the phone, and tap "Get the certificate" there:</>
              ) : (
                <>Scan this with the phone's camera, not with the app, and tap "Get the certificate". Or open this address on the phone:</>
              )}
              {touch ? (
                <Button component="a" href={certificate.page} target="_blank" size="xs" mt="xs" display="block" w="fit-content">
                  Open the page with the certificate
                </Button>
              ) : (
                <Code block mt="xs">
                  {certificate.page}
                </Code>
              )}
            </List.Item>
            {system === "iPhone" ? (
              <>
                <List.Item>
                  <strong>Install it.</strong> Open Settings on the phone, tap "Profile Downloaded" near the top, and then
                  "Install".
                </List.Item>
                <List.Item>
                  <strong>Turn it on. Installing alone isn't enough.</strong> In Settings, go to General, About, and at the
                  very bottom "Certificate Trust Settings". Turn on the switch next to {name}.
                </List.Item>
              </>
            ) : (
              <List.Item>
                <strong>Install it.</strong> Open Settings on the phone, search for "CA certificate", and choose "Install
                anyway" and the file opencode-swarm.crt. Android then warns that someone may watch your network. This
                certificate can't be used for that.
              </List.Item>
            )}
          </List>
        </Group>
        <details>
          <Text component="summary" size="sm" style={{ cursor: "pointer" }}>
            What this certificate can do, and how to remove it
          </Text>
          <Stack gap="xs" mt="xs">
            <Text size="sm">
              It only vouches for the addresses of this swarm. The server deleted the key that made it, so nobody can make
              another one with it, not even the server. It works for ten years, or until the swarm's address changes.
            </Text>
            <Text size="sm">
              {system === "iPhone"
                ? "To remove it, go to Settings, General, VPN & Device Management, choose it, and tap Remove Profile."
                : 'To remove it, search for "User credentials" or "Trusted credentials" in Settings, and choose it there.'}{" "}
              The app then can't reach the swarm any more.
            </Text>
            <Text size="sm">
              To be sure that nobody in your network swapped it, compare its SHA-256 fingerprint before you install it.{" "}
              {system === "iPhone" && 'An iPhone shows it under "More Details". '}It has to be:
            </Text>
            <Code block style={{ whiteSpace: "pre-wrap" }}>
              {certificate.fingerprint}
            </Code>
          </Stack>
        </details>
      </Stack>
    </Section>
  )
}

/** While a code waits. The app only says that the certificate isn't trusted, and not what is missing. */
export const NotTrusted = ({ certificate }: { certificate: PhoneCertificate }) => (
  <Alert color="yellow" title="A phone broke off the connection" role="status">
    If that was yours, it probably doesn't trust the swarm yet. On an iPhone, installing the certificate isn't enough: go to
    Settings, General, About, Certificate Trust Settings, and turn on <strong>{certificate.name}</strong>. Then scan the code
    again. It still works.
  </Alert>
)

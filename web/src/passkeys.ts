import { request } from "./api"

type Encoded = string
type Descriptor = { type: "public-key"; id: Encoded }
/** What the server asks a browser, with its bytes as text. */
type Creation = Omit<PublicKeyCredentialCreationOptions, "challenge" | "user" | "excludeCredentials"> & {
  challenge: Encoded
  user: { id: Encoded; name: string; displayName: string }
  excludeCredentials?: Descriptor[]
}
type Question = Omit<PublicKeyCredentialRequestOptions, "challenge" | "allowCredentials"> & {
  challenge: Encoded
  allowCredentials: Descriptor[]
}

// Browsers can convert these themselves, but some password managers that take their place can't.
const bytes = (text: Encoded) =>
  Uint8Array.from(atob(text.replaceAll("-", "+").replaceAll("_", "/")), (letter) => letter.charCodeAt(0))
const text = (buffer: ArrayBuffer): Encoded =>
  btoa(Array.from(new Uint8Array(buffer), (byte) => String.fromCharCode(byte)).join(""))
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replaceAll("=", "")
const known = (all: Descriptor[]) => all.map(({ type, id }) => ({ type, id: bytes(id) }))

/** Whether this browser can use passkeys here, if the server's work at that address. */
export const canUsePasskeys = (at: string | null) => at === location.origin && "PublicKeyCredential" in window

/** Makes a passkey, after the server asked for it at `path`. */
export async function create(path: string, body?: unknown) {
  const options = await request<Creation>("POST", `${path}/start`, body ?? null)
  const made = await ask(() =>
    navigator.credentials.create({
      publicKey: {
        ...options,
        challenge: bytes(options.challenge),
        user: { ...options.user, id: bytes(options.user.id) },
        excludeCredentials: known(options.excludeCredentials ?? []),
      },
    }),
  )
  const response = made.response as AuthenticatorAttestationResponse
  return {
    ...identity(made),
    response: { attestationObject: text(response.attestationObject), clientDataJSON: text(response.clientDataJSON) },
  }
}

/** Proves with a passkey who someone is, and sends that to `path`. */
export async function prove(path: string) {
  const options = await request<Question>("POST", `${path}/start`, null)
  const found = await ask(() =>
    navigator.credentials.get({
      publicKey: {
        ...options,
        challenge: bytes(options.challenge),
        allowCredentials: known(options.allowCredentials),
      },
    }),
  )
  const response = found.response as AuthenticatorAssertionResponse
  await request("POST", path, {
    ...identity(found),
    response: {
      authenticatorData: text(response.authenticatorData),
      clientDataJSON: text(response.clientDataJSON),
      signature: text(response.signature),
      userHandle: response.userHandle && text(response.userHandle),
    },
  })
}

const identity = ({ id, rawId, type }: PublicKeyCredential) => ({ id, rawId: text(rawId), type })

async function ask(question: () => Promise<Credential | null>) {
  try {
    const answer = await question()
    if (answer) return answer as PublicKeyCredential
  } catch (error) {
    if (error instanceof DOMException && error.name === "InvalidStateError")
      throw new Error("You already have a passkey there. Use another device or password manager.")
    // Browsers don't say whether someone canceled or has none, so that pages can't find out.
    if (!(error instanceof DOMException && error.name === "NotAllowedError")) throw error
  }
  throw new Error("Your browser didn't use a passkey. Try again, or choose another way.")
}

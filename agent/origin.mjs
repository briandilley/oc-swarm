// Where a package was built. npm's signature only says that someone published it, which doesn't help
// if that was someone else in OpenCode's name. OpenCode's packages also come with a statement that
// GitHub signs for the workflow that built them.
//
// The code that checks it is part of npm, and so are the public keys. So this needs no network, and
// works for as long as the keys stay the same. After that, the swarm needs an update.

import { createRequire } from "node:module"
import { dirname, join } from "node:path"

const PROVENANCE = "https://slsa.dev/provenance/v1"
const GITHUB = "https://token.actions.githubusercontent.com"

const npm = createRequire(join(dirname(process.execPath), "../lib/node_modules/npm/package.json"))
const { bundleFromJSON } = npm("@sigstore/bundle")
const { TrustedRoot } = npm("@sigstore/protobuf-specs")
const { toSignedEntity, toTrustMaterial, Verifier } = npm("@sigstore/verify")
const [{ targets }] = Object.values(npm("@sigstore/tuf/seeds.json"))
const decode = (text) => JSON.parse(Buffer.from(text, "base64").toString("utf8"))
const verifier = new Verifier(toTrustMaterial(TrustedRoot.fromJSON(decode(targets["trusted_root.json"]))))

/**
 * Returns the address of the workflow that built exactly this package, such as
 * `https://github.com/<owner>/<repository>/.github/workflows/<file>@<branch or tag>`.
 * `statements` is what the registry has about it. Fails if they don't prove anything.
 */
export function originOf({ name, number, integrity }, statements) {
  const found = statements.attestations.filter(({ predicateType }) => predicateType === PROVENANCE)
  if (found.length !== 1) throw new Error(`${name} ${number} doesn't say once where it was built`)
  const [{ bundle }] = found
  const { identity } = verifier.verify(toSignedEntity(bundleFromJSON(bundle)))
  if (identity?.extensions?.issuer !== GITHUB) throw new Error(`${name} ${number} wasn't built at GitHub`)
  // Only now, because before that anyone could have written it.
  const { predicateType, subject } = decode(bundle.dsseEnvelope.payload)
  const wanted = { name: `pkg:npm/${name.replace("@", "%40")}@${number}`, sum: Buffer.from(integrity.replace(/^sha512-/, ""), "base64").toString("hex") }
  const fits = predicateType === PROVENANCE && subject.length === 1 && subject[0].name === wanted.name && subject[0].digest.sha512 === wanted.sum
  if (!fits) throw new Error(`the statement of ${name} ${number} is about something else`)
  return identity.subjectAlternativeName
}

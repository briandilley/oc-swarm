declare module "*.proto" {
  const text: string
  export default text
}

declare module "swarm:claude-copies" {
  const text: string
  export default text
}

declare module "swarm:photon-worker" {
  const text: string
  export default text
}

declare module "swarm:photon-wasm" {
  const bytes: Uint8Array
  export default bytes
}

# Write the central server and machine worker in Rust

The central server and machine worker are Rust programs. The agent daemon and
the OpenCode plugin are TypeScript because the OpenCode SDK and plugin API are.
Rust gives the privileged worker memory safety and lets both ship as small
standalone programs. TypeScript throughout would have been faster to build and
easier to contribute to, but would run the privileged worker on Node or Bun.

## Consequences

- Define messages once in a shared schema and generate the Rust and TypeScript
  types, so the two languages can't drift apart.
- Contributors need both toolchains to work across the whole system.
- Features in the server and worker will take longer to build.

# Build the web pages with Mantine

The web pages are a React app built with Vite and [Mantine](https://mantine.dev),
which supplies the forms, tables, dialogs, dark mode and accessibility. The first
pages were plain HTML from the Rust server. That kept the build simple, but every
control had to be made by hand, and live agent replies need an interactive page.

## Consequences

- Use Mantine's components and theme before writing our own. Don't add a second
  component library.
- The server offers a JSON API for everything the pages do. It checks access
  itself and never relies on a page to hide something.
- The built pages are included in the server program, so there is still one
  service to run and it works without internet access.
- Mantine adds styles inside the page, so the content security policy allows
  inline styles. Scripts may only come from the server itself.
- Working on the pages needs Node. Running the server doesn't.

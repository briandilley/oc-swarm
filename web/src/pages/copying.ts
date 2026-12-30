// How to copy the address of a page that couldn't open, on each kind of device. Nobody has seen
// these on real phones yet, so change them here once somebody has. Phones only show the start.

export const COPYING = {
  iPhone: "Tap the address at the edge of the screen. It shows only 127.0.0.1, but holds all of it. Tap Copy.",
  Android: "Tap the address at the top, then the copy button next to it.",
  Computer: "Click the address at the top, select all of it and copy it.",
}

export type Device = keyof typeof COPYING

export function thisDevice(): Device {
  const { userAgent, maxTouchPoints } = navigator
  // An iPad says that it is a Mac, but Macs have no touch screen.
  if (/iPhone|iPad|iPod/.test(userAgent) || (/Macintosh/.test(userAgent) && maxTouchPoints > 1)) return "iPhone"
  return /Android/.test(userAgent) ? "Android" : "Computer"
}

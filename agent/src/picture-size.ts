// What a picture is and how large, without opening it. That takes four bytes of memory for each
// pixel and more, so a small file can need more than there is.

export type Size = { mime: string; width: number; height: number }

/** Resizing this many takes about 450 MB, and the daemon has 1 GB in all. */
export const MOST_PIXELS = 25_000_000

/** Only for the kinds that AI services know. */
export function sizeOf(bytes: Buffer): Size | undefined {
  try {
    return read(bytes)
  } catch {
    // It ends too early.
    return undefined
  }
}

function read(bytes: Buffer): Size | undefined {
  const at = (start: number, text: string) => bytes.toString("latin1", start, start + text.length) === text
  if (at(0, "\x89PNG\r\n\x1a\n")) return { mime: "image/png", width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) }
  if (at(0, "GIF8")) return { mime: "image/gif", width: bytes.readUInt16LE(6), height: bytes.readUInt16LE(8) }
  if (at(0, "RIFF") && at(8, "WEBP")) {
    const mime = "image/webp"
    if (at(12, "VP8X")) return { mime, width: bytes.readUIntLE(24, 3) + 1, height: bytes.readUIntLE(27, 3) + 1 }
    if (at(12, "VP8L")) {
      const both = bytes.readUInt32LE(21)
      return { mime, width: (both & 0x3fff) + 1, height: ((both >> 14) & 0x3fff) + 1 }
    }
    if (at(12, "VP8 ")) return { mime, width: bytes.readUInt16LE(26) & 0x3fff, height: bytes.readUInt16LE(28) & 0x3fff }
  }
  if (!at(0, "\xff\xd8\xff")) return undefined
  for (let start = 2; ; ) {
    const kind = bytes.readUInt8(start + 1)
    if (bytes.readUInt8(start) !== 0xff) return undefined
    // Any number of these may come before the next part.
    if (kind === 0xff) start += 1
    // The size is in the first of these, except for three that mean something else.
    else if (kind >= 0xc0 && kind <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(kind))
      return { mime: "image/jpeg", width: bytes.readUInt16BE(start + 7), height: bytes.readUInt16BE(start + 5) }
    else start += 2 + bytes.readUInt16BE(start + 2)
  }
}

/** Pictures that no AI service takes, such as those of an iPhone. */
export function isOtherPicture(bytes: Buffer) {
  const start = bytes.toString("latin1", 0, 12)
  return /^(BM|II\*\0|MM\0\*)/.test(start) || /^....ftyp(hei|hev|mif1|msf1|avi[fs])/s.test(start)
}

//! Recognizes the pictures that pages show, and how large they get once a browser unpacks them.
//! A small file can say that it is huge.

pub struct Picture {
    pub media_type: &'static str,
    pub width: u32,
    pub height: u32,
}

/// The media type, from the first bytes. The name of a file says nothing.
pub fn kind(start: &[u8]) -> Option<&'static str> {
    if start.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if start.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if start.starts_with(b"GIF87a") || start.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if start.starts_with(b"RIFF") && start.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// Nothing if it isn't a picture, or if its size comes later or not at all.
pub fn look(start: &[u8]) -> Option<Picture> {
    let media_type = kind(start)?;
    let (width, height) = match media_type {
        "image/png" => (start.get(12..16)? == b"IHDR")
            .then_some(())
            .and_then(|()| Some((big(start, 16, 4)?, big(start, 20, 4)?)))?,
        "image/gif" => (little(start, 6, 2)?, little(start, 8, 2)?),
        "image/webp" => webp(start)?,
        _ => jpeg(start)?,
    };
    Some(Picture {
        media_type,
        width,
        height,
    })
}

fn webp(start: &[u8]) -> Option<(u32, u32)> {
    match start.get(12..16)? {
        b"VP8X" => Some((little(start, 24, 3)? + 1, little(start, 27, 3)? + 1)),
        b"VP8L" => {
            let both = little(start, 21, 4)?;
            Some(((both & 0x3fff) + 1, (both >> 14 & 0x3fff) + 1))
        }
        b"VP8 " => Some((
            little(start, 26, 2)? & 0x3fff,
            little(start, 28, 2)? & 0x3fff,
        )),
        _ => None,
    }
}

/// Goes from one part to the next until the one with the size.
fn jpeg(start: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        if *start.get(at)? != 0xff {
            return None;
        }
        match *start.get(at + 1)? {
            // Only fills up space.
            0xff => at += 1,
            0xc4 | 0xc8 | 0xcc => at += 2 + big(start, at + 2, 2)? as usize,
            0xc0..=0xcf => return Some((big(start, at + 7, 2)?, big(start, at + 5, 2)?)),
            // The picture itself starts, or ends.
            0xd9 | 0xda => return None,
            0x01 | 0xd0..=0xd8 => at += 2,
            _ => at += 2 + big(start, at + 2, 2)? as usize,
        }
    }
}

fn big(bytes: &[u8], at: usize, length: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + length)?.iter();
    Some(bytes.fold(0, |number, byte| number << 8 | u32::from(*byte)))
}

fn little(bytes: &[u8], at: usize, length: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + length)?.iter().rev();
    Some(bytes.fold(0, |number, byte| number << 8 | u32::from(*byte)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_say_how_large_they_are() {
        let jpeg =
            b"\xff\xd8\xff\xe0\x00\x04ab\xff\xc4\x00\x03c\xff\xff\xc2\x00\x0b\x08\x01\x02\x03\x04";
        let all: [(&[u8], &str, u32, u32); 6] = [
            (
                b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\x01\0\0\0\0\0\x02",
                "image/png",
                65536,
                2,
            ),
            (b"GIF89a\x03\x01\x02\0", "image/gif", 259, 2),
            (jpeg, "image/jpeg", 0x304, 0x102),
            (
                b"RIFF\0\0\0\0WEBPVP8X\0\0\0\0\0\0\0\0\x09\0\0\x13\0\0",
                "image/webp",
                10,
                20,
            ),
            (
                b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f\x09\xc0\x04\0",
                "image/webp",
                10,
                20,
            ),
            (
                b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x0a\0\x14\0",
                "image/webp",
                10,
                20,
            ),
        ];
        for (start, media_type, width, height) in all {
            let seen = look(start).unwrap();
            assert_eq!(
                (seen.media_type, seen.width, seen.height),
                (media_type, width, height)
            );
            // Never fails on one that was cut off, wherever that is.
            for end in 0..start.len() {
                assert!(look(&start[..end]).is_none());
            }
        }
        assert!(kind(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_none());
        assert!(look(b"\xff\xd8\xff\xda\0\x02").is_none());
    }
}

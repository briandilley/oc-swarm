//! The name of the user in a sandbox. Many images have none for it, and programs such as `ssh`
//! then refuse to work.

/// Who programs run as.
struct User {
    number: u32,
    name: &'static str,
}

const USER: User = User {
    number: 1000,
    name: "agent",
};
/// In containers of machines where agents may install anything.
const ROOT: User = User {
    number: 0,
    name: "root",
};
/// The same as `HOME` in a sandbox.
const HOME: &str = "/home/agent";

/// Longer files stay as they are. Those of images have less than 5 KB.
pub const LARGEST: usize = 64 * 1024;

/// Completes the contents of a file, which are empty if it is missing. Returns nothing if they
/// can stay.
type Complete = fn(&[u8]) -> Option<Vec<u8>>;

/// The files to look at before a sandbox starts.
///
/// Whoever made the image, or can change these files in the sandbox, may have done so on purpose.
/// So this only adds what is missing and corrects the home folder of that one user. Every other
/// name, shell, group and line stays exactly as it is. Don't make it do more than that.
pub const FILES: [(&str, Complete); 2] = [
    ("/etc/passwd", |passwd| with_user(passwd, &USER)),
    ("/etc/group", |group| with_group(group, &USER)),
];

/// The same if everything in a sandbox runs as root. Only before the first start, because these
/// files are the sandbox's own from then on.
pub const ROOT_FILES: [(&str, Complete); 2] = [
    ("/etc/passwd", |passwd| with_user(passwd, &ROOT)),
    ("/etc/group", |group| with_group(group, &ROOT)),
];

fn with_user(passwd: &[u8], user: &User) -> Option<Vec<u8>> {
    let mut lines: Vec<_> = passwd.split_inclusive(|byte| *byte == b'\n').collect();
    let changed;
    for line in &mut lines {
        let mut fields: Vec<_> = line.splitn(7, |byte| *byte == b':').collect();
        // Programs use the first line with their number, if it is complete.
        if fields.len() < 7 || !is_number(fields[2], user) {
            continue;
        }
        if fields[5] == HOME.as_bytes() {
            return None;
        }
        fields[5] = HOME.as_bytes();
        changed = fields.join(&b':');
        *line = &changed;
        return Some(lines.concat());
    }
    let (name, number) = (free_name(passwd, user), user.number);
    let line = format!("{name}:x:{number}:{number}::{HOME}:/bin/sh\n");
    Some(with_line(passwd, &line))
}

fn with_group(group: &[u8], user: &User) -> Option<Vec<u8>> {
    let mut lines = group.split(|byte| *byte == b'\n');
    let has_name = lines.any(|line| {
        let fields: Vec<_> = line.splitn(4, |byte| *byte == b':').collect();
        fields.len() == 4 && is_number(fields[2], user)
    });
    let line = format!("{}:x:{}:\n", free_name(group, user), user.number);
    (!has_name).then(|| with_line(group, &line))
}

fn is_number(number: &[u8], user: &User) -> bool {
    str::from_utf8(number).is_ok_and(|number| number.parse() == Ok(user.number))
}

/// One that no line starts with.
fn free_name(text: &[u8], user: &User) -> String {
    let is_free = |name: &String| {
        let mut lines = text.split(|byte| *byte == b'\n');
        lines.all(|line| line.split(|byte| *byte == b':').next() != Some(name.as_bytes()))
    };
    let others = (2_u32..).map(|number| format!("{}-{number}", user.name));
    let mut names = std::iter::once(user.name.to_owned()).chain(others);
    names.find(is_free).unwrap_or_default()
}

fn with_line(text: &[u8], line: &str) -> Vec<u8> {
    let ended = text.is_empty() || text.ends_with(b"\n");
    let between: &[u8] = if ended { b"" } else { b"\n" };
    [text, between, line.as_bytes()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "root:x:0:0:root:/root:/bin/sh\n";
    const OURS: &str = "agent:x:1000:1000::/home/agent:/bin/sh\n";

    fn completed(complete: Complete, text: &str) -> Option<String> {
        let completed = complete(text.as_bytes())?;
        assert_eq!(complete(&completed), None, "it has to be done after once");
        Some(String::from_utf8(completed).unwrap())
    }

    #[test]
    fn a_user_without_a_name_gets_one() {
        let user = |text: &str| completed(FILES[0].1, text).unwrap();
        assert_eq!(user(""), OURS);
        assert_eq!(user(ROOT), format!("{ROOT}{OURS}"));
        assert_eq!(user(ROOT.trim_end()), format!("{ROOT}{OURS}"));
        // Neither of these is a user with this number.
        let others = "a:x:10000:1000::/:/bin/sh\nb:x:1000\n#c:x:1:1000::/:\n\n+::::::\n";
        assert_eq!(user(others), format!("{others}{OURS}"));

        let taken = "agent:x:999:999::/srv:/bin/false\nagent-2:x:998:998::/srv:/bin/false\n";
        let third = OURS.replace("agent:x", "agent-3:x");
        assert_eq!(user(taken), format!("{taken}{third}"));
    }

    #[test]
    fn a_name_from_the_image_stays() {
        let before = "node:x:1000:50:Node, Inc:/home/node:/bin/zsh\n";
        let after = "node:x:1000:50:Node, Inc:/home/agent:/bin/zsh\n";
        let second = "second:x:1000:1000::/home/second:/bin/sh";
        let changed = completed(FILES[0].1, &format!("{ROOT}{before}{second}"));
        assert_eq!(changed.unwrap(), format!("{ROOT}{after}{second}"));
        assert_eq!(completed(FILES[0].1, after), None);
        // Without a shell, the system's usual one counts.
        let changed = completed(FILES[0].1, "node:x:1000:1000::/home/node:");
        assert_eq!(changed.unwrap(), "node:x:1000:1000::/home/agent:");
    }

    #[test]
    fn a_group_gets_a_name_too() {
        let group = |text: &str| completed(FILES[1].1, text);
        assert_eq!(group("").unwrap(), "agent:x:1000:\n");
        assert_eq!(group("root:x:0:").unwrap(), "root:x:0:\nagent:x:1000:\n");
        let taken = "agent:x:999:riley\n";
        assert_eq!(group(taken).unwrap(), format!("{taken}agent-2:x:1000:\n"));
        assert_eq!(group("node:x:1000:node\n"), None);
    }

    #[test]
    fn root_only_gets_another_home() {
        let [(_, user), (_, group)] = ROOT_FILES;
        let others = "_apt:x:42:65534::/nonexistent:/usr/sbin/nologin\n";
        let changed = completed(user, &format!("{ROOT}{others}")).unwrap();
        let ours = "root:x:0:0:root:/home/agent:/bin/sh\n";
        assert_eq!(changed, format!("{ours}{others}"));
        assert_eq!(completed(user, &changed), None);
        // Even if there was none.
        let alone = "root:x:0:0::/home/agent:/bin/sh\n";
        assert_eq!(completed(user, "").unwrap(), alone);
        assert_eq!(completed(group, "root:x:0:root\n"), None);
        assert_eq!(completed(group, "").unwrap(), "root:x:0:\n");
    }

    #[test]
    fn other_lines_can_contain_anything() {
        let odd = b"\xff\xfe:x:5:5:\xe9:/:/bin/sh\n\0\n";
        let changed = FILES[0].1(odd).unwrap();
        assert_eq!(changed, [odd, OURS.as_bytes()].concat());
        let home = b"n\xe9:x:1000:1000:\xe9:/home/\xe9:/bin/sh\n";
        let changed = FILES[0].1(&[&odd[..], home].concat()).unwrap();
        let expected = b"n\xe9:x:1000:1000:\xe9:/home/agent:/bin/sh\n";
        assert_eq!(changed, [&odd[..], expected].concat());
    }
}

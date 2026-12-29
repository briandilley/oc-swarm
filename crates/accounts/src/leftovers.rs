//! What macOS keeps in an account that was emptied. It doesn't let anybody delete these folders, not even
//! root. See `docs/adr/0067-accounts-on-a-mac-stay-with-one-person.md`.

/// A folder that may stay, by its path in the sandbox's own folder.
pub struct Known {
    pub path: &'static str,
    /// Whether macOS doesn't even let root look into it.
    pub is_closed: bool,
}

const fn open(path: &'static str) -> Known {
    Known {
        path,
        is_closed: false,
    }
}

const fn closed(path: &'static str) -> Known {
    Known {
        path,
        is_closed: true,
    }
}

/// As found on macOS 15.6.1. If another version leaves more, its accounts aren't used again until
/// somebody has looked at that and added it here.
pub const KNOWN: [Known; 9] = [
    open("home"),
    open("home/Library"),
    open("home/Library/Caches"),
    closed("home/Library/Caches/com.apple.containermanagerd"),
    closed("home/Library/ContainerManager"),
    open("home/Library/Group Containers"),
    closed("home/Library/Group Containers/group.com.apple.portrait.BackgroundReplacement"),
    closed("home/Library/Group Containers/group.com.apple.secure-control-center-preferences"),
    open("home/Library/Preferences"),
];

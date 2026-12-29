//! What macOS keeps in an account that was emptied. It doesn't let anybody delete these, not even root.
//! See `docs/adr/0067-accounts-on-a-mac-stay-with-one-person.md`.
//!
//! As found on macOS 15.6.1 with Xcode 26.3. If another version leaves more, its accounts aren't used
//! again until somebody has looked at that and added it here.

/// Something that may stay, by its path in the sandbox's own folder or in its temporary one.
pub struct Known {
    pub path: &'static str,
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Whatever is in it has to be known too.
    Open,
    /// The same, but macOS may not even let root look into it.
    Closed,
    /// A file that macOS makes, and that nobody else can delete.
    File,
}

const fn open(path: &'static str) -> Known {
    let kind = Kind::Open;
    Known { path, kind }
}

const fn closed(path: &'static str) -> Known {
    let kind = Kind::Closed;
    Known { path, kind }
}

const fn file(path: &'static str) -> Known {
    let kind = Kind::File;
    Known { path, kind }
}

pub const KNOWN: [Known; 17] = [
    open("home"),
    open("home/Library"),
    open("home/Library/Caches"),
    closed("home/Library/Caches/com.apple.containermanagerd"),
    closed("home/Library/ContainerManager"),
    // `xcodebuild` has Apple's services for devices make these.
    open("home/Library/Containers"),
    open("home/Library/Containers/com.apple.CoreDevice.CoreDeviceService"),
    file(
        "home/Library/Containers/com.apple.CoreDevice.CoreDeviceService/.com.apple.containermanagerd.metadata.plist",
    ),
    closed("home/Library/Containers/com.apple.CoreDevice.CoreDeviceService/Data"),
    open("home/Library/Containers/com.apple.CoreDevice.remotepairingd"),
    file(
        "home/Library/Containers/com.apple.CoreDevice.remotepairingd/.com.apple.containermanagerd.metadata.plist",
    ),
    closed("home/Library/Containers/com.apple.CoreDevice.remotepairingd/Data"),
    open("home/Library/Group Containers"),
    closed("home/Library/Group Containers/group.com.apple.portrait.BackgroundReplacement"),
    closed("home/Library/Group Containers/group.com.apple.secure-control-center-preferences"),
    closed("home/Library/Mail"),
    open("home/Library/Preferences"),
];

/// The same for the folder that macOS makes for each account in `/private/var/folders`.
#[cfg(target_os = "macos")]
pub const KNOWN_TEMPORARY: [Known; 9] = [
    open("0"),
    closed("0/com.apple.LaunchServices.dv"),
    open("C"),
    open("T"),
    open("T/com.apple.MTLCompilerService"),
    open("T/com.apple.trustd"),
    closed("T/com.apple.trustd/TemporaryItems"),
    closed("T/TemporaryItems"),
    open("X"),
];

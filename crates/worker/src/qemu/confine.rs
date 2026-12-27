//! What Linux does to keep QEMU in its place, should a machine ever take control of it.

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(not(target_os = "linux"))]
pub use other::*;

/// Where QEMU's own files may be. It needs to read these, and nothing else.
#[cfg(target_os = "linux")]
const PROGRAMS: [&str; 9] = [
    "/usr",
    "/lib",
    "/lib64",
    "/bin",
    "/opt",
    "/nix/store",
    "/gnu/store",
    "/etc/ld.so.cache",
    "/proc/self",
];

#[cfg(target_os = "linux")]
mod linux {
    use std::{fs, os::unix::fs::MetadataExt, path::Path};

    use anyhow::{Context, bail};
    use landlock::{
        ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr,
        path_beneath_rules,
    };
    use rustix::{
        process::{Signal, getppid, set_parent_process_death_signal},
        thread::UnshareFlags,
    };

    use super::PROGRAMS;
    use crate::qemu::KVM;

    /// The parent has to be the one that started this process.
    pub fn end_with_parent(parent: i32) -> anyhow::Result<()> {
        set_parent_process_death_signal(Some(Signal::KILL))?;
        if getppid().map(|id| id.as_raw_nonzero().get()) != Some(parent) {
            bail!("the process that started this one is gone");
        }
        Ok(())
    }

    /// Older versions of Linux can do only part of this, or nothing. What they can do
    /// still applies.
    pub fn keep_out_of_files<'a>(more: impl Iterator<Item = &'a Path>) -> anyhow::Result<()> {
        let newest = ABI::V5;
        let read = AccessFs::from_read(newest);
        let rules = Ruleset::default()
            .handle_access(AccessFs::from_all(newest))?
            .handle_access(AccessNet::from_all(newest))?
            .create()?
            .add_rules(path_beneath_rules(PROGRAMS, read))?
            .add_rules(path_beneath_rules(more, AccessFs::ReadFile))?
            .add_rules(path_beneath_rules(
                [KVM, "/dev/null"],
                AccessFs::from_all(newest),
            ))?;
        rules.restrict_self().context("can't confine QEMU")?;
        Ok(())
    }

    /// Only root can do this. Others rely on the rules above.
    #[allow(deprecated, reason = "the safe name, and this process has one thread")]
    pub fn leave_networks() -> anyhow::Result<()> {
        rustix::thread::unshare(UnshareFlags::NEWNET).context("can't leave the network")
    }

    /// The group that lets a user without any others use KVM.
    pub fn group(user: u32) -> anyhow::Result<u32> {
        let device = fs::metadata(KVM)?;
        Ok(if device.mode() & 0o006 == 0o006 {
            user
        } else {
            device.gid()
        })
    }
}

/// Never gets this far, because the backend already says that it needs Linux.
#[cfg(not(target_os = "linux"))]
mod other {
    use std::path::Path;

    use anyhow::bail;

    const LINUX: &str = "virtual machines need Linux";

    pub fn end_with_parent(_: i32) -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn keep_out_of_files<'a>(_: impl Iterator<Item = &'a Path>) -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn leave_networks() -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn group(_: u32) -> anyhow::Result<u32> {
        bail!(LINUX)
    }
}

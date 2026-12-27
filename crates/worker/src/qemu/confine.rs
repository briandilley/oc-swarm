//! What Linux does to keep QEMU in its place, should a virtual machine ever take control of
//! it. There are three layers, and each works without the others:
//!
//! - A filter for system calls. Every Linux has it, also without root. It leaves no way to
//!   open a connection, or to reach another process.
//! - Rules for files, which newer versions of Linux extend to connections and signals.
//! - Namespaces, in which this computer's files, networks and processes don't exist. Root
//!   can always make them, and others where the computer allows it.

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(not(target_os = "linux"))]
pub use other::*;

use serde::{Deserialize, Serialize};

/// Which of the layers that depend on this computer work here.
#[derive(Serialize, Deserialize)]
pub struct Layers {
    /// Why there are no namespaces, if so.
    pub no_namespaces: Option<String>,
    pub file_rules: bool,
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        collections::BTreeMap,
        env::consts::ARCH,
        ffi::{CStr, CString},
        fs::{self, DirBuilder, File},
        io::stdout,
        os::{
            fd::RawFd,
            unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        },
        path::{Path, PathBuf},
    };

    use anyhow::{Context, bail};
    use landlock::{
        ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus,
        Scope, path_beneath_rules,
    };
    use nix::{
        sys::signal::{SigSet, Signal as BlockedSignal},
        unistd::execve,
    };
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        fs::{StatVfsMountFlags, statvfs},
        mount::{
            MountFlags, MountPropagationFlags, UnmountFlags, mount, mount_bind,
            mount_bind_recursive, mount_change, mount_remount, unmount,
        },
        process::{Signal, getgid, getpid, getuid, pivot_root, set_parent_process_death_signal},
        thread::{UnshareFlags, set_no_new_privs},
    };
    use seccompiler::{
        SeccompAction, SeccompCmpArgLen::Dword, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, apply_filter, sock_filter,
    };

    use super::Layers;
    use crate::qemu::KVM;

    /// Where the programs and libraries of this computer may be.
    const PROGRAMS: [&str; 9] = [
        "/usr",
        "/lib",
        "/lib64",
        "/bin",
        "/nix/store",
        "/gnu/store",
        "/etc/alternatives",
        "/etc/ld.so.cache",
        "/proc/self",
    ];

    /// Always exists, and QEMU needs nothing from there.
    const UNUSED: &str = "/sys";

    /// Everything that QEMU can still see: its own files, and those it is given.
    pub struct Visible {
        folders: Vec<PathBuf>,
        files: Vec<PathBuf>,
    }

    impl Visible {
        pub fn new(qemu: &Path, files: impl IntoIterator<Item = PathBuf>) -> Self {
            let mut folders: Vec<_> = PROGRAMS.map(PathBuf::from).into();
            // Such as /opt/qemu for /opt/qemu/bin/qemu.
            let own = qemu.ancestors().nth(2);
            folders.extend(own.filter(|own| *own != Path::new("/")).map(PathBuf::from));
            Self {
                folders,
                files: files.into_iter().collect(),
            }
        }
    }

    /// The worker may have been started with files or connections that it doesn't know about.
    pub fn close_inherited() -> anyhow::Result<()> {
        let open = fs::read_dir("/proc/self/fd").context("can't see what is open")?;
        let open = open.filter_map(|file| file.ok()?.file_name().to_str()?.parse().ok());
        let open: Vec<RawFd> = open.collect();
        for file in open.into_iter().filter(|number| *number > 2) {
            // Fails for the list itself, which is closed by now.
            let _ = nix::unistd::close(file);
        }
        Ok(())
    }

    /// A computer that shuts down sends these to every process at once. A virtual machine then
    /// has to save its files first, and ends along with its worker.
    pub fn outlast_shutdown() -> anyhow::Result<()> {
        let signals = [
            BlockedSignal::SIGTERM,
            BlockedSignal::SIGINT,
            BlockedSignal::SIGHUP,
        ];
        Ok(SigSet::from_iter(signals).thread_block()?)
    }

    /// Ends this process along with the one that started it and reads its output.
    pub fn end_with_parent() -> anyhow::Result<()> {
        set_parent_process_death_signal(Some(Signal::KILL))?;
        let output = stdout();
        let mut parent = [PollFd::new(&output, PollFlags::empty())];
        if poll(&mut parent, Some(&Timespec::default()))? > 0 {
            bail!("the process that started this one is gone");
        }
        Ok(())
    }

    /// For tests that show what each layer does by itself.
    fn is_left_out(layer: &str) -> bool {
        cfg!(debug_assertions)
            && std::env::var("SWARM_TEST_WITHOUT").is_ok_and(|all| all.contains(layer))
    }

    /// Moves this process, and those it starts, to where there is nothing but what QEMU needs,
    /// under the same names. After a failure everything is still there.
    #[allow(deprecated, reason = "the safe name, and this process has one thread")]
    pub fn leave_host(visible: &Visible) -> anyhow::Result<()> {
        if is_left_out("namespaces") {
            bail!("left out");
        }
        let (user, group) = (getuid(), getgid());
        if !user.is_root() {
            rustix::thread::unshare(UnshareFlags::NEWUSER)
                .context("this user may not make namespaces")?;
            fs::write("/proc/self/setgroups", "deny")?;
            fs::write("/proc/self/gid_map", format!("{group} {group} 1"))?;
            fs::write("/proc/self/uid_map", format!("{user} {user} 1"))?;
        }
        let all = UnshareFlags::NEWNS
            | UnshareFlags::NEWNET
            | UnshareFlags::NEWPID
            | UnshareFlags::NEWIPC
            | UnshareFlags::NEWUTS;
        rustix::thread::unshare(all).context("can't make namespaces")?;
        // Nothing from here on shows outside.
        let quiet = MountPropagationFlags::DOWNSTREAM | MountPropagationFlags::REC;
        mount_change("/", quiet)?;
        let flags = MountFlags::NOSUID | MountFlags::NODEV;
        mount("tmpfs", UNUSED, "tmpfs", flags, c"mode=755,size=1m")
            .context("can't make a place for QEMU")?;
        let own = [
            PathBuf::from("/proc/self/exe"),
            "/dev/null".into(),
            KVM.into(),
        ];
        for path in visible.folders.iter().chain(&visible.files).chain(&own) {
            if path != Path::new("/proc/self") && path.exists() {
                show(path).with_context(|| format!("can't show {}", path.display()))?;
            }
        }
        std::env::set_current_dir(UNUSED)?;
        pivot_root(".", ".").context("can't leave this computer's files")?;
        // What is on top now is the old one.
        unmount(".", UnmountFlags::DETACH)?;
        std::env::set_current_dir("/")?;
        Ok(mount_remount(
            "/",
            flags | MountFlags::BIND | MountFlags::RDONLY,
            c"",
        )?)
    }

    /// Makes a file or folder appear below `UNUSED`.
    fn show(path: &Path) -> anyhow::Result<()> {
        let to = Path::new(UNUSED).join(path.strip_prefix("/")?);
        // Such as /usr/local, which came along with /usr.
        if to.exists() {
            return Ok(());
        }
        let mut folders = DirBuilder::new();
        folders.recursive(true).mode(0o755);
        // The files that are already open belong to the namespace that this process left.
        let path = path.canonicalize()?;
        let kind = fs::metadata(&path)?.file_type();
        if kind.is_dir() {
            folders.create(&to)?;
            // Linux refuses to leave out what is mounted further inside.
            mount_bind_recursive(&path, &to)?;
        } else {
            folders.create(to.parent().context("no folder")?)?;
            File::create(&to)?;
            mount_bind(&path, &to)?;
        }
        if kind.is_char_device() {
            return Ok(());
        }
        let mut flags =
            MountFlags::BIND | MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV;
        // Only the computer itself may take this away.
        if statvfs(&to)?.f_flag.contains(StatVfsMountFlags::NOEXEC) {
            flags |= MountFlags::NOEXEC;
        }
        Ok(mount_remount(&to, flags, c"")?)
    }

    /// Older versions of Linux can do only part of this, or nothing. What they can do
    /// still applies. Returns whether they protect files.
    pub fn apply_rules(visible: &Visible) -> anyhow::Result<bool> {
        if is_left_out("rules") {
            return Ok(false);
        }
        let newest = ABI::V10;
        let read = AccessFs::from_read(newest);
        let rules = Ruleset::default()
            .handle_access(AccessFs::from_all(newest))?
            .handle_access(AccessNet::from_all(newest))?
            .scope(Scope::from_all(newest))?
            .create()?
            .add_rules(path_beneath_rules(&visible.folders, read))?
            .add_rules(path_beneath_rules(&visible.files, AccessFs::ReadFile))?
            .add_rules(path_beneath_rules(
                [KVM, "/dev/null"],
                AccessFs::from_all(newest),
            ))?;
        let status = rules.restrict_self().context("can't confine QEMU")?;
        Ok(status.ruleset != RulesetStatus::NotEnforced)
    }

    /// QEMU gets its only connection already open. So it never has a reason for these.
    const REFUSED: &[libc::c_long] = &[
        // Connections.
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_accept4,
        // Would do many of the others unseen.
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        // Other processes, their files and their memory.
        libc::SYS_kill,
        libc::SYS_tkill,
        libc::SYS_rt_sigqueueinfo,
        libc::SYS_rt_tgsigqueueinfo,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_send_signal,
        libc::SYS_pidfd_getfd,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_process_madvise,
        libc::SYS_process_mrelease,
        libc::SYS_kcmp,
        // Which process goes first, and on which processors. QEMU has an option of its own
        // to go without these.
        libc::SYS_setpriority,
        libc::SYS_sched_setscheduler,
        libc::SYS_sched_setparam,
        libc::SYS_sched_setattr,
        libc::SYS_sched_setaffinity,
        libc::SYS_ioprio_set,
        libc::SYS_shmget,
        libc::SYS_shmat,
        libc::SYS_shmctl,
        libc::SYS_msgget,
        libc::SYS_msgsnd,
        libc::SYS_msgrcv,
        libc::SYS_msgctl,
        libc::SYS_semget,
        libc::SYS_semop,
        libc::SYS_semtimedop,
        libc::SYS_semctl,
        libc::SYS_mq_open,
        libc::SYS_mq_unlink,
        // The keys that Linux holds for a user.
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_keyctl,
        // Files that aren't open. The rules for files leave these out, at least in the
        // first versions.
        libc::SYS_truncate,
        libc::SYS_fchmodat,
        libc::SYS_fchmodat2,
        libc::SYS_fchownat,
        libc::SYS_utimensat,
        libc::SYS_setxattr,
        libc::SYS_lsetxattr,
        libc::SYS_removexattr,
        libc::SYS_lremovexattr,
        libc::SYS_name_to_handle_at,
        libc::SYS_open_by_handle_at,
        // Parts of Linux that mistakes are often found in.
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_chroot,
        libc::SYS_open_tree,
        libc::SYS_move_mount,
        libc::SYS_fsopen,
        libc::SYS_fsconfig,
        libc::SYS_fsmount,
        libc::SYS_fspick,
        libc::SYS_mount_setattr,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
    ];
    /// Older names for some of the same.
    #[cfg(target_arch = "x86_64")]
    const ALSO_REFUSED: &[libc::c_long] = &[
        libc::SYS_fork,
        libc::SYS_vfork,
        libc::SYS_chmod,
        libc::SYS_chown,
        libc::SYS_lchown,
        libc::SYS_utime,
        libc::SYS_utimes,
        libc::SYS_futimesat,
    ];
    #[cfg(not(target_arch = "x86_64"))]
    const ALSO_REFUSED: &[libc::c_long] = &[];

    /// The last one that this file knows about. Programs know what to do without newer ones.
    /// On x86, this also leaves out a second set of numbers for all of them.
    const NEWEST_CALL: libc::c_long = libc::SYS_mseal;

    /// Refuses system calls that lead to anything outside of QEMU. This process can still
    /// become another program.
    pub fn limit_calls() -> anyhow::Result<()> {
        if is_left_out("filter") {
            return Ok(set_no_new_privs(true)?);
        }
        let own = u64::from(getpid().as_raw_nonzero().get().unsigned_abs());
        let is = |argument, operator, value: u64| {
            SeccompCondition::new(argument, Dword, operator, value)
        };
        let equal = |argument, value: u64| is(argument, SeccompCmpOp::Eq, value);
        let other_than = |argument, value: u64| is(argument, SeccompCmpOp::Ne, value);
        let thread = libc::CLONE_THREAD as u64;
        let mut rules: BTreeMap<_, _> = REFUSED
            .iter()
            .chain(ALSO_REFUSED)
            .map(|call| (*call, Vec::new()))
            .collect();
        // Each list has the cases to refuse.
        for (call, cases) in [
            (
                libc::SYS_clone,
                vec![vec![is(0, SeccompCmpOp::MaskedEq(thread), 0)?]],
            ),
            (libc::SYS_tgkill, vec![vec![other_than(0, own)?]]),
            (
                libc::SYS_prlimit64,
                vec![vec![other_than(0, 0)?, other_than(0, own)?]],
            ),
            // Linux can send signals to whoever is said to own a file.
            (
                libc::SYS_fcntl,
                [libc::F_SETOWN, F_SETOWN_EX, F_SETSIG]
                    .map(|command| anyhow::Ok(vec![equal(1, command as u64)?]))
                    .into_iter()
                    .collect::<Result<_, _>>()?,
            ),
            (
                libc::SYS_ioctl,
                [FIOSETOWN, SIOCSPGRP]
                    .map(|command| anyhow::Ok(vec![equal(1, command)?]))
                    .into_iter()
                    .collect::<Result<_, _>>()?,
            ),
        ] {
            let cases = cases.into_iter().map(SeccompRule::new);
            rules.insert(call, cases.collect::<Result<_, _>>()?);
        }
        let refuse = SeccompAction::Errno(libc::EPERM as u32);
        let filter = SeccompFilter::new(rules, SeccompAction::Allow, refuse, ARCH.try_into()?)?;
        let filter: seccompiler::BpfProgram = filter.try_into()?;
        apply_filter(&unknown_calls()).context("can't limit system calls")?;
        apply_filter(&filter).context("can't limit system calls")
    }

    const F_SETOWN_EX: libc::c_int = 15;
    const F_SETSIG: libc::c_int = 10;
    const FIOSETOWN: u64 = 0x8901;
    const SIOCSPGRP: u64 = 0x8902;

    /// Says about newer system calls that they don't exist, as an older Linux would. The same
    /// goes for one whose purpose can't be seen from outside, and which has an older form.
    fn unknown_calls() -> [sock_filter; 5] {
        let step = |code: u32, jt, jf, k| sock_filter {
            code: code as u16,
            jt,
            jf,
            k,
        };
        [
            // The number comes first in what a filter gets to see.
            step(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
            step(libc::BPF_JMP | libc::BPF_JGT, 2, 0, NEWEST_CALL as u32),
            step(libc::BPF_JMP | libc::BPF_JEQ, 1, 0, libc::SYS_clone3 as u32),
            step(libc::BPF_RET, 0, 0, libc::SECCOMP_RET_ALLOW),
            step(
                libc::BPF_RET,
                0,
                0,
                libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32,
            ),
        ]
    }

    /// Unlike the usual way, this keeps the signals that this process ignores.
    pub fn become_program(
        program: &str,
        arguments: &[String],
        environment: &CStr,
    ) -> anyhow::Result<()> {
        let program = CString::new(program)?;
        let arguments = arguments.iter().map(|one| CString::new(one.as_str()));
        let mut all = vec![program.clone()];
        all.extend(arguments.collect::<Result<Vec<_>, _>>()?);
        execve(&program, &all, &[environment]).context("can't run QEMU")?;
        Ok(())
    }

    /// Tries the layers that don't work everywhere, on this process.
    pub fn try_layers(qemu: &Path) -> anyhow::Result<Layers> {
        let visible = Visible::new(qemu, []);
        let left = leave_host(&visible);
        Ok(Layers {
            no_namespaces: left.err().map(|error| format!("{error:#}")),
            file_rules: apply_rules(&visible)?,
        })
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
    use std::{
        ffi::CStr,
        path::{Path, PathBuf},
    };

    use anyhow::bail;

    use super::Layers;

    const LINUX: &str = "virtual machines need Linux";

    pub struct Visible;

    impl Visible {
        pub fn new(_: &Path, _: impl IntoIterator<Item = PathBuf>) -> Self {
            Self
        }
    }

    pub fn close_inherited() -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn outlast_shutdown() -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn end_with_parent() -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn leave_host(_: &Visible) -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn apply_rules(_: &Visible) -> anyhow::Result<bool> {
        bail!(LINUX)
    }

    pub fn limit_calls() -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn become_program(_: &str, _: &[String], _: &CStr) -> anyhow::Result<()> {
        bail!(LINUX)
    }

    pub fn try_layers(_: &Path) -> anyhow::Result<Layers> {
        bail!(LINUX)
    }

    pub fn group(_: u32) -> anyhow::Result<u32> {
        bail!(LINUX)
    }
}

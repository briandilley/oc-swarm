//! Files directly on a computer, where others have some too.

mod support;

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use support::{Sandbox, reply};
use swarm_protocol::{
    streams,
    v1::{
        Entry, FilePart, ListFolder, PackFolder, Upload, helper_reply::Body,
        helper_request::Body as Request, left_out::Reason,
    },
};

/// The files in a packed folder with their contents, and what was left out.
#[derive(Debug, Default)]
struct Packed {
    files: Vec<(String, String)>,
    left_out: Vec<(String, Reason)>,
}

async fn pack(sandbox: &Sandbox, path: &str) -> Result<Packed, String> {
    let request = PackFolder {
        path: path.into(),
        contents: true,
        with_hidden: true,
    };
    let mut stream = sandbox.ask(Request::PackFolder(request)).await;
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let mut packed = Packed::default();
    loop {
        match reply(&mut stream).await {
            Some(Body::Found(entry)) => packed.files.push((text(entry.name), String::new())),
            Some(Body::Contents(part)) => packed.files.last_mut().unwrap().1 += &text(part),
            Some(Body::LeftOut(one)) => {
                let reason = one.reason();
                packed.left_out.push((text(one.path), reason));
            }
            Some(Body::Packed(_)) => return Ok(packed),
            Some(Body::Problem(problem)) => return Err(problem),
            other => panic!("{other:?}"),
        }
    }
}

async fn upload(sandbox: &Sandbox, request: Upload, contents: &str) -> Option<Body> {
    let mut stream = sandbox.ask(Request::Upload(request)).await;
    let part = FilePart {
        contents: contents.into(),
        last: true,
    };
    streams::write(&mut stream, &part).await.unwrap();
    reply(&mut stream).await
}

fn new(path: &str) -> Upload {
    Upload {
        path: path.into(),
        ..Default::default()
    }
}

/// A folder of somebody else, next to the workspace.
fn outside(sandbox: &Sandbox) -> std::path::PathBuf {
    let outside = sandbox.home().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "secret").unwrap();
    outside
}

#[tokio::test]
async fn a_download_never_follows_links() {
    let sandbox = Sandbox::new();
    let outside = outside(&sandbox);
    let all = sandbox.workspace().join("all");
    fs::create_dir_all(all.join("deep")).unwrap();
    fs::write(all.join("deep/file"), "mine").unwrap();
    symlink(outside.join("file"), all.join("to-file")).unwrap();
    symlink(&outside, all.join("to-folder")).unwrap();
    symlink("deep", all.join("inside")).unwrap();
    let packed = pack(&sandbox, "all").await.unwrap();
    let file = |name: &str, contents: &str| (name.to_owned(), contents.to_owned());
    assert_eq!(packed.files, [file("deep", ""), file("deep/file", "mine")]);
    let link = |name: &str| (name.to_owned(), Reason::Link);
    let mut left_out = packed.left_out;
    left_out.sort_by(|(one, _), (other, _)| one.cmp(other));
    assert_eq!(
        left_out,
        [link("inside"), link("to-file"), link("to-folder")]
    );

    // Something that both systems have on another disk.
    let refused = pack(&sandbox, "/dev").await.unwrap_err();
    assert!(
        refused.contains("isn't on the sandbox's own disk"),
        "{refused}"
    );
}

/// Swaps a folder for a link that leads out, again and again, while the folder is packed.
#[tokio::test]
async fn a_download_never_follows_a_link_that_appears_just_then() {
    let sandbox = Sandbox::new();
    let outside = outside(&sandbox);
    let all = sandbox.workspace().join("all");
    fs::create_dir_all(all.join("deep")).unwrap();
    fs::write(all.join("deep/file"), "mine").unwrap();
    symlink(&outside, all.join("link")).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let swap = std::thread::spawn({
        let (all, done) = (all.clone(), done.clone());
        move || {
            let rename = |from: &str, to: &str| fs::rename(all.join(from), all.join(to)).unwrap();
            while !done.load(Ordering::Relaxed) {
                rename("deep", "other");
                rename("link", "deep");
                rename("deep", "link");
                rename("other", "deep");
            }
        }
    });
    let (mut read, mut met) = (0, 0);
    for _ in 0..500 {
        let packed = pack(&sandbox, "all").await.unwrap();
        for (name, contents) in &packed.files {
            assert_ne!(contents, "secret", "{name}");
            read += usize::from(contents == "mine");
        }
        met += usize::from(packed.left_out.contains(&("deep".into(), Reason::Link)));
    }
    done.store(true, Ordering::Relaxed);
    swap.join().unwrap();
    println!("read {read} times, met the link {met} times");
    assert!(read > 0);
}

#[tokio::test]
async fn an_upload_replaces_only_what_someone_has_seen() {
    let sandbox = Sandbox::new();
    let file = sandbox.workspace().join("a.txt");
    let Some(Body::Found(Entry { version, .. })) = upload(&sandbox, new("a.txt"), "one").await
    else {
        panic!("not saved");
    };
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let there = upload(&sandbox, new("a.txt"), "two").await;
    assert!(matches!(there, Some(Body::Exists(_))), "{there:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "one");

    let both = Upload {
        keep_both: true,
        ..new("a.txt")
    };
    let Some(Body::Found(other)) = upload(&sandbox, both, "two").await else {
        panic!("not saved");
    };
    assert_eq!(other.name, b"a (1).txt");

    let replace = Upload {
        replace: Some(version),
        ..new("a.txt")
    };
    let saved = upload(&sandbox, replace.clone(), "three").await;
    assert!(matches!(saved, Some(Body::Found(_))), "{saved:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "three");
    let rights = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(rights, 0o640);
    // That version is gone by now.
    let late = upload(&sandbox, replace, "four").await;
    assert!(matches!(late, Some(Body::Exists(_))), "{late:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "three");
    assert_eq!(names(&sandbox.workspace()), ["a (1).txt", "a.txt"]);
}

/// Everything in a folder, so that nothing unfinished stays there unnoticed.
fn names(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder).unwrap().flatten();
    let mut names: Vec<_> = all
        .map(|one| one.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn what_an_upload_left_goes_with_the_next_look() {
    let sandbox = Sandbox::new();
    let left = sandbox.workspace().join(".swarm-999999-0");
    fs::write(&left, "half").unwrap();
    let list = ListFolder::default();
    let mut stream = sandbox.ask(Request::ListFolder(list)).await;
    let listed = reply(&mut stream).await;
    assert!(matches!(listed, Some(Body::Listed(_))), "{listed:?}");
    assert!(!left.exists());
}

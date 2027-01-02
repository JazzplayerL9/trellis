//! What a shielded program can open, tried by the real kernel.

use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;

use trellis_sandbox::shield::{Held, PRIVATE, Shield};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> TestResult<Self> {
        let dir = std::env::temp_dir().join(format!("shield-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("own"))?;
        for private in PRIVATE {
            let place = dir.join(private);
            std::fs::create_dir_all(&place)?;
            std::fs::write(place.join("secret"), "hunter2")?;
        }
        std::fs::write(dir.join("own/note"), "mine")?;
        Ok(Self(dir))
    }

    fn shield(&self) -> Shield {
        Shield {
            home: self.0.clone(),
            write: vec![self.0.join("own")],
            ..Shield::default()
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs a shell command behind `shield`, and says whether it worked.
fn works(shield: &Shield, command: &str) -> TestResult<bool> {
    let start = || Command::new("/bin/sh").args(["-c", command]).output();
    Ok(shield.start(start)?.0?.status.success())
}

fn can_read(shield: &Shield, path: &Path) -> TestResult<bool> {
    works(shield, &format!("cat '{}'", path.display()))
}

#[test]
fn no_private_place_can_be_opened_and_its_own_can() -> TestResult {
    let home = Home::new("read")?;
    let shield = home.shield();
    let at = home.0.display();
    assert!(can_read(&shield, &home.0.join("own/note"))?);
    for private in PRIVATE {
        let secret = home.0.join(private).join("secret");
        assert_eq!(std::fs::read_to_string(&secret)?, "hunter2", "we still can");
        assert!(!can_read(&shield, &secret)?, "{private}");
    }
    // Not by a link from its own folder either, nor what nobody thought of.
    std::os::unix::fs::symlink(home.0.join(".ssh/secret"), home.0.join("own/link"))?;
    assert!(!can_read(&shield, &home.0.join("own/link"))?);
    std::fs::write(home.0.join("later"), "new")?;
    assert!(!can_read(&shield, &home.0.join("later"))?);
    assert!(works(&shield, &format!("echo x > '{at}/own/new'"))?);
    assert!(!works(&shield, &format!("echo x > '{at}/new'"))?);
    // Nor by moving it, by a hard link, or by a program of a program.
    for command in [
        format!("mv '{at}/.ssh/secret' '{at}/own/moved'"),
        format!("ln '{at}/.ssh/secret' '{at}/own/hard'"),
        format!("setsid sh -c \"cat '{at}/.ssh/secret'\""),
    ] {
        assert!(!works(&shield, &command)?, "{command}");
    }
    Ok(())
}

#[test]
fn a_lock_folder_opens_nothing() -> TestResult {
    let home = Home::new("lock")?;
    let mut shield = home.shield();
    shield.locks.push(home.0.clone());
    let at = home.0.display();
    assert!(works(
        &shield,
        &format!("mkdir '{at}/.a.lock' && rmdir '{at}/.a.lock'")
    )?);
    for command in [
        format!("cat '{at}/.ssh/secret'"),
        format!("ls '{at}'"),
        format!("rmdir '{at}/.ssh'"),
        format!("rm '{at}/.ssh/secret'"),
        format!("touch '{at}/new'"),
        format!("mv '{at}/.ssh' '{at}/own/ssh'"),
    ] {
        assert!(!works(&shield, &command)?, "{command}");
    }
    Ok(())
}

#[test]
fn what_it_writes_cannot_be_run() -> TestResult {
    let home = Home::new("exec")?;
    let copy = home.0.join("own/trellis-comp");
    let command = format!("cp /usr/bin/true '{0}' && '{0}'", copy.display());
    assert!(!works(&home.shield(), &command)?);
    assert!(Command::new(&copy).status()?.success(), "it was copied");
    Ok(())
}

#[test]
fn a_grant_that_opens_a_private_place_is_refused() -> TestResult {
    let home = Home::new("grant")?;
    std::os::unix::fs::symlink(home.0.join(".ssh"), home.0.join("keys"))?;
    let outside = home.0.with_extension("outside");
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside)?;
    std::fs::remove_dir_all(home.0.join(".aws"))?;
    std::os::unix::fs::symlink(&outside, home.0.join(".aws"))?;
    let refused = |path: PathBuf| {
        let mut all = vec![home.shield(); 4];
        for (at, shield) in all.iter_mut().enumerate() {
            let list = match at {
                0 => &mut shield.run,
                1 => &mut shield.read,
                2 => &mut shield.write,
                _ => &mut shield.sockets,
            };
            list.push(path.clone());
        }
        all.iter().all(|shield| shield.start(|| ()).is_err())
    };
    for place in [
        "/".into(),
        home.0.clone(),
        home.0.join(".config"),
        home.0.join(".ssh/id"),
        home.0.join("keys"),
        home.0.join("own/../.gnupg"),
        home.0.join("nothing/../fine"),
        PathBuf::from("own"),
        outside.clone(),
    ] {
        assert!(refused(place.clone()), "{}", place.display());
    }
    assert!(!refused(home.0.join(".config/fontconfig")));
    std::fs::remove_dir_all(outside)?;
    Ok(())
}

/// Else a program could put a link there, and the next one started would be granted its target.
#[test]
fn a_grant_in_a_place_that_may_be_written_is_refused() -> TestResult {
    let home = Home::new("nested")?;
    std::fs::create_dir_all(home.0.join("own/next"))?;
    let mut shield = home.shield();
    shield.read.push(home.0.join("own/next"));
    assert!(shield.start(|| ()).is_err());
    shield.read.clear();
    shield.write.push(home.0.join("own/next"));
    assert!(shield.start(|| ()).is_err());
    Ok(())
}

#[test]
fn only_granted_sockets_answer() -> TestResult {
    let home = Home::new("socket")?;
    let (open, closed) = (home.0.join("open"), home.0.join("closed"));
    let _listeners = (UnixListener::bind(&open)?, UnixListener::bind(&closed)?);
    let name = format!("trellis-shield-{}", std::process::id());
    let hidden = SocketAddr::from_abstract_name(&name)?;
    let _listener = UnixListener::bind_addr(&hidden)?;
    let shield = Shield {
        sockets: vec![open.clone()],
        ..home.shield()
    };
    let (reached, held) = shield.start(|| {
        (
            UnixStream::connect(&open).is_ok(),
            UnixStream::connect(&closed).is_ok(),
            UnixStream::connect_addr(&hidden).is_ok(),
        )
    })?;
    assert!(reached.0);
    if held == Held::Everything {
        assert!(!reached.1 && !reached.2, "{reached:?}");
    }
    assert!(UnixStream::connect(&closed).is_ok(), "we still can");
    Ok(())
}

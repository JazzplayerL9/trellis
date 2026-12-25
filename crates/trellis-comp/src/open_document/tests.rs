//! Where, what and with what, on real files in a temporary home.

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Home {
    fn new(name: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("trellis-open-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Projects/app"))?;
        let home = Self(dir.canonicalize()?);
        for folder in ["", "Projects", "Projects/app"] {
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(home.0.join(folder), mode)?;
        }
        Ok(home)
    }

    fn write(&self, path: &str, content: &[u8]) -> std::io::Result<PathBuf> {
        let path = self.0.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        Ok(path)
    }

    fn find(&self, asked: &str) -> Result<Found, ActionErrorCode> {
        place::find(&self.0, asked).map_err(|e| e.code)
    }

    /// Whether `asked` may be opened as far as place and kind go.
    fn opens(&self, asked: &str) -> bool {
        self.find(asked).is_ok_and(|found| kind::of(&found).is_ok())
    }
}

#[test]
fn only_files_really_inside_a_trusted_folder() -> TestResult {
    let home = Home::new("place")?;
    let note = home.write("Projects/app/note.txt", b"hi")?;
    let secret = home.write("secret.txt", b"secret")?;
    let at = |path: &str| home.0.join(path);
    assert_eq!(
        home.find("~/Projects/app/note.txt")
            .map(|f| f.path().to_owned()),
        Ok(note.clone())
    );
    assert!(home.opens(&note.to_string_lossy()));

    // A link inside to inside is resolved; the application gets the real path.
    symlink("app/note.txt", at("Projects/here.txt"))?;
    assert_eq!(
        home.find("~/Projects/here.txt")
            .map(|f| f.path().to_owned()),
        Ok(note)
    );
    // Links out: the file, a folder on the way, and a chain.
    symlink(&secret, at("Projects/out.txt"))?;
    symlink(&home.0, at("Projects/up"))?;
    symlink("out.txt", at("Projects/chain.txt"))?;
    home.write("ProjectsOther/x.txt", b"x")?;
    home.write("Google Drive/x.txt", b"x")?;
    home.write("Projects/Google Drive/x.txt", b"x")?;
    home.write("Projects/app/.env.txt", b"KEY=1")?;
    home.write("Projects/.git/x.txt", b"x")?;
    home.write("Projects/new\nline.txt", b"x")?;
    symlink("new\nline.txt", at("Projects/plain.txt"))?;
    std::fs::create_dir(at("Projects/folder.txt"))?;
    std::fs::hard_link(&secret, at("Projects/hard.txt"))?;
    let refused = [
        "~/Projects/../secret.txt",
        "~/Projects/app/../app/note.txt",
        "~/secret.txt",
        "~/ProjectsOther/x.txt",
        "~/Google Drive/x.txt",
        "~/Projects/folder.txt",
        "~/Projects/hard.txt",
        "~/Projects",
        "Projects/app/note.txt",
        "file:///etc/hostname",
        "/etc/hostname",
        "",
    ];
    for asked in refused {
        assert_eq!(
            home.find(asked).err(),
            Some(ActionErrorCode::Invalid),
            "{asked}"
        );
    }
    // One answer, whether there is something or not: outside, hidden, or behind a link that
    // leads out.
    let told = |asked: &str| place::find(&home.0, asked).err();
    assert_eq!(told("~/secret.txt"), told("~/absent.txt"));
    symlink(at("absent.txt"), at("Projects/dangling.txt"))?;
    symlink("app/.env.txt", at("Projects/env.txt"))?;
    let missing = told("~/Projects/no.txt");
    assert_eq!(
        missing.as_ref().map(|e| e.code),
        Some(ActionErrorCode::NotFound)
    );
    for asked in [
        "~/Projects/out.txt",
        "~/Projects/dangling.txt",
        "~/Projects/chain.txt",
        "~/Projects/up/secret.txt",
        "~/Projects/up/absent.txt",
        "~/Projects/env.txt",
        "~/Projects/app/.env.txt",
        "~/Projects/app/.absent.txt",
        "~/Projects/.git",
        "~/Projects/.git/x.txt",
        "~/Projects/Google Drive/x.txt",
        "~/Projects/plain.txt",
    ] {
        assert_eq!(told(asked), missing, "{asked}");
    }
    Ok(())
}

#[test]
fn a_fifo_does_not_hang() -> TestResult {
    let home = Home::new("fifo")?;
    let made = std::process::Command::new("mkfifo")
        .arg(home.0.join("Projects/pipe.txt"))
        .status()?;
    assert!(made.success());
    assert_eq!(
        home.find("~/Projects/pipe.txt").err(),
        Some(ActionErrorCode::Invalid)
    );
    Ok(())
}

#[test]
fn a_trusted_folder_that_is_a_link_or_open_to_others_is_not_trusted() -> TestResult {
    let home = Home::new("root")?;
    home.write("Google Drive/x.txt", b"x")?;
    symlink("Google Drive", home.0.join(WORKSPACE_FOLDER))?;
    assert_eq!(
        home.find("~/TrellisWorkspace/x.txt").err(),
        Some(ActionErrorCode::Invalid)
    );
    let told = place::find(&home.0, "~/TrellisWorkspace/x.txt").map_err(|e| e.message);
    assert!(
        told.is_err_and(|why| why.contains("nothing in it")),
        "the folder"
    );
    home.write("Projects/x.txt", b"x")?;
    assert!(home.find("~/Projects/x.txt").is_ok());
    let shared = std::fs::Permissions::from_mode(0o777);
    std::fs::set_permissions(home.0.join("Projects"), shared)?;
    assert_eq!(
        home.find("~/Projects/x.txt").err(),
        Some(ActionErrorCode::Invalid)
    );
    Ok(())
}

#[test]
fn a_file_that_was_replaced_or_changed_is_noticed() -> TestResult {
    let home = Home::new("swap")?;
    let path = home.write("Projects/a.txt", b"one")?;
    let find = || home.find("~/Projects/a.txt").map_err(|c| format!("{c:?}"));
    let found = find()?;
    assert!(found.is_still_there());
    std::fs::write(&path, b"three")?;
    assert!(!found.is_still_there(), "changed");

    let found = find()?;
    std::fs::rename(home.write("Projects/b.txt", b"three")?, &path)?;
    assert!(!found.is_still_there(), "another file");

    let found = find()?;
    std::fs::rename(&path, home.0.join("Projects/c.txt"))?;
    symlink("c.txt", &path)?;
    assert!(!found.is_still_there(), "a link to the same one");

    // The file itself is untouched here, but its folder is now reached through a link.
    home.write("Projects/app/a.txt", b"one")?;
    let found = home
        .find("~/Projects/app/a.txt")
        .map_err(|c| format!("{c:?}"))?;
    std::fs::rename(home.0.join("Projects/app"), home.0.join("Projects/moved"))?;
    symlink("moved", home.0.join("Projects/app"))?;
    assert!(!found.is_still_there(), "a link on the way");
    Ok(())
}

#[test]
fn only_documents_by_name_and_content() -> TestResult {
    let home = Home::new("kind")?;
    for (name, content, opens) in [
        ("a.txt", &b"hi"[..], true),
        ("A.TXT", b"hi", true),
        ("a.md", b"# hi", true),
        ("a.pdf", b"%PDF-1.4", true),
        ("a.png", b"\x89PNG\r\n\x1a\n", true),
        // The content is something else.
        ("b.txt", b"#!/bin/sh\nid", false),
        ("b.pdf", b"#!/bin/sh\nid", false),
        ("b.png", b"<svg onload=x>", false),
        ("b.md", b"# x\n<script>x</script>", false),
        (
            "c.txt",
            b"[Desktop Entry]\nType=Application\nExec=sh",
            false,
        ),
        ("c.log", b"GET /?q=<script>x</script>", false),
        ("d.txt", b"[x](&#106;avascript:x)", false),
        ("a.csv", b"a,b\n1,-2\n", true),
        ("b.csv", b"a,b\n1,=2\n", false),
        ("b.tsv", b"a\t@x", false),
        ("c.csv", b"<iframe src=x>", false),
        // The name is.
        ("a.sh", b"hi", false),
        ("a.py", b"hi", false),
        ("a.rs", b"hi", false),
        ("a.desktop", b"hi", false),
        ("a.html", b"hi", false),
        ("a.svg", b"hi", false),
        ("a.odt", b"PK\x03\x04", false),
        ("a.docm", b"PK\x03\x04", false),
        ("a.ipynb", b"{}", false),
        ("a.txt.sh", b"hi", false),
        ("Makefile", b"hi", false),
        ("txt", b"hi", false),
        ("CMakeLists.txt", b"project(x)", false),
    ] {
        home.write(&format!("Projects/{name}"), content)?;
        assert_eq!(home.opens(&format!("~/Projects/{name}")), opens, "{name}");
    }
    let run = home.write("Projects/run.txt", b"hi")?;
    std::fs::set_permissions(run, std::fs::Permissions::from_mode(0o755))?;
    assert!(!home.opens("~/Projects/run.txt"), "executable");
    home.write("Projects/big.md", &b"a".repeat(1024 * 1024 + 1))?;
    assert!(!home.opens("~/Projects/big.md"), "not searched to its end");
    home.write("Projects/big.log", &b"a".repeat(1024 * 1024 + 1))?;
    assert!(!home.opens("~/Projects/big.log"));
    let mut long = b"a".repeat(1024 * 1024);
    home.write("Projects/long.log", &long)?;
    assert!(home.opens("~/Projects/long.log"));
    if let Some(last) = long.last_mut() {
        *last = 0x1b;
    }
    home.write("Projects/long.log", &long)?;
    assert!(!home.opens("~/Projects/long.log"), "all of it is read");
    // Sparse: no space is used.
    let pdf = std::fs::File::options()
        .write(true)
        .open(home.write("Projects/huge.pdf", b"%PDF-1.4")?)?;
    pdf.set_len(place::MAX_DOCUMENT_BYTES)?;
    assert!(home.opens("~/Projects/huge.pdf"));
    pdf.set_len(place::MAX_DOCUMENT_BYTES + 1)?;
    assert!(!home.opens("~/Projects/huge.pdf"));
    Ok(())
}

#[test]
fn the_default_application_gets_the_file_as_one_argument() -> TestResult {
    let home = Home::new("handler")?;
    let entry = |id: &str, more: &str| {
        let text = format!("[Desktop Entry]\nType=Application\nName={id}\n{more}\n");
        home.write(&format!("apps/{id}.desktop"), text.as_bytes())
    };
    entry("path", "Exec=viewer --new %f")?;
    entry("url", "Exec=viewer %U")?;
    entry("none", "Exec=viewer --about")?;
    entry("hidden", "NoDisplay=true\nExec=viewer %f")?;
    home.write(
        "apps/mimeinfo.cache",
        b"[MIME Cache]\ntext/plain=url.desktop;\nimage/png=none.desktop;hidden.desktop;path.desktop;\n",
    )?;
    let list = |text: &str| home.write("config/mimeapps.list", text.as_bytes());
    let handlers = Handlers::new(&[home.0.join("config")], vec![home.0.join("apps")]);
    let file = Path::new("/p/a b;$(id) %f \u{e9}.txt");
    let argv = |mimes: &[&str]| handlers.for_file(mimes, file).map(|app| app.argv);
    let path = Some(vec![
        "viewer".to_owned(),
        "--new".to_owned(),
        file.display().to_string(),
    ]);
    let url = Some(vec![
        "viewer".to_owned(),
        "file:///p/a%20b%3B%24%28id%29%20%25f%20%C3%A9.txt".to_owned(),
    ]);

    assert_eq!(argv(&["text/plain"]), url, "from the cache");
    assert_eq!(argv(&["image/png"]), path, "the first that can open files");
    assert_eq!(argv(&["text/markdown", "text/plain"]), url, "falls back");
    assert_eq!(argv(&["application/pdf"]), None);
    list("[Default Applications]\ntext/plain=absent.desktop;path.desktop\n")?;
    assert_eq!(argv(&["text/plain"]), path, "the user's default");
    list(
        "[Added Associations]\ntext/plain=path.desktop;\n[Removed Associations]\ntext/plain=path.desktop;\n",
    )?;
    assert_eq!(argv(&["text/plain"]), url, "removed");
    list("[Default Applications]\ntext/plain=../../evil.desktop\n")?;
    assert_eq!(argv(&["text/plain"]), url, "an id is not a path");
    Ok(())
}

#[test]
fn the_workspace_is_made_once_and_private() -> TestResult {
    let home = Home::new("workspace")?;
    create_workspace(&home.0);
    let path = home.0.join(WORKSPACE_FOLDER);
    assert_eq!(
        std::fs::metadata(&path)?.permissions().mode() & 0o777,
        0o700
    );
    home.write("TrellisWorkspace/a.txt", b"hi")?;
    create_workspace(&home.0);
    assert!(home.opens("~/TrellisWorkspace/a.txt"));
    Ok(())
}

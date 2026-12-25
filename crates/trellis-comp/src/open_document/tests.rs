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

    /// Finds a document, not a folder, in a trusted folder.
    fn trusted(&self, asked: &str) -> Result<Found, ActionErrorCode> {
        self.find(asked).and_then(|found| {
            if found.is_folder() || found.place() != DocumentPlace::Trusted {
                Err(ActionErrorCode::Invalid)
            } else {
                Ok(found)
            }
        })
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
    home.write("Projects/app/.env.txt", b"KEY=1")?;
    home.write("Projects/.git/x.txt", b"x")?;
    home.write("Projects/new\nline.txt", b"x")?;
    symlink("new\nline.txt", at("Projects/plain.txt"))?;
    std::fs::create_dir(at("Projects/folder.txt"))?;
    std::fs::hard_link(&secret, at("Projects/hard.txt"))?;
    let refused = [
        "~/Projects/../secret.txt",
        "~/Projects/app/../app/note.txt",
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
            home.trusted(asked).err(),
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
    // Out and back in again, and a hidden name for a document that may be opened.
    symlink("../Projects/app/note.txt", at("Projects/back.txt"))?;
    symlink("app/note.txt", at("Projects/.hidden.txt"))?;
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
        "~/Projects/plain.txt",
        "~/Projects/back.txt",
        "~/Projects/.hidden.txt",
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
        ("b.csv", b"a,b\n1,=2\n", true),
        ("b.tsv", b"a\t@x", true),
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
        ("a.docx", b"PK\x03\x04", false),
        ("a.doc", b"PK\x03\x04", false),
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

/// An archive with these uncompressed entries, as office programs write them.
fn archive(entries: &[(&str, &str)]) -> Vec<u8> {
    let (mut out, mut directory) = (Vec::new(), Vec::new());
    let two = |n: usize| u16::try_from(n).unwrap_or(u16::MAX).to_le_bytes();
    let four = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes();
    for (name, content) in entries {
        let at = out.len();
        // Version, flags, method, time, date and checksum do not matter here.
        out.extend(b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0\0\0\0\0");
        out.extend([four(content.len()), four(content.len())].concat());
        out.extend([two(name.len()), two(0)].concat());
        out.extend(name.bytes().chain(content.bytes()));
        directory.extend(b"PK\x01\x02\x14\0\x14\0\0\0\0\0\0\0\0\0\0\0\0\0");
        directory.extend([four(content.len()), four(content.len())].concat());
        directory.extend([two(name.len()), two(0), two(0), two(0), two(0)].concat());
        directory.extend([four(0), four(at)].concat());
        directory.extend(name.bytes());
    }
    let at = out.len();
    out.extend(&directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([two(entries.len()), two(entries.len())].concat());
    out.extend([four(directory.len()), four(at)].concat());
    out.extend(two(0));
    out
}

const TYPES: (&str, &str) = ("[Content_Types].xml", "<Types/>");
const ODT: (&str, &str) = ("mimetype", "application/vnd.oasis.opendocument.text");

#[test]
fn what_an_application_may_run_part_of_is_told() -> TestResult {
    use DocumentRisk::{Formulas, None as Plain, Office, OldOffice, RemotePictures};
    let home = Home::new("risk")?;
    let old = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1....";
    let word = archive(&[TYPES, ("word/document.xml", "<w/>")]);
    for (name, content, risk) in [
        ("a.txt", &b"=1"[..], Plain),
        ("a.csv", b"1,2", Plain),
        ("b.csv", b"1,=2", Formulas),
        ("b.tsv", b"1\t=2", Formulas),
        ("c.csv", b"![](https://e.org),=2", Formulas),
        ("c.md", b"![](a.png) [x](https://e.org)", Plain),
        ("d.md", b"![x][R]\n\n[R]: HTTPS://e.org", RemotePictures),
        ("d.csv", b"1,<IMG SRC='//e.org/a'>", RemotePictures),
        ("d.log", b"![](//e.org)", RemotePictures),
        ("a.docx", &word, Office),
        (
            "a.xlsx",
            &archive(&[TYPES, ("xl/workbook.xml", "<w/>")]),
            Office,
        ),
        (
            "a.pptx",
            &archive(&[TYPES, ("ppt/presentation.xml", "<w/>")]),
            Office,
        ),
        ("a.odt", &archive(&[ODT, ("content.xml", "<o/>")]), Office),
        ("a.doc", old, OldOffice),
        ("a.xls", old, OldOffice),
        ("a.ppt", old, OldOffice),
    ] {
        home.write(&format!("Projects/{name}"), content)?;
        let found = home.find(&format!("~/Projects/{name}"));
        let found = found.map_err(|c| format!("{name}: {c:?}"))?;
        assert_eq!(kind::of(&found).map(|(_, risk)| risk), Ok(risk), "{name}");
    }
    Ok(())
}

#[test]
fn office_files_with_macros_or_in_disguise_are_refused() -> TestResult {
    let home = Home::new("office")?;
    let word = ("word/document.xml", "<w/>");
    let good = archive(&[TYPES, word]);
    let with = |extra: &str| archive(&[TYPES, word, (extra, "x")]);
    let template = (
        "mimetype",
        "application/vnd.oasis.opendocument.text-template",
    );
    let mut cut = good.clone();
    cut.truncate(good.len() - 1);
    let mut longer = good.clone();
    longer.push(b'x');
    let shifted = [&b"PK\x03\x04"[..], &good].concat();
    // A second list of parts just before the end record: some programs would read that one.
    let (before, end) = good.split_at(good.len() - 22);
    let between = [before, b"PK\x01\x02", end].concat();
    let cases = [
        ("a.docm", good.clone()),
        ("a.xlsb", good.clone()),
        ("a.docx", with("word/vbaProject.bin")),
        ("b.docx", with("word\\VBAPROJECT.BIN")),
        ("c.docx", with("xl/macrosheets/sheet1.xml")),
        ("d.docx", with("word/activeX/activeX1.xml")),
        ("e.docx", archive(&[word])),
        ("f.docx", archive(&[TYPES, ("xl/workbook.xml", "<w/>")])),
        ("g.docx", cut),
        ("h.docx", longer),
        ("i.docx", shifted),
        ("i2.docx", between),
        ("j.odt", good.clone()),
        ("k.docx", archive(&[ODT, ("content.xml", "<o/>")])),
        (
            "l.odt",
            archive(&[ODT, ("content.xml", "<o/>"), ("Basic/Standard/M.xml", "x")]),
        ),
        (
            "m.odt",
            archive(&[ODT, ("content.xml", "<o/>"), ("Scripts/python/m.py", "x")]),
        ),
        ("n.odt", archive(&[template, ("content.xml", "<o/>")])),
        ("o.ods", archive(&[ODT, ("content.xml", "<o/>")])),
        ("p.odt", archive(&[ODT])),
    ];
    for (name, content) in cases {
        home.write(&format!("Projects/{name}"), &content)?;
        assert!(!home.opens(&format!("~/Projects/{name}")), "{name}");
    }
    // The old formats: a directory entry with a name macros are kept under, wherever it is.
    let old = |at: usize, name: &str| {
        let mut file = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1".to_vec();
        file.resize(at, b'x');
        file.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        file.resize(at + 200, 0);
        file
    };
    for (name, content) in [
        ("q.doc", old(512, "Macros")),
        ("q.xls", old(1024 * 1024 + 128, "_VBA_PROJECT_CUR")),
        ("q.ppt", old(640, "_vba_project")),
    ] {
        home.write(&format!("Projects/{name}"), &content)?;
    }
    // The reason is the right one: there is no asking for these.
    for name in ["a.docm", "q.doc", "q.xls", "q.ppt"] {
        let found = place::find(&home.0, &format!("~/Projects/{name}"))?;
        let why = kind::of(&found).err().map(|e| e.message);
        assert!(
            why.is_some_and(|why| why.contains("not even with permission")),
            "{name}"
        );
    }
    // Not such an entry: the word in the text, or a longer name.
    for (at, name) in [(514, "Macros"), (512, "Macros and more")] {
        home.write("Projects/r.doc", &old(at, name))?;
        assert!(home.opens("~/Projects/r.doc"), "{name} at {at}");
    }
    home.write("Projects/z.docx", &good)?;
    assert!(home.opens("~/Projects/z.docx"));
    Ok(())
}

fn ask(path: &str, with: Option<(&str, &[&str])>) -> OpenRequest {
    OpenRequest {
        path: path.to_owned(),
        app: with.map(|(app, _)| app.to_owned()),
        options: with
            .map(|(_, options)| options.iter().map(|o| (*o).to_owned()).collect())
            .unwrap_or_default(),
    }
}

/// Applications of the list and one that is not, as desktop files.
fn known_apps(home: &Home) -> std::io::Result<Handlers> {
    for (id, exec) in [
        ("foot", "foot"),
        ("org.kde.dolphin", "dolphin %u"),
        ("org.kde.gwenview", "gwenview %U"),
        ("kitty", "kitty --config=/tmp/x"),
        ("viewer", "viewer %f"),
    ] {
        let text = format!("[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\n");
        home.write(&format!("apps/{id}.desktop"), text.as_bytes())?;
    }
    home.write(
        "apps/mimeinfo.cache",
        b"[MIME Cache]\ntext/plain=viewer.desktop;\nimage/png=viewer.desktop;\n",
    )?;
    Ok(Handlers::new(&[], vec![home.0.join("apps")]))
}

/// Everything that is not opened outside the trusted folders gets the very same answer.
#[test]
fn elsewhere_every_refusal_is_the_same() -> TestResult {
    let home = Home::new("elsewhere")?;
    let handlers = known_apps(&home)?;
    let at = |path: &str| home.0.join(path);
    home.write("Documents/a.txt", b"hi")?;
    for name in [
        ".ssh/a.txt",
        ".config/a.txt",
        "Documents/.a.txt",
        "Documents/passwords.txt",
        "Documents/My Pass-Word list.md",
        "Documents/API_KEY.txt",
        "Secret things/a.txt",
        "state/trellis/a.txt",
        "Documents/a.sh",
        "Documents/a.desktop",
        "Documents/a.docm",
        "Documents/a.svg",
    ] {
        home.write(name, b"hi")?;
    }
    home.write("Documents/script.txt", b"#!/bin/sh\nid")?;
    home.write("Documents/no-application.pdf", b"%PDF-1.4")?;
    let run = home.write("Documents/run.txt", b"hi")?;
    std::fs::set_permissions(run, std::fs::Permissions::from_mode(0o755))?;
    std::fs::hard_link(at("Documents/run.txt"), at("Documents/hard.txt"))?;
    symlink("passwords.txt", at("Documents/harmless.txt"))?;
    symlink("/etc/hostname", at("Documents/out.txt"))?;
    symlink("../.ssh", at("Documents/keys"))?;
    let told = |asked: &OpenRequest| prepare(&home.0, &handlers, asked).err();
    let absent = told(&ask("~/Documents/absent.txt", None));
    assert_eq!(absent, Some(unavailable()));
    for path in [
        "~/.ssh/a.txt",
        "~/.config/a.txt",
        "~/.absent/a.txt",
        "~/Documents/.a.txt",
        "~/Documents/passwords.txt",
        "~/Documents/My Pass-Word list.md",
        "~/Documents/API_KEY.txt",
        "~/Secret things/a.txt",
        "~/state/trellis/a.txt",
        "~/Documents/a.sh",
        "~/Documents/a.desktop",
        "~/Documents/a.docm",
        "~/Documents/a.svg",
        "~/Documents/script.txt",
        "~/Documents/no-application.pdf",
        "~/Documents/run.txt",
        "~/Documents/hard.txt",
        "~/Documents/harmless.txt",
        "~/Documents/out.txt",
        "~/Documents/keys/a.txt",
        "~/Documents",
    ] {
        assert_eq!(told(&ask(path, None)), absent, "{path}");
    }
    let foot: Option<(&str, &[&str])> = Some(("foot", &[]));
    for path in [
        "~/.ssh",
        "~/.absent",
        "~/absent",
        "~/Documents/keys",
        "~/Secret things",
        "~/state/trellis",
        "~/Documents/a.txt",
    ] {
        assert_eq!(told(&ask(path, foot)), absent, "{path}");
    }
    // Outside the home folder nothing is looked at.
    let outside = told(&ask("/etc/hostname", None));
    assert_eq!(
        outside.as_ref().map(|e| e.code),
        Some(ActionErrorCode::Invalid)
    );
    assert_eq!(outside, told(&ask("/etc/absent", None)));
    assert_eq!(outside, told(&ask("/etc", foot)));
    Ok(())
}

#[test]
fn where_something_is_decides_how_it_is_asked_about() -> TestResult {
    let home = Home::new("where")?;
    let handlers = known_apps(&home)?;
    let at = |path: &str| home.0.join(path);
    for path in [
        "Projects/a.txt",
        "Documents/a.txt",
        "Google Drive/a.txt",
        "Projects/My Drive/a.txt",
        "Cloud/Nextcloud (work)/a.txt",
        "Shared/deep/er/a.txt",
        "Projects/shared/x/a.txt",
        "Projects/token/a.txt",
    ] {
        home.write(path, b"hi")?;
    }
    std::fs::create_dir(at("Shared/.stfolder"))?;
    home.write("Projects/shared/.dropbox", b"")?;
    symlink("Projects/a.txt", at("link.txt"))?;
    symlink("Google Drive", at("Work"))?;
    let place = |path: &str, with| {
        prepare(&home.0, &handlers, &ask(path, with)).map(|opening| opening.describe())
    };
    let foot: Option<(&str, &[&str])> = Some(("foot", &[]));
    for (path, with, want) in [
        ("~/Projects/a.txt", None, DocumentPlace::Trusted),
        ("~/Projects/token/a.txt", None, DocumentPlace::Trusted),
        ("~/link.txt", None, DocumentPlace::Trusted),
        ("~/Projects", foot, DocumentPlace::Trusted),
        ("~/Documents/a.txt", None, DocumentPlace::Home),
        ("~/Documents", foot, DocumentPlace::Home),
        ("~/", foot, DocumentPlace::Home),
        ("~/Google Drive/a.txt", None, DocumentPlace::Synced),
        ("~/Work/a.txt", None, DocumentPlace::Synced),
        ("~/Work", foot, DocumentPlace::Synced),
        ("~/Projects/My Drive/a.txt", None, DocumentPlace::Synced),
        (
            "~/Cloud/Nextcloud (work)/a.txt",
            None,
            DocumentPlace::Synced,
        ),
        ("~/Shared/deep/er/a.txt", None, DocumentPlace::Synced),
        ("~/Shared", foot, DocumentPlace::Synced),
        ("~/Projects/shared/x/a.txt", None, DocumentPlace::Synced),
    ] {
        let found = place(path, with)?;
        assert_eq!(found.place, want, "{path}");
        // Asked for by what it was found as, it is the same again.
        let again = prepare(&home.0, &handlers, &found.request())?;
        assert_eq!(again.describe(), found, "{path}");
    }
    let whole = place("~/", foot)?;
    assert_eq!(Path::new(&whole.path), home.0, "no slash at the end");
    Ok(())
}

#[test]
fn only_listed_applications_with_listed_options() -> TestResult {
    let home = Home::new("known")?;
    let handlers = known_apps(&home)?;
    home.write("Pictures/a b.png", b"\x89PNG\r\n\x1a\n")?;
    home.write("Pictures/a.txt", b"hi")?;
    let real = home.0.join("Pictures").display().to_string();
    let opened = |path: &str, app: &str, options: &[&str]| {
        prepare(&home.0, &handlers, &ask(path, Some((app, options))))
            .map(|opening| (opening.app.argv, opening.how, opening.own_window))
    };
    let folder = "~/Pictures";
    let words = |all: &[&str]| all.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let in_folder = format!("--working-directory={real}");
    assert_eq!(
        opened(folder, "foot", &["--maximized"])?,
        (
            words(&["foot", "--maximized", &in_folder]),
            OpenAs::Shell,
            true
        )
    );
    assert_eq!(
        opened(folder, "org.kde.dolphin", &[])?,
        (
            words(&["dolphin", "--new-window", &real]),
            OpenAs::Folder,
            true
        )
    );
    let picture = format!("{real}/a b.png");
    assert_eq!(
        opened("~/Pictures/a b.png", "org.kde.gwenview", &["--fullscreen"])?,
        (
            words(&["gwenview", "--fullscreen", &picture]),
            OpenAs::Chosen,
            false
        )
    );
    let code =
        |path: &str, app: &str, options: &[&str]| opened(path, app, options).err().map(|e| e.code);
    let (unsupported, absent) = (
        Some(ActionErrorCode::Unsupported),
        Some(ActionErrorCode::NotFound),
    );
    assert_eq!(code(folder, "foot", &["--hold"]), unsupported);
    assert_eq!(code(folder, "foot", &["-e", "sh"]), unsupported);
    assert_eq!(code(folder, "viewer", &[]), unsupported, "not on the list");
    assert_eq!(code(folder, "kitty", &[]), absent, "another command line");
    // Only pictures for the picture viewer, and no documents for a terminal.
    assert_eq!(code("~/Pictures/a.txt", "org.kde.gwenview", &[]), absent);
    assert_eq!(code("~/Pictures/a b.png", "foot", &[]), absent);
    // Options without an application are nobody's.
    let odd = OpenRequest {
        options: words(&["--maximized"]),
        ..ask("~/Pictures/a.txt", None)
    };
    assert_eq!(
        prepare(&home.0, &handlers, &odd).err().map(|e| e.code),
        Some(ActionErrorCode::Invalid)
    );
    Ok(())
}

/// A folder stays the same while files come and go in it, but not if it is another one.
#[test]
fn a_folder_that_was_swapped_is_noticed() -> TestResult {
    let home = Home::new("folder-swap")?;
    home.write("Documents/x/a.txt", b"hi")?;
    let found = home.find("~/Documents/x").map_err(|c| format!("{c:?}"))?;
    let stamp = found.stamp();
    home.write("Documents/x/b.txt", b"hi")?;
    assert!(found.is_still_there());
    std::fs::rename(home.0.join("Documents/x"), home.0.join("Documents/y"))?;
    assert!(!found.is_still_there());
    std::fs::create_dir(home.0.join("Documents/x"))?;
    assert!(!found.is_still_there());
    let now = home.find("~/Documents/x").map_err(|c| format!("{c:?}"))?;
    assert_ne!(now.stamp(), stamp);
    Ok(())
}

/// What was allowed for a folder is bound to that folder, not to its name.
#[test]
fn a_document_says_which_folder_it_is_in() -> TestResult {
    let home = Home::new("in-folder")?;
    let folder_of = |path: &str| {
        home.find(path)
            .map(|found| found.folder_stamp())
            .map_err(|c| format!("{c:?}"))
    };
    home.write("Documents/x/a.txt", b"hi")?;
    let first = folder_of("~/Documents/x/a.txt")?;
    assert_eq!(folder_of("~/Documents/x")?, first, "the folder itself");
    home.write("Documents/x/b.txt", b"other")?;
    assert_eq!(folder_of("~/Documents/x/b.txt")?, first);
    assert_ne!(folder_of("~/Documents")?, first);
    // The very same file in another folder of that name, first with the old one still there,
    // then with its number free again.
    let (x, y) = (home.0.join("Documents/x"), home.0.join("Documents/y"));
    std::fs::rename(&x, &y)?;
    std::fs::create_dir(&x)?;
    std::fs::rename(y.join("a.txt"), x.join("a.txt"))?;
    let second = folder_of("~/Documents/x/a.txt")?;
    assert_ne!(second, first);
    std::fs::remove_dir_all(&x)?;
    home.write("Documents/x/a.txt", b"hi")?;
    assert_ne!(folder_of("~/Documents/x/a.txt")?, second);
    // Directly in the home folder and in a trusted one.
    home.write("a.txt", b"hi")?;
    home.write("Projects/a.txt", b"hi")?;
    assert_eq!(folder_of("~/a.txt")?, folder_of("~/")?);
    assert_eq!(folder_of("~/Projects/a.txt")?, folder_of("~/Projects")?);
    Ok(())
}

/// A file system may give a new folder the number of the one that is gone (this one may not, so
/// it cannot be tried out here). When it was made tells them apart.
#[test]
fn a_folder_is_known_by_its_birth_and_the_supervisor_is_told() -> TestResult {
    let home = Home::new("born")?;
    let handlers = known_apps(&home)?;
    home.write("Documents/a.txt", b"hi")?;
    let folder = home.find("~/Documents").map_err(|c| format!("{c:?}"))?;
    if let Ok(born) = std::fs::metadata(home.0.join("Documents"))?.created() {
        let born = born.duration_since(std::time::UNIX_EPOCH)?;
        let end = format!(":{}.{}", born.as_secs(), born.subsec_nanos());
        assert!(folder.folder_stamp().ends_with(&end), "{end}");
    }
    for (path, with) in [
        ("~/Documents/a.txt", None),
        ("~/Documents", Some(("foot", &[][..]))),
    ] {
        let told = prepare(&home.0, &handlers, &ask(path, with))?.describe();
        assert_eq!(told.folder_stamp, folder.folder_stamp(), "{path}");
        assert!(told.chat_scope().is_some());
    }
    Ok(())
}

#[test]
fn a_folder_on_a_cloud_mount_or_left_by_insync_counts_as_synced() -> TestResult {
    let home = Home::new("mounted")?;
    let mounts = format!(
        "22 1 0:20 / / rw - ext4 /dev/sda1 rw\n\
         33 22 0:33 / {}/Files rw - fuse.rclone gdrive: rw\n",
        home.0.display()
    );
    let synced = |path: &str| place::is_synced(&home.0, Path::new(path), &mounts);
    assert!(synced("Files/a.txt") && synced("Files"));
    assert!(!synced("Documents/a.txt"));
    // Settings in the home folder say nothing; what Insync leaves in a folder does.
    std::fs::create_dir(home.0.join(".dropbox"))?;
    assert!(!synced("Documents/a.txt"));
    std::fs::create_dir_all(home.0.join("Papers/.insync-trash"))?;
    std::fs::create_dir_all(home.0.join("Letters/.tmp.drivedownload"))?;
    assert!(synced("Papers/a.txt") && synced("Letters/deep/a.txt"));
    std::fs::create_dir(home.0.join(".stfolder"))?;
    assert!(synced("Documents/a.txt"), "all of the home folder");
    Ok(())
}

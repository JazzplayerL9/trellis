//! Autostart planning tests, using the real-world files from the author's laptop (KDE before
//! Trellis) as fixtures written into a private temp dir.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> std::io::Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "trellis-autostart-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn write(&self, rel: &str, contents: &str) -> std::io::Result<PathBuf> {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, contents)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const USER_FILES: &[(&str, &str)] = &[
    (
        "insync.desktop",
        "[Desktop Entry]\nType=Application\nName=Insync\nExec=insync start --no-daemon\nTryExec=insync\nTerminal=false\n",
    ),
    (
        "org.keepassxc.KeePassXC.desktop",
        "[Desktop Entry]\nName=KeePassXC\nName[de]=KeePassXC DE\nExec=keepassxc\nTryExec=keepassxc\nTerminal=false\nType=Application\nX-GNOME-Autostart-enabled=true\n",
    ),
    (
        "proton.vpn.app.gtk.desktop",
        "[Desktop Entry]\nName=Proton VPN\nExec=protonvpn-app\nTerminal=false\nType=Application\n",
    ),
];

const SYSTEM_FILES: &[(&str, &str)] = &[
    (
        "at-spi-dbus-bus.desktop",
        "[Desktop Entry]\nType=Application\nExec=/usr/lib/at-spi-bus-launcher --launch-immediately\nOnlyShowIn=GNOME;Unity;\n",
    ),
    (
        "baloo_file.desktop",
        "[Desktop Entry]\nType=Application\nExec=/usr/lib/kf6/baloo_file\nX-GNOME-Autostart-enabled=true\nOnlyShowIn=KDE;GNOME;Unity;XFCE\n",
    ),
    (
        "gnome-keyring-secrets.desktop",
        "[Desktop Entry]\nType=Application\nExec=/usr/bin/gnome-keyring-daemon --start --components=secrets\nOnlyShowIn=GNOME;Unity;MATE;Cinnamon;\n",
    ),
    (
        "nm-applet.desktop",
        "[Desktop Entry]\nExec=nm-applet\nTerminal=false\nType=Application\nNotShowIn=KDE;GNOME;\n",
    ),
    (
        "print-applet.desktop",
        "[Desktop Entry]\nExec=system-config-printer-applet\nTerminal=false\nType=Application\nNotShowIn=KDE;GNOME;Cinnamon;\n",
    ),
    (
        "xdg-user-dirs.desktop",
        "[Desktop Entry]\nType=Application\nTryExec=xdg-user-dirs-update\nExec=xdg-user-dirs-update\n",
    ),
    (
        "pam_kwallet_init.desktop",
        "[Desktop Entry]\nExec=/usr/lib/pam_kwallet_init\nType=Application\n",
    ),
    (
        "polkit-kde-authentication-agent-1.desktop",
        "[Desktop Entry]\nExec=/usr/lib/polkit-kde-authentication-agent-1\nTerminal=false\nType=Application\nOnlyShowIn=KDE;\nX-systemd-skip=true\n",
    ),
    (
        "org.kde.plasmashell.desktop",
        "[Desktop Entry]\nExec=/usr/bin/plasmashell\nType=Application\nOnlyShowIn=KDE;\n",
    ),
    (
        "xembedsniproxy.desktop",
        "[Desktop Entry]\nExec=xembedsniproxy\nType=Application\nOnlyShowIn=KDE;\n",
    ),
];

/// Programs "installed" on the fake host (everything the laptop has, minus the print applet).
fn laptop_installed(program: &str) -> bool {
    [
        "insync",
        "keepassxc",
        "protonvpn-app",
        "nm-applet",
        "xdg-user-dirs-update",
        "/usr/lib/pam_kwallet_init",
        "/usr/lib/polkit-kde-authentication-agent-1",
        "/usr/lib/at-spi-bus-launcher",
        "/usr/lib/kf6/baloo_file",
        "/usr/bin/plasmashell",
        "xembedsniproxy",
        "/usr/bin/gnome-keyring-daemon",
    ]
    .contains(&program)
}

fn laptop(tag: &str) -> std::io::Result<(Scratch, Vec<PathBuf>)> {
    let s = Scratch::new(tag)?;
    for (name, body) in USER_FILES {
        s.write(&format!("home/autostart/{name}"), body)?;
    }
    for (name, body) in SYSTEM_FILES {
        s.write(&format!("etc/autostart/{name}"), body)?;
    }
    let dirs = vec![s.0.join("home/autostart"), s.0.join("etc/autostart")];
    Ok((s, dirs))
}

fn trellis() -> Vec<String> {
    vec![crate::autostart::DESKTOP_NAME.to_owned()]
}

fn plan_with(
    dirs: &[PathBuf],
    session: &SessionConfig,
    entries: &[AutostartEntry],
) -> AutostartPlan {
    let desktops = trellis();
    plan_autostart(&PlanInputs {
        dirs,
        desktops: &desktops,
        session,
        config_entries: entries,
        is_installed: &laptop_installed,
    })
}

fn reason_for<'a>(plan: &'a AutostartPlan, id: &str) -> Option<&'a SkipReason> {
    plan.skipped.iter().find(|s| s.id == id).map(|s| &s.reason)
}

#[test]
fn the_laptop_starts_exactly_the_agent_its_apps_and_the_generic_applets() -> std::io::Result<()> {
    let (_s, dirs) = laptop("laptop")?;
    let plan = plan_with(&dirs, &SessionConfig::default(), &[]);
    let keys: Vec<&str> = plan.apps.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "polkit-agent",
            "xdg:insync",
            "xdg:nm-applet",
            "xdg:org.keepassxc.KeePassXC",
            "xdg:proton.vpn.app.gtk",
            "xdg:xdg-user-dirs",
        ]
    );
    let argv = |key: &str| {
        plan.apps
            .iter()
            .find(|a| a.key == key)
            .map(|a| a.argv.clone())
    };
    assert_eq!(
        argv("polkit-agent"),
        Some(vec![
            "/usr/lib/polkit-kde-authentication-agent-1".to_owned()
        ])
    );
    assert_eq!(
        argv("xdg:insync"),
        Some(vec!["insync".into(), "start".into(), "--no-daemon".into()])
    );
    assert_eq!(
        plan.apps.first().map(|a| a.app_id.as_str()),
        Some("polkit-kde-authentication-agent-1")
    );
    assert!(plan.apps.first().is_some_and(PlannedApp::is_essential));
    assert!(!plan.apps.iter().skip(1).any(PlannedApp::is_essential));

    for (id, want) in [
        (
            "baloo_file",
            SkipReason::OnlyShowIn("KDE;GNOME;Unity;XFCE".into()),
        ),
        (
            "at-spi-dbus-bus",
            SkipReason::OnlyShowIn("GNOME;Unity;".into()),
        ),
        (
            "gnome-keyring-secrets",
            SkipReason::OnlyShowIn("GNOME;Unity;MATE;Cinnamon;".into()),
        ),
        ("org.kde.plasmashell", SkipReason::OnlyShowIn("KDE;".into())),
        ("xembedsniproxy", SkipReason::OnlyShowIn("KDE;".into())),
        (
            "polkit-kde-authentication-agent-1",
            SkipReason::OnlyShowIn("KDE;".into()),
        ),
        ("pam_kwallet_init", SkipReason::SkipList),
        (
            "print-applet",
            SkipReason::ExecMissing("system-config-printer-applet".into()),
        ),
    ] {
        assert_eq!(reason_for(&plan, id), Some(&want), "{id}");
    }
    assert_eq!(
        plan.apps.len() + plan.skipped.len(),
        1 + USER_FILES.len() + SYSTEM_FILES.len()
    );
    Ok(())
}

#[test]
fn a_user_file_overrides_the_system_file_of_the_same_name() -> std::io::Result<()> {
    let (s, dirs) = laptop("override")?;
    // Hidden in the user dir disables the system nm-applet (spec 2.3).
    s.write(
        "home/autostart/nm-applet.desktop",
        "[Desktop Entry]\nHidden=true\n",
    )?;
    // A user copy of xdg-user-dirs with different arguments wins over the system one.
    s.write(
        "home/autostart/xdg-user-dirs.desktop",
        "[Desktop Entry]\nType=Application\nExec=xdg-user-dirs-update --force\n",
    )?;
    let plan = plan_with(&dirs, &SessionConfig::default(), &[]);
    assert_eq!(reason_for(&plan, "nm-applet"), Some(&SkipReason::Hidden));
    let ours = plan.apps.iter().find(|a| a.key == "xdg:xdg-user-dirs");
    assert_eq!(
        ours.map(|a| a.argv.clone()),
        Some(vec!["xdg-user-dirs-update".into(), "--force".into()])
    );
    assert_eq!(
        ours.map(|a| a.source.clone()),
        Some(AppSource::Xdg(
            s.0.join("home/autostart/xdg-user-dirs.desktop")
        ))
    );
    // Hidden=true in the SYSTEM dir only hides when nothing more important exists.
    s.write(
        "etc/autostart/insync.desktop",
        "[Desktop Entry]\nHidden=true\n",
    )?;
    let plan = plan_with(&dirs, &SessionConfig::default(), &[]);
    assert!(plan.apps.iter().any(|a| a.key == "xdg:insync"));
    Ok(())
}

#[test]
fn filters_follow_the_spec_one_rule_at_a_time() {
    let path = Path::new("/x/a.desktop");
    let installed = |p: &str| p == "app";
    let decide = |body: &str, desktops: &[&str]| {
        let desktops: Vec<String> = desktops.iter().map(|d| (*d).to_owned()).collect();
        decide_autostart_file(&parse_autostart_file(body), path, &desktops, &installed)
    };
    let base = "[Desktop Entry]\nExec=app\n";
    assert_eq!(decide(base, &["Trellis"]), Ok(vec!["app".to_owned()]));
    assert_eq!(
        decide(
            &format!("{base}X-GNOME-Autostart-enabled=false\n"),
            &["Trellis"]
        ),
        Err(SkipReason::Disabled)
    );
    assert_eq!(
        decide(
            &format!("{base}X-GNOME-Autostart-enabled=true\n"),
            &["Trellis"]
        ),
        Ok(vec!["app".to_owned()])
    );
    assert_eq!(
        decide(&format!("{base}Hidden=true\n"), &["Trellis"]),
        Err(SkipReason::Hidden)
    );
    assert_eq!(
        decide(&format!("{base}Hidden=false\n"), &["Trellis"]),
        Ok(vec!["app".to_owned()])
    );
    // OnlyShowIn matches any element of a colon-separated XDG_CURRENT_DESKTOP, any case.
    let only = format!("{base}OnlyShowIn=GNOME;Trellis;\n");
    assert_eq!(decide(&only, &["Trellis"]), Ok(vec!["app".to_owned()]));
    assert_eq!(decide(&only, &["trellis"]), Ok(vec!["app".to_owned()]));
    assert_eq!(decide(&only, &["X", "GNOME"]), Ok(vec!["app".to_owned()]));
    assert!(matches!(
        decide(&only, &["KDE"]),
        Err(SkipReason::OnlyShowIn(_))
    ));
    assert!(matches!(decide(&only, &[]), Err(SkipReason::OnlyShowIn(_))));
    let not = format!("{base}NotShowIn=Trellis;\n");
    assert!(matches!(
        decide(&not, &["Trellis"]),
        Err(SkipReason::NotShowIn(_))
    ));
    assert_eq!(decide(&not, &["KDE"]), Ok(vec!["app".to_owned()]));
    // Empty list items never match.
    assert!(matches!(
        decide(&format!("{base}OnlyShowIn=;;\n"), &[""]),
        Err(SkipReason::OnlyShowIn(_))
    ));
    assert_eq!(
        decide(&format!("{base}TryExec=missing\n"), &["Trellis"]),
        Err(SkipReason::TryExecMissing("missing".into()))
    );
    assert_eq!(
        decide(&format!("{base}TryExec=\n"), &["Trellis"]),
        Ok(vec!["app".to_owned()]),
        "an empty TryExec is not a check"
    );
    assert_eq!(
        decide(&format!("{base}Terminal=true\n"), &["Trellis"]),
        Err(SkipReason::Terminal)
    );
    assert_eq!(
        decide(&format!("{base}Type=Link\n"), &["Trellis"]),
        Err(SkipReason::NotApplication("Link".into()))
    );
    assert_eq!(
        decide("[Desktop Entry]\nName=x\n", &["Trellis"]),
        Err(SkipReason::NoExec)
    );
    assert_eq!(
        decide("[Desktop Entry]\nExec=%U\n", &["Trellis"]),
        Err(SkipReason::NoExec)
    );
    assert_eq!(
        decide("[Desktop Entry]\nExec=other\n", &["Trellis"]),
        Err(SkipReason::ExecMissing("other".into()))
    );
    // Keys outside [Desktop Entry] are ignored.
    assert_eq!(
        decide(
            "[Desktop Action x]\nExec=other\n[Desktop Entry]\nExec=app\n",
            &["Trellis"]
        ),
        Ok(vec!["app".to_owned()])
    );
    assert_eq!(decide("Exec=app\n", &["Trellis"]), Err(SkipReason::NoExec));
}

#[test]
fn field_codes_expand_with_the_entry_name_icon_and_path() {
    let file = parse_autostart_file(
        "[Desktop Entry]\nName=My App\nIcon=myicon\nExec=app %U --title=%c %i --from %k --pct=50%%\n",
    );
    let argv = decide_autostart_file(&file, Path::new("/a/b.desktop"), &trellis(), &|_| true);
    assert_eq!(
        argv,
        Ok(vec![
            "app".into(),
            "--title=My App".into(),
            "--icon".into(),
            "myicon".into(),
            "--from".into(),
            "/a/b.desktop".into(),
            "--pct=50%".into(),
        ])
    );
}

#[test]
fn session_knobs_skip_xdg_and_choose_the_polkit_agent() -> std::io::Result<()> {
    let (_s, dirs) = laptop("knobs")?;
    let off = SessionConfig {
        xdg_autostart: false,
        ..SessionConfig::default()
    };
    let entries = vec![AutostartEntry {
        name: "notes".into(),
        command: "foot".into(),
        args: vec!["-e".into(), "nvim".into()],
    }];
    let plan = plan_with(&dirs, &off, &entries);
    let keys: Vec<&str> = plan.apps.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(keys, ["polkit-agent", "config:notes"]);
    assert_eq!(
        plan.apps.last().map(|a| a.argv.clone()),
        Some(vec!["foot".into(), "-e".into(), "nvim".into()])
    );
    assert_eq!(
        reason_for(&plan, "insync"),
        Some(&SkipReason::XdgAutostartOff)
    );

    let skip = SessionConfig {
        autostart_skip: vec!["insync.desktop".into(), "nm-applet".into()],
        ..SessionConfig::default()
    };
    let plan = plan_with(&dirs, &skip, &[]);
    assert_eq!(reason_for(&plan, "insync"), Some(&SkipReason::SkipList));
    assert_eq!(reason_for(&plan, "nm-applet"), Some(&SkipReason::SkipList));
    assert!(
        plan.apps.iter().any(|a| a.key == "xdg:xdg-user-dirs"),
        "the default skip is replaced"
    );

    let disabled = SessionConfig {
        polkit_agent: String::new(),
        ..SessionConfig::default()
    };
    let plan = plan_with(&dirs, &disabled, &[]);
    assert!(!plan.apps.iter().any(|a| a.key == "polkit-agent"));
    assert_eq!(
        reason_for(&plan, "polkit-agent"),
        None,
        "disabled is not an error"
    );

    // A missing configured agent falls back to the first installed known one.
    let gnome = "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1";
    let missing = SessionConfig {
        polkit_agent: "/opt/none/agent".into(),
        ..SessionConfig::default()
    };
    let desktops = trellis();
    let only_gnome = |p: &str| p == gnome;
    let plan = plan_autostart(&PlanInputs {
        dirs: &[],
        desktops: &desktops,
        session: &missing,
        config_entries: &[],
        is_installed: &only_gnome,
    });
    assert_eq!(
        plan.apps.first().map(|a| a.argv.clone()),
        Some(vec![gnome.to_owned()])
    );
    let nothing = plan_autostart(&PlanInputs {
        dirs: &[],
        desktops: &desktops,
        session: &missing,
        config_entries: &[],
        is_installed: &|_| false,
    });
    assert_eq!(nothing.apps, Vec::<PlannedApp>::new());
    assert!(matches!(
        reason_for(&nothing, "polkit-agent"),
        Some(SkipReason::NoPolkitAgent(tried)) if tried.starts_with("/opt/none/agent, /usr/lib/polkit-kde")
    ));
    Ok(())
}

#[test]
fn an_xdg_entry_running_the_chosen_agent_is_not_started_twice() -> std::io::Result<()> {
    let s = Scratch::new("agent-dup")?;
    s.write(
        "a/polkit-gnome.desktop",
        "[Desktop Entry]\nExec=/usr/lib/polkit-kde-authentication-agent-1\n",
    )?;
    let plan = plan_with(&[s.0.join("a")], &SessionConfig::default(), &[]);
    assert_eq!(
        reason_for(&plan, "polkit-gnome"),
        Some(&SkipReason::IsPolkitAgent)
    );
    assert_eq!(plan.apps.len(), 1);
    Ok(())
}

#[test]
fn unreadable_and_oversized_files_are_skipped_not_fatal() -> std::io::Result<()> {
    let s = Scratch::new("unreadable")?;
    s.write("a/big.desktop", &"#".repeat(70 * 1024))?;
    // Just under the 64 KiB cap still counts.
    s.write(
        "a/padded.desktop",
        &format!("[Desktop Entry]\nExec=insync\n#{}\n", "x".repeat(60 * 1024)),
    )?;
    std::fs::create_dir_all(s.0.join("a/dir.desktop"))?;
    s.write("a/readme.txt", "[Desktop Entry]\nExec=insync\n")?;
    let plan = plan_with(
        &[s.0.join("a"), s.0.join("missing")],
        &SessionConfig::default(),
        &[],
    );
    assert_eq!(reason_for(&plan, "big"), Some(&SkipReason::Unreadable));
    assert_eq!(reason_for(&plan, "dir"), Some(&SkipReason::Unreadable));
    assert!(plan.apps.iter().any(|a| a.key == "xdg:padded"));
    assert_eq!(
        reason_for(&plan, "readme"),
        None,
        "non-.desktop files are ignored"
    );
    Ok(())
}

#[test]
fn autostart_dirs_follow_the_basedir_rules() {
    let os = |s: &str| Some(std::ffi::OsString::from(s));
    let dirs = |a: Option<std::ffi::OsString>,
                b: Option<std::ffi::OsString>,
                c: Option<std::ffi::OsString>| {
        autostart_dirs_from(a.as_deref(), b.as_deref(), c.as_deref())
    };
    assert_eq!(
        dirs(None, os("/home/z"), None),
        [
            PathBuf::from("/home/z/.config/autostart"),
            PathBuf::from("/etc/xdg/autostart")
        ]
    );
    assert_eq!(
        dirs(os("/cfg"), os("/home/z"), os("/a:relative:/b:/a")),
        [
            PathBuf::from("/cfg/autostart"),
            PathBuf::from("/a/autostart"),
            PathBuf::from("/b/autostart")
        ]
    );
    assert_eq!(
        dirs(os("rel"), os("/home/z"), os("rel")),
        [
            PathBuf::from("/home/z/.config/autostart"),
            PathBuf::from("/etc/xdg/autostart")
        ]
    );
    assert_eq!(
        dirs(None, None, os("")),
        [PathBuf::from("/etc/xdg/autostart")]
    );
}

#[test]
fn dry_run_output_lists_starts_then_skips() {
    let plan = AutostartPlan {
        apps: vec![PlannedApp {
            key: "xdg:insync".into(),
            app_id: "insync".into(),
            source: AppSource::Xdg(PathBuf::from("/h/insync.desktop")),
            argv: vec!["insync".into(), "start".into()],
        }],
        skipped: vec![SkippedEntry {
            id: "baloo_file".into(),
            path: None,
            reason: SkipReason::OnlyShowIn("KDE;".into()),
        }],
    };
    let text = format_plan(&plan, &trellis());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.first(),
        Some(&"Trellis autostart plan (XDG_CURRENT_DESKTOP=Trellis)")
    );
    assert!(
        lines
            .get(1)
            .is_some_and(|l| l.starts_with("start  xdg:insync")
                && l.ends_with("insync start  (/h/insync.desktop)"))
    );
    assert!(
        lines
            .get(2)
            .is_some_and(|l| l.starts_with("skip   baloo_file")
                && l.ends_with("OnlyShowIn=KDE; excludes this desktop"))
    );
    assert_eq!(lines.len(), 3);
}

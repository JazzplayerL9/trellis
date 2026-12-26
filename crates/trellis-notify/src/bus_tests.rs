//! The notification service on a **private** `dbus-daemon`, driven by a fake clock and by
//! clients with their own connections (never the host session bus).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use trellis_test_support::PrivateBus;
use zbus::Connection;
use zbus::zvariant::{StructureBuilder, Value};

use super::center::{Badge, CLICK_GUARD, View};
use super::rate::SENDER_BURST;
use super::service::{BUS_NAME, MAX_BODY, OBJECT_PATH};
use super::{NotifyHandle, ServerInfo, spawn};
use trellis_draw::icon::IconSearch;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Hints<'a> = HashMap<&'a str, Value<'a>>;

const SERVER: ServerInfo = ServerInfo {
    name: "a-server",
    vendor: "A Vendor",
    version: "7.1",
};

/// A clock tests move by hand.
#[derive(Clone, Default)]
struct FakeClock(Arc<AtomicU64>);

impl FakeClock {
    fn spawn(&self, bus: &PrivateBus) -> NotifyHandle {
        let millis = Arc::clone(&self.0);
        spawn(
            SERVER,
            Some(bus.address().to_owned()),
            IconSearch::new(Vec::new(), Vec::new(), None),
            Arc::new(move || Duration::from_millis(millis.load(Ordering::Acquire))),
            || {},
        )
    }

    /// Moves time on and lets the service notice.
    fn advance(&self, by: Duration, notify: &NotifyHandle) {
        let millis = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.0.fetch_add(millis, Ordering::AcqRel);
        let _ = notify.with(|_, _| ());
    }
}

/// A notifying app with its own bus connection, recording the signals it sees.
struct App {
    conn: Connection,
    signals: zbus::MessageStream,
}

impl App {
    async fn connect(bus: &PrivateBus) -> zbus::Result<Self> {
        let conn = zbus::connection::Builder::address(bus.address())?
            .build()
            .await?;
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(BUS_NAME)?
            .build();
        let signals = zbus::MessageStream::for_match_rule(rule, &conn, None).await?;
        Ok(Self { conn, signals })
    }

    async fn call<B: serde::Serialize + zbus::zvariant::DynamicType + Sync>(
        &self,
        method: &str,
        body: &B,
    ) -> zbus::Result<zbus::Message> {
        let target = Some(BUS_NAME);
        self.conn
            .call_method(target, OBJECT_PATH, target, method, body)
            .await
    }

    async fn notify(
        &self,
        replaces: u32,
        texts: (&str, &str),
        actions: &[&str],
        hints: Hints<'_>,
        timeout: i32,
    ) -> zbus::Result<u32> {
        let (summary, body) = texts;
        let args = ("app", replaces, "", summary, body, actions, hints, timeout);
        self.call("Notify", &args).await?.body().deserialize()
    }

    async fn simple(&self, summary: &str) -> zbus::Result<u32> {
        self.notify(0, (summary, ""), &[], Hints::new(), -1).await
    }

    /// The next signal as `Name id detail`.
    async fn signal(&mut self) -> Result<String, Box<dyn std::error::Error>> {
        let next = tokio::time::timeout(Duration::from_secs(5), self.signals.next());
        let msg = next.await?.ok_or("signal stream ended")??;
        let member = msg.header().member().map(ToString::to_string);
        let member = member.unwrap_or_default();
        let body = msg.body();
        Ok(if member == "ActionInvoked" {
            let (id, key): (u32, String) = body.deserialize()?;
            format!("{member} {id} {key}")
        } else {
            let (id, reason): (u32, u32) = body.deserialize()?;
            format!("{member} {id} {reason}")
        })
    }
}

fn view(notify: &NotifyHandle) -> View {
    notify.read(super::Center::view).unwrap_or_default()
}

fn summaries(notify: &NotifyHandle) -> Vec<String> {
    let cards = view(notify).cards;
    cards.iter().map(|c| c.content.summary.clone()).collect()
}

async fn wait_serving(notify: &NotifyHandle, want: bool) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    while notify.is_serving() != want {
        if Instant::now() > deadline {
            return Err(format!("service never became serving={want}").into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

#[tokio::test]
async fn notify_replace_expire_and_close_with_their_signals() -> TestResult {
    let bus = PrivateBus::start("notify-basic")?;
    let clock = FakeClock::default();
    let notify = clock.spawn(&bus);
    wait_serving(&notify, true).await?;
    let mut app = App::connect(&bus).await?;

    let info = app.call("GetServerInformation", &()).await?;
    let info: (String, String, String, String) = info.body().deserialize()?;
    assert_eq!((info.0.as_str(), info.3.as_str()), ("a-server", "1.2"));
    let caps = app.call("GetCapabilities", &()).await?;
    let caps: Vec<String> = caps.body().deserialize()?;
    assert_eq!(caps, vec!["actions", "body", "icon-static"]);

    let first = app
        .notify(
            0,
            ("Hello", "a <b>bold</b> &amp; body"),
            &[],
            Hints::new(),
            -1,
        )
        .await?;
    let second = app
        .notify(0, ("Short", ""), &[], Hints::new(), 1000)
        .await?;
    assert_eq!(summaries(&notify), vec!["Short", "Hello"]);
    let body = view(&notify).cards.get(1).map(|c| c.content.body.clone());
    assert_eq!(body.as_deref(), Some("a bold & body"));

    let same = app
        .notify(first, ("Hello again", ""), &[], Hints::new(), -1)
        .await?;
    assert_eq!(same, first);
    assert_eq!(summaries(&notify), vec!["Short", "Hello again"]);

    clock.advance(Duration::from_secs(1), &notify);
    assert_eq!(
        app.signal().await?,
        format!("NotificationClosed {second} 1")
    );
    app.call("CloseNotification", &(first,)).await?;
    assert_eq!(app.signal().await?, format!("NotificationClosed {first} 3"));
    assert_eq!(summaries(&notify), Vec::<String>::new());
    assert!(app.call("CloseNotification", &(first,)).await.is_err());
    let badge = notify.read(super::Center::badge);
    assert_eq!(
        badge,
        Some(Badge {
            unread: 2,
            dnd: false
        })
    );
    Ok(())
}

#[tokio::test]
async fn expiry_needs_no_help_once_armed() -> TestResult {
    let bus = PrivateBus::start("notify-timer")?;
    let notify = spawn(
        SERVER,
        Some(bus.address().to_owned()),
        IconSearch::new(Vec::new(), Vec::new(), None),
        super::monotonic_clock(),
        || {},
    );
    wait_serving(&notify, true).await?;
    let mut app = App::connect(&bus).await?;
    let id = app.notify(0, ("x", ""), &[], Hints::new(), 50).await?;
    assert_eq!(app.signal().await?, format!("NotificationClosed {id} 1"));
    Ok(())
}

#[tokio::test]
async fn actions_reach_the_app_then_the_notification_closes() -> TestResult {
    let bus = PrivateBus::start("notify-action")?;
    let clock = FakeClock::default();
    let notify = clock.spawn(&bus);
    wait_serving(&notify, true).await?;
    let mut app = App::connect(&bus).await?;
    let actions = ["default", "Open", "reply", "Reply"];
    let first = app.notify(0, ("m", ""), &actions, Hints::new(), 0).await?;
    let second = app.notify(0, ("m", ""), &actions, Hints::new(), 0).await?;
    let third = app.simple("plain").await?;
    clock.advance(CLICK_GUARD, &notify);
    let _ = notify.with(|c, now| c.click(now, first));
    assert_eq!(
        app.signal().await?,
        format!("ActionInvoked {first} default")
    );
    assert_eq!(app.signal().await?, format!("NotificationClosed {first} 2"));
    let _ = notify.with(|c, now| c.invoke(now, second, "reply"));
    assert_eq!(app.signal().await?, format!("ActionInvoked {second} reply"));
    assert_eq!(
        app.signal().await?,
        format!("NotificationClosed {second} 2")
    );
    let _ = notify.with(|c, now| c.click(now, third));
    assert_eq!(app.signal().await?, format!("NotificationClosed {third} 2"));
    Ok(())
}

#[tokio::test]
async fn hostile_content_is_bounded_and_floods_are_refused() -> TestResult {
    let bus = PrivateBus::start("notify-hostile")?;
    let clock = FakeClock::default();
    let notify = clock.spawn(&bus);
    wait_serving(&notify, true).await?;
    let app = App::connect(&bus).await?;

    let image = |w: i32, h: i32, data: Vec<u8>| -> zbus::zvariant::Result<Value<'static>> {
        let fields = StructureBuilder::new().add_field(w).add_field(h);
        let fields = fields.add_field(w.saturating_mul(4)).add_field(true);
        let fields = fields.add_field(8_i32).add_field(4_i32).add_field(data);
        Ok(Value::Structure(fields.build()?))
    };
    let huge = "<b>\u{202e}evil</b>\n".repeat(200_000);
    let mut hints = Hints::new();
    // Claims far more pixels than it brings.
    hints.insert("image-data", image(30_000, 30_000, vec![1; 64])?);
    hints.insert("image-path", Value::from("file:///dev/zero"));
    hints.insert("x-junk", Value::from(vec![0_u8; 1 << 20]));
    app.notify(0, (&huge, &huge), &[], hints, -1).await?;
    let good = Hints::from([("image-data", image(2, 2, [0, 200, 0, 255].repeat(4))?)]);
    app.notify(0, ("ok", ""), &[], good, -1).await?;
    let cards = view(&notify).cards;
    let [ok, evil] = cards.as_slice() else {
        return Err("two cards expected".into());
    };
    assert_eq!(evil.content.icon, None);
    assert!(evil.content.body.chars().count() <= MAX_BODY);
    assert!(evil.content.body.starts_with("evil\nevil"));
    // A summary is plain text by the specification, so markup stays, as literal characters.
    assert!(evil.content.summary.starts_with("<b>evil</b> <b>evil"));
    assert!(!evil.content.summary.contains(['\n', '\u{202e}']));
    let icon = ok.content.icon.as_ref().ok_or("icon")?;
    assert_eq!(
        icon.pixel(icon.width() / 2, icon.height() / 2),
        [0, 200, 0, 255]
    );

    let mut refused = None;
    for n in 2..=SENDER_BURST {
        if let Err(e) = app.simple("flood").await {
            refused = Some((n, e.to_string()));
            break;
        }
    }
    let (at, error) = refused.ok_or("the flood was never refused")?;
    assert_eq!(at, SENDER_BURST);
    assert!(error.contains("LimitsExceeded"), "{error}");
    let other = App::connect(&bus).await?;
    other.simple("someone else").await?;
    clock.advance(Duration::from_secs(1), &notify);
    app.simple("later").await?;
    Ok(())
}

#[tokio::test]
async fn icon_files_are_read_only_as_png() -> TestResult {
    let bus = PrivateBus::start("notify-icons")?;
    let clock = FakeClock::default();
    let notify = clock.spawn(&bus);
    wait_serving(&notify, true).await?;
    let app = App::connect(&bus).await?;
    let dir = std::env::temp_dir().join(format!("trellis notify icons {}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let png_path = dir.join("red.png");
    let mut encoder = png::Encoder::new(std::fs::File::create(&png_path)?, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header()?.write_image_data(&[250, 0, 0])?;
    std::fs::write(dir.join("fake.png"), "not a png")?;
    let uri = |name: &str| {
        let path = dir.join(name).to_string_lossy().replace(' ', "%20");
        Value::from(format!("file://{path}"))
    };
    // Opening a FIFO without a writer would block the bus thread for good.
    let fifo = std::process::Command::new("mkfifo")
        .arg(dir.join("pipe.png"))
        .status()?;
    assert!(fifo.success());
    let hints = Hints::from([("image-path", uri("pipe.png"))]);
    let texts = ("pipe", "");
    let sent = app.notify(0, texts, &[], hints, 0);
    let piped = tokio::time::timeout(Duration::from_secs(5), sent).await??;
    app.call("CloseNotification", &(piped,)).await?;
    for name in ["red.png", "fake.png", "missing.png"] {
        let hints = Hints::from([("image-path", uri(name))]);
        app.notify(0, (name, ""), &[], hints, 0).await?;
    }
    let icons: Vec<_> = view(&notify)
        .cards
        .iter()
        .map(|c| c.content.icon.as_ref().map(|i| i.pixel(48, 48)))
        .collect();
    std::fs::remove_dir_all(&dir)?;
    assert_eq!(icons, vec![None, None, Some([0, 0, 250, 255])]);
    Ok(())
}

#[tokio::test]
async fn a_silenced_app_hears_back_only_after_it_has_the_id() -> TestResult {
    let bus = PrivateBus::start("notify-dnd")?;
    let clock = FakeClock::default();
    let notify = clock.spawn(&bus);
    wait_serving(&notify, true).await?;
    let mut app = App::connect(&bus).await?;
    let _ = notify.with(super::Center::toggle_dnd);
    let id = app.simple("quiet").await?;
    assert_eq!(view(&notify), View::default());
    clock.advance(Duration::from_millis(100), &notify);
    assert_eq!(app.signal().await?, format!("NotificationClosed {id} 1"));
    assert_eq!(notify.read(|c| c.badge().unread), Some(1));
    Ok(())
}

#[tokio::test]
async fn the_name_is_taken_only_when_free_and_given_back() -> TestResult {
    let bus = PrivateBus::start("notify-name")?;
    let other = App::connect(&bus).await?;
    other.conn.request_name(BUS_NAME).await?;
    let clock = FakeClock::default();
    let waiting = clock.spawn(&bus);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_serving(), "never replaces a running daemon");
    let dbus = zbus::fdo::DBusProxy::new(&other.conn).await?;
    let name = zbus::names::BusName::try_from(BUS_NAME)?;
    let owner = dbus.get_name_owner(name.clone()).await?;
    assert_eq!(Some(&*owner), other.conn.unique_name().map(|n| &**n));

    // It steps in once the other daemon leaves, and nobody can push it out.
    other.conn.release_name(BUS_NAME).await?;
    wait_serving(&waiting, true).await?;
    let steal =
        zbus::fdo::RequestNameFlags::ReplaceExisting | zbus::fdo::RequestNameFlags::DoNotQueue;
    assert!(
        other
            .conn
            .request_name_with_flags(BUS_NAME, steal)
            .await
            .is_err()
    );
    // Turning the service off frees the name.
    drop(waiting);
    let deadline = Instant::now() + Duration::from_secs(5);
    while dbus.name_has_owner(name.clone()).await? {
        assert!(Instant::now() < deadline, "the name was not released");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_notification_belongs_to_its_app_while_that_is_on_the_bus() -> TestResult {
    let bus = PrivateBus::start("notify-owner")?;
    let clock = FakeClock::default();
    let notify = clock.spawn(&bus);
    wait_serving(&notify, true).await?;
    let owner = App::connect(&bus).await?;
    let other = App::connect(&bus).await?;
    let id = owner.simple("mine").await?;
    let texts = ("theirs", "");
    let theirs = other.notify(id, texts, &[], Hints::new(), -1).await?;
    assert_ne!(theirs, id);
    assert!(other.call("CloseNotification", &(id,)).await.is_err());
    assert_eq!(summaries(&notify), vec!["theirs", "mine"]);
    other.call("CloseNotification", &(theirs,)).await?;

    // `notify-send --replace-id` in a script: every run is a new client, the last one is gone.
    owner.conn.clone().close().await?;
    drop(owner);
    for text in ["40%", "50%"] {
        let run = App::connect(&bus).await?;
        let got = run.notify(id, (text, ""), &[], Hints::new(), -1).await?;
        assert_eq!((got, summaries(&notify)), (id, vec![text.to_owned()]));
        run.conn.clone().close().await?;
    }
    other.call("CloseNotification", &(id,)).await?;
    assert_eq!(summaries(&notify), Vec::<String>::new());
    Ok(())
}

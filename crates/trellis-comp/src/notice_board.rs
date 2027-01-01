//! One message of Trellis's own on the desktop, which can change, go away and have buttons.
//!
//! `notify-send` shows a message and forgets it. A warning that must go when its reason is gone
//! needs the notification service itself (`org.freedesktop.Notifications`, [Desktop
//! Notifications Specification](https://specifications.freedesktop.org/notification-spec/)),
//! whoever provides it. A [`NoticeBoard`] has room for one message; the next one takes its place.
//!
//! All of it runs on a thread of its own, so a service that hangs never holds the frame loop up.
//! If there is no service yet, as right after the login, showing the message is tried again until
//! it is replaced or taken down. Buttons count only when the service itself reports them for the
//! message that is up.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use futures_util::StreamExt as _;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::{debug, warn};
use zbus::zvariant::Value;

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// How long the service may take to answer.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);
/// How long to wait before a message that could not be shown is tried again.
const RETRY: Duration = Duration::from_secs(3);

/// A message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notice {
    /// The first line.
    pub summary: String,
    /// The rest, in plain text.
    pub body: String,
    /// It stays until the user closes it, also while "do not disturb" is on.
    pub urgent: bool,
    /// Buttons: what [`NoticeBoard::pressed`] returns, and what is written on them.
    pub buttons: Vec<(&'static str, String)>,
}

#[derive(Debug)]
enum Order {
    Show(Notice),
    /// Only if the message before is still up.
    Update(Notice),
    Close,
}

/// An order that could not be carried out.
struct Unshown {
    why: String,
    order: Order,
}

impl Unshown {
    fn new(why: &zbus::Error, order: Order) -> Self {
        let why = why.to_string();
        Self { why, order }
    }
}

/// The way to the message's thread. It ends with this.
#[derive(Debug)]
pub struct NoticeBoard {
    orders: UnboundedSender<Order>,
    pressed: Receiver<String>,
}

impl NoticeBoard {
    /// A board on the bus at `address`, or on the session bus. Nothing is contacted before the
    /// first message.
    ///
    /// # Errors
    /// Returns an error if the thread cannot be started.
    pub fn start(address: Option<String>) -> std::io::Result<Self> {
        let (orders, todo) = unbounded_channel();
        let (press, pressed) = mpsc::channel();
        std::thread::Builder::new()
            .name("trellis-notices".to_owned())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(run(address, todo, press)),
                    Err(err) => warn!(error = %err, "messages of Trellis cannot be shown"),
                }
            })?;
        Ok(Self { orders, pressed })
    }

    /// Shows `notice`, in the place of the one before.
    pub fn show(&self, notice: Notice) {
        let _ = self.orders.send(Order::Show(notice));
    }

    /// Changes the message, unless the user has closed it.
    pub fn update(&self, notice: Notice) {
        let _ = self.orders.send(Order::Update(notice));
    }

    /// Takes the message down.
    pub fn close(&self) {
        let _ = self.orders.send(Order::Close);
    }

    /// The button the user has pressed, once.
    #[must_use]
    pub fn pressed(&self) -> Option<String> {
        self.pressed.try_recv().ok()
    }
}

async fn run(
    address: Option<String>,
    mut orders: UnboundedReceiver<Order>,
    press: mpsc::Sender<String>,
) {
    let mut waiting = orders.recv().await;
    while let Some(order) = waiting.take() {
        match serve(address.as_deref(), order, &mut orders, &press).await {
            Ok(()) => return,
            Err(Unshown { why, order }) => {
                debug!(error = why, "a message could not be shown yet");
                waiting = tokio::select! {
                    newer = orders.recv() => match newer {
                        // The message it would change is the one that is not up yet.
                        Some(Order::Update(notice)) => Some(Order::Show(notice)),
                        newer => newer,
                    },
                    () = tokio::time::sleep(RETRY) => Some(order),
                };
            }
        }
    }
}

/// Carries out orders until the board is gone. An order that failed comes back with the error.
async fn serve(
    address: Option<&str>,
    first: Order,
    orders: &mut UnboundedReceiver<Order>,
    press: &mpsc::Sender<String>,
) -> Result<(), Unshown> {
    if matches!(first, Order::Close) {
        // Nothing of this connection is up.
        return wait_for_show(address, orders, press).await;
    }
    let opened = async {
        let builder = match address {
            Some(address) => zbus::connection::Builder::address(address)?,
            None => zbus::connection::Builder::session()?,
        };
        let connection = builder.method_timeout(ANSWER_LIMIT).build().await?;
        let service = zbus::Proxy::new(&connection, SERVICE, PATH, SERVICE).await?;
        let buttons = service.receive_signal("ActionInvoked").await?;
        let closed = service.receive_signal("NotificationClosed").await?;
        Ok((service, buttons, closed))
    };
    let (service, mut buttons, mut closed) = match opened.await {
        Ok(opened) => opened,
        Err(err) => return Err(Unshown::new(&err, first)),
    };
    let mut up: Option<u32> = None;
    let mut next = Some(first);
    loop {
        if let Some(order) = next.take() {
            match &order {
                Order::Show(notice) => match show(&service, notice, up.unwrap_or(0)).await {
                    Ok(id) => up = Some(id),
                    Err(err) => return Err(Unshown::new(&err, order)),
                },
                Order::Update(notice) => {
                    if let Some(id) = up {
                        up = show(&service, notice, id).await.ok();
                    }
                }
                Order::Close => {
                    if let Some(id) = up.take() {
                        let _ = service.call_method("CloseNotification", &(id,)).await;
                    }
                }
            }
        }
        tokio::select! {
            biased;
            Some(signal) = closed.next() => {
                let body = signal.body();
                if let Ok((id, _reason)) = body.deserialize::<(u32, u32)>() && up == Some(id) {
                    up = None;
                }
            }
            Some(signal) = buttons.next() => {
                let body = signal.body();
                if let Ok((id, key)) = body.deserialize::<(u32, String)>() && up == Some(id) {
                    let _ = press.send(key);
                }
            }
            order = orders.recv() => match order {
                Some(order) => next = Some(order),
                None => return Ok(()),
            },
        }
    }
}

/// Waits for something to show.
async fn wait_for_show(
    address: Option<&str>,
    orders: &mut UnboundedReceiver<Order>,
    press: &mpsc::Sender<String>,
) -> Result<(), Unshown> {
    while let Some(order) = orders.recv().await {
        if matches!(order, Order::Show(_)) {
            return Box::pin(serve(address, order, orders, press)).await;
        }
    }
    Ok(())
}

async fn show(service: &zbus::Proxy<'_>, notice: &Notice, replaces: u32) -> zbus::Result<u32> {
    let buttons: Vec<&str> = notice
        .buttons
        .iter()
        .flat_map(|(key, label)| [*key, label.as_str()])
        .collect();
    let urgency: u8 = if notice.urgent { 2 } else { 1 };
    let hints = HashMap::from([("urgency", Value::from(urgency))]);
    let body = crate::config_notice::plain(&notice.body);
    let lasts: i32 = if notice.urgent { 0 } else { -1 };
    service
        .call(
            "Notify",
            &(
                "Trellis",
                replaces,
                "",
                notice.summary.as_str(),
                body.as_str(),
                buttons,
                hints,
                lasts,
            ),
        )
        .await
}

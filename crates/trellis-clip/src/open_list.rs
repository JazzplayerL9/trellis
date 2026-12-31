//! The keeper's side of the open list: tells the window what to show, and does what the user
//! chose.
//!
//! The place of the user in the list is kept here ([`History::cursor`]) and not in the window:
//! the compositor's shortcut moves it too, and somebody who taps the shortcut twice and lets
//! go is done before a window has been drawn.
//!
//! The window is not trusted with more than it shows ([`trellis_proto::clipboard_list`]), and
//! nothing it does can hold up the keeper: the socket never blocks, and a window that sends
//! nonsense loses it.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::net::UnixStream;

use trellis_proto::clipboard_list::{
    FromWindow, Incoming, ListKind, ListPicture, MAX_LABEL_CHARS, ToWindow,
};
use zeroize::{Zeroize as _, Zeroizing};

use crate::entry::Entry;
use crate::history::History;
use crate::shield::buffer;

/// The most bytes waiting for the window. Beyond that it gets nothing new until it has read.
const MAX_WAITING: usize = 4 * 1024 * 1024;

/// What is to happen to the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wish {
    /// Nothing; the list stays open.
    Stay,
    /// The current entry is another one now: offer it. The list is over.
    Offer,
    /// The current copy was dropped: empty the clipboard. The list stays open.
    Empty,
    /// All were dropped: empty the clipboard. The list is over.
    EmptyAndClose,
    /// The list is over and the clipboard stays as it is.
    Close,
}

/// Makes the entry the user is on the current one.
pub fn take(history: &mut History) -> Wish {
    let already = history.cursor() == Some(0) && history.current().is_some();
    if already || history.take().is_none() {
        return Wish::Close;
    }
    Wish::Offer
}

/// A window with the list.
pub struct OpenList {
    window: UnixStream,
    incoming: Incoming,
    /// Messages on their way, and how much of the first is sent.
    waiting: VecDeque<Zeroizing<Vec<u8>>>,
    sent: usize,
    /// [`History::changes`] when the entries were sent last.
    shown: Option<u64>,
    /// The entry the window shows the user on.
    at: Option<u64>,
    /// Pictures the window has no small copy of yet, and all it was sent or will never get.
    pictures: VecDeque<u64>,
    pictures_done: Vec<u64>,
    hung_up: bool,
}

impl std::fmt::Debug for OpenList {
    /// Never what is on its way.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenList")
            .field("waiting", &self.waiting.len())
            .finish_non_exhaustive()
    }
}

impl OpenList {
    /// Serves the window at the other end of `window`.
    ///
    /// # Errors
    /// If the socket cannot be made non-blocking.
    pub fn new(window: UnixStream) -> std::io::Result<Self> {
        window.set_nonblocking(true)?;
        Ok(Self {
            window,
            incoming: Incoming::default(),
            waiting: VecDeque::new(),
            sent: 0,
            shown: None,
            at: None,
            pictures: VecDeque::new(),
            pictures_done: Vec::new(),
            hung_up: false,
        })
    }

    /// The descriptor to wait on.
    #[must_use]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.window.as_fd()
    }

    /// Whether something waits until the window reads.
    #[must_use]
    pub fn wants_to_write(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Whether the window is gone. The compositor ends it right after it says what was chosen
    /// with the shortcut, so an order for this list may still be on its way.
    #[must_use]
    pub const fn hung_up(&self) -> bool {
        self.hung_up
    }

    /// Whether [`Self::step`] has something to do without anything arriving.
    #[must_use]
    pub fn has_work(&self) -> bool {
        self.waiting.is_empty() && !self.pictures.is_empty()
    }

    /// Handles what the window said and tells it what changed, as far as that goes now.
    pub fn step(&mut self, history: &mut History) -> Wish {
        let wish = self.read(history);
        if matches!(wish, Wish::Stay | Wish::Empty) {
            self.tell(history);
            if !self.write() {
                self.hung_up = true;
                return Wish::Close;
            }
        }
        wish
    }

    /// Reads until there is no more, or something was said that changes the clipboard; the
    /// rest waits for the next turn.
    fn read(&mut self, history: &mut History) -> Wish {
        let mut some = [0_u8; 1024];
        loop {
            loop {
                match self.incoming.next_from_window() {
                    Ok(Some(said)) => match self.follow(said, history) {
                        Wish::Stay => {}
                        wish => return wish,
                    },
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "the window with the list is let go");
                        return Wish::Close;
                    }
                }
            }
            match self.window.read(&mut some) {
                Ok(0) => {
                    self.hung_up = true;
                    return Wish::Close;
                }
                Ok(count) => self.incoming.push(some.get(..count).unwrap_or_default()),
                Err(err) if err.kind() == ErrorKind::WouldBlock => return Wish::Stay,
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.hung_up = true;
                    return Wish::Close;
                }
            }
        }
    }

    fn follow(&mut self, said: FromWindow, history: &mut History) -> Wish {
        match said {
            FromWindow::At(id) => {
                if history.go_to_id(id) {
                    self.at = Some(id);
                }
                Wish::Stay
            }
            FromWindow::Take(id) => {
                if history.go_to_id(id) {
                    return take(history);
                }
                // It is gone (too many newer ones); the user chooses again.
                self.shown = None;
                Wish::Stay
            }
            FromWindow::Remove(id) => {
                if history.remove(id) {
                    Wish::Empty
                } else {
                    Wish::Stay
                }
            }
            FromWindow::Clear => {
                history.clear();
                if history.current().is_some() {
                    return Wish::Close;
                }
                Wish::EmptyAndClose
            }
        }
    }

    /// Puts what the window does not know yet on its way.
    fn tell(&mut self, history: &History) {
        let waiting: usize = self.waiting.iter().map(|message| message.len()).sum();
        if waiting > MAX_WAITING {
            return;
        }
        let on = history.cursor().and_then(|at| history.entries().get(at));
        let on = on.map(Entry::id);
        if self.shown != Some(history.changes()) {
            let entries: Vec<_> = history
                .entries()
                .iter()
                .map(|entry| entry.listed(MAX_LABEL_CHARS))
                .collect();
            self.pictures = entries
                .iter()
                .filter(|entry| entry.kind == ListKind::Picture)
                .map(|entry| entry.id)
                .filter(|id| !self.pictures_done.contains(id))
                .collect();
            let mut message = ToWindow::Entries { entries, at: on };
            self.send(&message);
            if let ToWindow::Entries { entries, .. } = &mut message {
                for entry in entries {
                    entry.text.zeroize();
                }
            }
            self.shown = Some(history.changes());
            self.at = on;
        } else if let Some(id) = on
            && self.at != on
        {
            self.send(&ToWindow::At(id));
            self.at = on;
        } else if self.waiting.is_empty()
            && let Some(id) = self.pictures.pop_front()
        {
            // One a turn: making it takes time, and somebody may be pasting.
            self.pictures_done.push(id);
            let entry = history.entries().iter().find(|entry| entry.id() == id);
            if let Some(small) = entry.and_then(Entry::small_picture) {
                let mut message = ToWindow::Picture(ListPicture {
                    id,
                    width: small.width,
                    height: small.height,
                    bgra: small.bgra.to_vec(),
                });
                self.send(&message);
                if let ToWindow::Picture(picture) = &mut message {
                    picture.bgra.zeroize();
                }
            }
        }
    }

    fn send(&mut self, message: &ToWindow) {
        let mut bytes = buffer(message.room());
        match message.write(&mut bytes) {
            Ok(()) => self.waiting.push_back(bytes),
            Err(err) => tracing::warn!(error = %err, "not sent to the list"),
        }
    }

    /// Writes as much as the window takes now; `false` if it is gone.
    fn write(&mut self) -> bool {
        while let Some(message) = self.waiting.front() {
            let rest = message.get(self.sent..).unwrap_or_default();
            if rest.is_empty() {
                self.waiting.pop_front();
                self.sent = 0;
                continue;
            }
            match self.window.write(rest) {
                Ok(0) => return false,
                Ok(count) => self.sent = self.sent.saturating_add(count),
                Err(err) if err.kind() == ErrorKind::WouldBlock => return true,
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;
    use crate::entry::{EntryBuilder, Kind};
    use crate::history::Step;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn add(history: &mut History, name: &str, kind: Kind, content: &[u8]) {
        let mut builder = EntryBuilder::default();
        builder.add(name.to_owned(), kind, Zeroizing::new(content.to_vec()));
        if let Some(entry) = builder.finish() {
            history.add(entry);
        }
    }

    /// A history of these texts, the last the newest, and an open list with its window.
    fn open(texts: &[&str]) -> Result<(History, OpenList, Window), std::io::Error> {
        let mut history = History::default();
        for text in texts {
            add(&mut history, "text/plain", Kind::Text, text.as_bytes());
        }
        let (ours, theirs) = UnixStream::pair()?;
        theirs.set_nonblocking(true)?;
        let window = Window(theirs, Incoming::default());
        Ok((history, OpenList::new(ours)?, window))
    }

    struct Window(UnixStream, Incoming);

    impl Window {
        fn say(&mut self, said: FromWindow) -> std::io::Result<()> {
            self.0.write_all(&said.to_bytes())
        }

        /// Everything that has arrived.
        fn hear(&mut self) -> Result<Vec<ToWindow>, Box<dyn std::error::Error>> {
            let mut some = vec![0_u8; 1 << 20];
            while let Ok(count) = self.0.read(&mut some) {
                if count == 0 {
                    break;
                }
                self.1.push(some.get(..count).unwrap_or_default());
            }
            let mut all = Vec::new();
            while let Some(message) = self.1.next_to_window()? {
                all.push(message);
            }
            Ok(all)
        }
    }

    fn texts(message: Option<&ToWindow>) -> Vec<&str> {
        match message {
            Some(ToWindow::Entries { entries, .. }) => {
                entries.iter().map(|entry| entry.text.as_str()).collect()
            }
            _ => Vec::new(),
        }
    }

    fn id(history: &History, at: usize) -> u64 {
        history.entries().get(at).map_or(0, Entry::id)
    }

    #[test]
    fn the_window_gets_the_list_once_and_then_only_where_the_user_is() -> TestResult {
        let (mut history, mut list, mut window) = open(&["a", "b", "c"])?;
        history.step(Step::Older);
        assert_eq!(list.step(&mut history), Wish::Stay);
        let heard = window.hear()?;
        assert_eq!(heard.len(), 1);
        assert_eq!(texts(heard.first()), ["c", "b", "a"]);
        let on = id(&history, 1);
        assert!(matches!(heard.first(), Some(ToWindow::Entries { at, .. }) if *at == Some(on)));

        history.step(Step::Older);
        assert_eq!(list.step(&mut history), Wish::Stay);
        assert_eq!(window.hear()?, [ToWindow::At(id(&history, 2))]);
        assert_eq!(list.step(&mut history), Wish::Stay);
        assert_eq!(window.hear()?, [], "nothing changed");

        // The user moves in the window: that is not said back, and the shortcut goes on there.
        window.say(FromWindow::At(id(&history, 0)))?;
        assert_eq!(list.step(&mut history), Wish::Stay);
        assert_eq!((window.hear()?, history.cursor()), (vec![], Some(0)));
        Ok(())
    }

    #[test]
    fn taking_an_entry_offers_it_unless_it_is_the_current_copy() -> TestResult {
        let (mut history, mut list, mut window) = open(&["a", "b"])?;
        window.say(FromWindow::Take(id(&history, 0)))?;
        assert_eq!(list.step(&mut history), Wish::Close);
        window.say(FromWindow::Take(id(&history, 1)))?;
        assert_eq!(list.step(&mut history), Wish::Offer);
        let current = history.current().map(|entry| entry.listed(9).text);
        assert_eq!(current.as_deref(), Some("a"));
        // After something else was copied the newest is to be offered again.
        history.set_all_past();
        window.say(FromWindow::Take(id(&history, 0)))?;
        assert_eq!(list.step(&mut history), Wish::Offer);
        // One that is gone changes nothing; the window gets the list anew.
        let _ = window.hear()?;
        window.say(FromWindow::Take(77_777_777))?;
        assert_eq!(list.step(&mut history), Wish::Stay);
        assert_eq!(texts(window.hear()?.first()), ["a", "b"]);
        // Letting go of the shortcut with the user nowhere.
        history.cancel();
        assert_eq!(take(&mut history), Wish::Close);
        Ok(())
    }

    #[test]
    fn dropping_the_current_copy_empties_the_clipboard_and_another_does_not() -> TestResult {
        let (mut history, mut list, mut window) = open(&["a", "b", "c"])?;
        window.say(FromWindow::Remove(id(&history, 1)))?;
        assert_eq!(list.step(&mut history), Wish::Stay);
        assert_eq!(texts(window.hear()?.first()), ["c", "a"]);
        window.say(FromWindow::Remove(id(&history, 0)))?;
        assert_eq!(list.step(&mut history), Wish::Empty);
        assert_eq!(texts(window.hear()?.first()), ["a"]);
        window.say(FromWindow::Clear)?;
        assert_eq!(list.step(&mut history), Wish::EmptyAndClose);
        assert!(history.is_empty());
        Ok(())
    }

    #[test]
    fn a_window_that_closes_or_talks_nonsense_ends_the_list() -> TestResult {
        let (mut history, mut list, window) = open(&["a"])?;
        drop(window);
        assert_eq!(list.step(&mut history), Wish::Close);
        let (mut history, mut list, mut window) = open(&["a"])?;
        window.0.write_all(b"\x01\x63\0\0\0\0")?;
        assert_eq!(list.step(&mut history), Wish::Close);
        assert_eq!(history.len(), 1);
        Ok(())
    }

    #[test]
    fn small_pictures_follow_the_list_one_a_turn_and_only_once() -> TestResult {
        let (mut history, mut list, mut window) = open(&["a"])?;
        let mut png = Vec::new();
        png::Encoder::new(&mut png, 1, 1)
            .write_header()?
            .write_image_data(&[7])?;
        add(&mut history, "image/png", Kind::Picture, &png);
        png.push(0);
        add(&mut history, "image/png", Kind::Picture, &png);
        add(&mut history, "image/png", Kind::Picture, b"not one");
        let mut pictures = Vec::new();
        assert_eq!(list.step(&mut history), Wish::Stay);
        assert_eq!(texts(window.hear()?.first()).len(), 4);
        let mut turns = 0;
        while list.has_work() {
            turns += 1;
            assert_eq!(list.step(&mut history), Wish::Stay);
            pictures.extend(window.hear()?);
        }
        assert_eq!((turns, pictures.len()), (3, 2));
        assert!(matches!(
            pictures.first(),
            Some(ToWindow::Picture(p)) if p.bgra == [7, 7, 7, 255] && p.id == id(&history, 1)
        ));
        // The list anew, and no picture again.
        history.remove(id(&history, 3));
        assert_eq!(list.step(&mut history), Wish::Stay);
        assert!(!list.has_work());
        Ok(())
    }

    #[test]
    fn a_window_that_does_not_read_holds_nothing_up() -> TestResult {
        let (mut history, mut list, mut window) = open(&[])?;
        for at in 0..100 {
            let text = format!("{at} {}", "x".repeat(200));
            add(&mut history, "text/plain", Kind::Text, text.as_bytes());
        }
        for at in 0..1000 {
            add(
                &mut history,
                "text/plain",
                Kind::Text,
                format!("{at}").as_bytes(),
            );
            assert_eq!(list.step(&mut history), Wish::Stay);
        }
        assert!(list.wants_to_write());
        let waiting: usize = list.waiting.iter().map(|message| message.len()).sum();
        assert!(waiting < MAX_WAITING + (1 << 20), "{waiting}");
        let mut newest = Vec::new();
        for _ in 0..10_000 {
            assert_eq!(list.step(&mut history), Wish::Stay);
            let heard = window.hear()?;
            if heard.is_empty() && !list.wants_to_write() {
                break;
            }
            newest = heard;
        }
        assert_eq!(texts(newest.last()).first(), Some(&"999"));
        Ok(())
    }
}

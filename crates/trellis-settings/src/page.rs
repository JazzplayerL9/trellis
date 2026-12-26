//! The window: a list of pages, one of which is shown.

use egui::{CentralPanel, Frame, Margin, Panel, ScrollArea, Ui};

/// One page of settings.
pub trait Page {
    /// Its name, in the list of pages and on the command line.
    fn title(&self) -> &'static str;
    /// Does what is due without the user: looks at files, takes answers. Called often.
    fn tick(&mut self);
    /// Draws it and takes input.
    fn show(&mut self, ui: &mut Ui);
}

/// All pages, and which is open.
pub struct Pages {
    pages: Vec<Box<dyn Page>>,
    open: usize,
}

impl std::fmt::Debug for Pages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let titles: Vec<_> = self.pages.iter().map(|page| page.title()).collect();
        f.debug_struct("Pages")
            .field("pages", &titles)
            .field("open", &self.open)
            .finish()
    }
}

impl Pages {
    /// `pages`, the first one open.
    #[must_use]
    pub const fn new(pages: Vec<Box<dyn Page>>) -> Self {
        Self { pages, open: 0 }
    }

    /// Opens the page called `title`, in any case.
    ///
    /// # Errors
    /// A sentence that lists the pages.
    pub fn open(&mut self, title: &str) -> Result<(), String> {
        let mut titles = self.pages.iter().map(|page| page.title());
        let same = |one: &str| one.eq_ignore_ascii_case(title);
        self.open = titles.position(same).ok_or_else(|| {
            let titles: Vec<_> = self.pages.iter().map(|page| page.title()).collect();
            format!(
                "There is no page \"{title}\". There is: {}.",
                titles.join(", ")
            )
        })?;
        Ok(())
    }

    /// Lets every page do what is due.
    pub fn tick(&mut self) {
        for page in &mut self.pages {
            page.tick();
        }
    }

    /// Draws the window's content.
    pub fn show(&mut self, ui: &mut Ui) {
        // With one page there is nothing to choose.
        if self.pages.len() > 1 {
            Panel::left("pages").show(ui, |ui| {
                ui.add_space(12.0);
                for (n, page) in self.pages.iter().enumerate() {
                    ui.selectable_value(&mut self.open, n, page.title());
                }
            });
        }
        let frame = Frame::central_panel(ui.style()).inner_margin(Margin {
            right: 4,
            ..Margin::same(20)
        });
        // Room for the scroll bar, so that it covers nothing.
        let beside = Frame::NONE.inner_margin(Margin {
            right: 16,
            ..Margin::ZERO
        });
        CentralPanel::default().frame(frame).show(ui, |ui| {
            if let Some(page) = self.pages.get_mut(self.open) {
                ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| beside.show(ui, |ui| page.show(ui)));
            }
        });
    }
}

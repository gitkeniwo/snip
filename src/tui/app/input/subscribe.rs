use crate::tui::app::types::App;
use crate::tui::state::StatusLevel;

impl App {
    pub(in super::super) fn toggle_subscribed_filter(&mut self) {
        self.flip_subscribed_filter();
        self.set_status(
            if self.filter.subscribed {
                "showing subscribed snippets only"
            } else {
                "showing all snippets"
            },
            StatusLevel::Info,
        );
    }
}

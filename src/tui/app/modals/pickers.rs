use crate::tui::app::types::App;
use crate::tui::modal::{Modal, ModalAction, PickerItem, PickerModal};

impl App {
    /// Destination rows for every folder picker: the library root shown under the same
    /// `Uncategorized` label the CLI prints, then each folder path.
    pub(super) fn folder_picker_items(&self) -> Vec<PickerItem> {
        let mut items = vec![PickerItem::new(crate::domain::UNCATEGORIZED, "")];
        items.extend(self.catalog.folders.iter().map(PickerItem::plain));
        items
    }

    /// Asks where to create a snippet, starting from the current folder.
    pub(super) fn open_create_folder_picker(&mut self, action: ModalAction) {
        let preferred = self
            .filter
            .folder
            .as_deref()
            .or(self.default_folder.as_deref())
            .unwrap_or_default();
        let mut picker = PickerModal::new("Create in folder", self.folder_picker_items(), action);
        picker.selected = picker
            .items()
            .iter()
            .position(|item| item.value == preferred)
            .unwrap_or(0);
        self.modal = Some(Modal::Picker(picker));
    }

    pub(super) fn language_picker_items(&self) -> Vec<PickerItem> {
        crate::language::all()
            .iter()
            .map(|language| {
                PickerItem::with_keywords_and_fallbacks(
                    language.canonical_name,
                    language.aliases[0],
                    language.aliases.iter().copied(),
                    language.extension,
                )
            })
            .collect()
    }
}

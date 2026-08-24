use crate::deps::*;
use crate::flyreader::{
    download_book_to_cache, format_file_size, get_book_cover_color, import_local_file,
    load_credentials, load_library_db, parse_progress_page,
    sync_library, BookMetadata,
};
use crate::flyreader_settings_dialog::PpsFlyreaderSettingsDialog;
use glib::subclass::Signal;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::thread;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/org/gnome/papers/ui/library-view.ui")]
    pub struct PpsLibraryView {
        #[template_child]
        pub(super) window_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub(super) sync_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) sync_spinner: TemplateChild<gtk::Spinner>,
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) filter_downloaded_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) view_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) flow_box: TemplateChild<gtk::FlowBox>,

        pub(super) books: RefCell<Vec<BookMetadata>>,
        pub(super) search_query: RefCell<String>,
        pub(super) filter_downloaded: RefCell<bool>,
        pub(super) is_syncing: RefCell<bool>,
        pub(super) downloading_ids: RefCell<HashSet<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PpsLibraryView {
        const NAME: &'static str = "PpsLibraryView";
        type Type = super::PpsLibraryView;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PpsLibraryView {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    Signal::builder("open-book")
                        .param_types([gio::File::static_type(), u32::static_type(), String::static_type()])
                        .build(),
                ]
            });
            SIGNALS.as_ref()
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.load_local_library();

            // Auto sync if credentials are present
            if let Ok(Some(_)) = load_credentials() {
                self.trigger_sync();
            }
        }
    }

    impl WidgetImpl for PpsLibraryView {}
    impl BinImpl for PpsLibraryView {}

    #[gtk::template_callbacks]
    impl PpsLibraryView {
        #[template_callback]
        fn on_import_clicked(&self) {
            let file_dialog = gtk::FileDialog::builder()
                .title(gettext("Select PDF Document to Import"))
                .modal(true)
                .build();

            let filter = gtk::FileFilter::new();
            filter.add_mime_type("application/pdf");
            filter.set_name(Some(&gettext("PDF Documents (*.pdf)")));
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            file_dialog.set_filters(Some(&filters));

            let view = self.obj().clone();
            let root_window = self.obj().root().and_then(|r| r.downcast::<gtk::Window>().ok());

            file_dialog.open(root_window.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        let name = file.basename().map(|b| b.to_string_lossy().to_string()).unwrap_or_else(|| "Document.pdf".to_string());
                        match import_local_file(&path, &name) {
                            Ok(_) => {
                                view.imp().load_local_library();
                                view.imp().trigger_sync();
                            }
                            Err(e) => {
                                log::error!("Failed to import PDF: {}", e);
                            }
                        }
                    }
                }
            });
        }

        #[template_callback]
        fn on_sync_clicked(&self) {
            self.trigger_sync();
        }

        #[template_callback]
        fn on_settings_clicked(&self) {
            let dialog = PpsFlyreaderSettingsDialog::new();
            dialog.present(Some(self.obj().as_ref()));
        }

        #[template_callback]
        fn on_search_changed(&self) {
            let query = self.search_entry.text().to_string();
            *self.search_query.borrow_mut() = query;
            self.rebuild_flow_box();
        }

        #[template_callback]
        fn on_filter_toggled(&self) {
            let active = self.filter_downloaded_button.is_active();
            *self.filter_downloaded.borrow_mut() = active;
            self.rebuild_flow_box();
        }

        #[template_callback]
        fn on_file_dropped(&self, value: &glib::Value) -> bool {
            if let Ok(file_list) = value.get::<gdk::FileList>() {
                let files = file_list.files();
                let mut imported_any = false;
                for file in files {
                    if let Some(path) = file.path() {
                        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
                        if ext == "pdf" {
                            let name = file.basename().map(|b| b.to_string_lossy().to_string()).unwrap_or_else(|| "Document.pdf".to_string());
                            if import_local_file(&path, &name).is_ok() {
                                imported_any = true;
                            }
                        }
                    }
                }
                if imported_any {
                    self.load_local_library();
                    self.trigger_sync();
                    return true;
                }
            }
            false
        }

        pub(super) fn trigger_sync(&self) {
            if *self.is_syncing.borrow() {
                return;
            }
            *self.is_syncing.borrow_mut() = true;
            self.sync_spinner.set_visible(true);
            self.sync_spinner.set_spinning(true);
            self.sync_button.set_sensitive(false);
            self.window_title.set_subtitle(&gettext("Synchronizing…"));

            let (sender, receiver) = async_channel::bounded(1);
            thread::spawn(move || {
                let result = sync_library();
                let _ = sender.send_blocking(result);
            });

            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = view)]
                self.obj(),
                async move {
                    let imp = view.imp();
                    if let Ok(result) = receiver.recv().await {
                        *imp.is_syncing.borrow_mut() = false;
                        imp.sync_spinner.set_spinning(false);
                        imp.sync_spinner.set_visible(false);
                        imp.sync_button.set_sensitive(true);

                        match result {
                            Ok(books) => {
                                *imp.books.borrow_mut() = books;
                                imp.window_title.set_subtitle(&gettext("Cloud Sync Active"));
                                imp.rebuild_flow_box();
                            }
                            Err(e) => {
                                log::warn!("FlyReader sync: {}", e);
                                imp.window_title.set_subtitle(&gettext("Local Library"));
                                imp.load_local_library();
                            }
                        }
                    }
                }
            ));
        }

        pub(super) fn load_local_library(&self) {
            if let Ok(db) = load_library_db() {
                let mut list: Vec<BookMetadata> = db.books.values().cloned().collect();
                list.sort_by(|a, b| b.last_read.cmp(&a.last_read));
                *self.books.borrow_mut() = list;
            }
            self.rebuild_flow_box();
        }

        pub(super) fn rebuild_flow_box(&self) {
            // Remove existing children
            while let Some(child) = self.flow_box.first_child() {
                self.flow_box.remove(&child);
            }

            let books = self.books.borrow();
            let query = self.search_query.borrow().to_lowercase();
            let filter_dl = *self.filter_downloaded.borrow();

            let mut visible_count = 0;

            for book in books.iter() {
                if !query.is_empty() && !book.name.to_lowercase().contains(&query) {
                    continue;
                }
                let is_cached = book.cached_path.as_ref().map(|p| std::path::Path::new(p).exists()).unwrap_or(false);
                if filter_dl && !is_cached {
                    continue;
                }

                visible_count += 1;
                let card = self.create_book_card(book, is_cached);
                self.flow_box.append(&card);
            }

            if visible_count == 0 {
                self.view_stack.set_visible_child_name("empty");
            } else {
                self.view_stack.set_visible_child_name("books");
            }
        }

        fn create_book_card(&self, book: &BookMetadata, is_cached: bool) -> gtk::Widget {
            let card_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(0)
                .width_request(180)
                .height_request(240)
                .css_classes(["card", "activatable"])
                .overflow(gtk::Overflow::Hidden)
                .build();

            // Cover Box (Colored pastel banner)
            let (r, g, b) = get_book_cover_color(&book.name);
            let cover_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .valign(gtk::Align::Fill)
                .halign(gtk::Align::Fill)
                .height_request(140)
                .build();

            // Apply pastel background color via custom CSS provider
            let css = format!(
                "box {{ background-color: rgb({:.0}, {:.0}, {:.0}); border-top-left-radius: 12px; border-top-right-radius: 12px; }}",
                r * 255.0, g * 255.0, b * 255.0
            );
            let provider = gtk::CssProvider::new();
            provider.load_from_data(&css);
            cover_box.style_context().add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

            // Cover Top Bar (Downloaded / Cloud Status Badge)
            let top_bar = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .margin_top(8)
                .margin_end(8)
                .halign(gtk::Align::End)
                .build();

            let status_icon = if is_cached {
                gtk::Image::builder()
                    .icon_name("emblem-ok-symbolic")
                    .pixel_size(16)
                    .tooltip_text(gettext("Downloaded & ready offline"))
                    .css_classes(["accent"])
                    .build()
            } else {
                gtk::Image::builder()
                    .icon_name("folder-download-symbolic")
                    .pixel_size(16)
                    .tooltip_text(gettext("Stored on Google Drive • Click to download"))
                    .build()
            };
            top_bar.append(&status_icon);
            cover_box.append(&top_bar);

            // Center Document Icon
            let center_icon = gtk::Image::builder()
                .icon_name("x-office-document-symbolic")
                .pixel_size(48)
                .valign(gtk::Align::Center)
                .vexpand(true)
                .opacity(0.85)
                .build();
            cover_box.append(&center_icon);

            card_box.append(&cover_box);

            // Bottom Information Area
            let info_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .margin_top(8)
                .margin_bottom(8)
                .margin_start(10)
                .margin_end(10)
                .build();

            // Book Title
            let title_label = gtk::Label::builder()
                .label(&book.name)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(20)
                .lines(2)
                .wrap(true)
                .xalign(0.0)
                .css_classes(["heading"])
                .build();
            info_box.append(&title_label);

            // Meta row: Size and Reading Progress
            let page_num = parse_progress_page(&book.progress);
            let meta_text = format!("{} • Page {}", format_file_size(book.size), page_num);
            let meta_label = gtk::Label::builder()
                .label(&meta_text)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build();
            info_box.append(&meta_label);

            card_box.append(&info_box);

            // Wrap in a Button for click / activation
            let card_button = gtk::Button::builder()
                .child(&card_box)
                .has_frame(false)
                .build();

            let view = self.obj().clone();
            let book_clone = book.clone();

            card_button.connect_clicked(move |_| {
                view.imp().handle_book_card_clicked(&book_clone);
            });

            card_button.upcast()
        }

        fn handle_book_card_clicked(&self, book: &BookMetadata) {
            let is_cached = book.cached_path.as_ref().map(|p| std::path::Path::new(p).exists()).unwrap_or(false);

            if is_cached {
                let path_str = book.cached_path.as_ref().unwrap();
                let file = gio::File::for_path(PathBuf::from(path_str));
                let page = parse_progress_page(&book.progress);
                self.obj().emit_by_name::<()>("open-book", &[&file, &page, &book.id]);
            } else {
                // Download in background then open
                let book_id = book.id.clone();
                let book_name = book.name.clone();
                let progress = book.progress.clone();

                if self.downloading_ids.borrow().contains(&book_id) {
                    return;
                }
                self.downloading_ids.borrow_mut().insert(book_id.clone());
                self.window_title.set_subtitle(&format!("{}: {}", gettext("Downloading"), book_name));
                self.sync_spinner.set_visible(true);
                self.sync_spinner.set_spinning(true);

                let (sender, receiver) = async_channel::bounded(1);
                let bid = book_id.clone();
                thread::spawn(move || {
                    let res = download_book_to_cache(&bid);
                    let _ = sender.send_blocking(res);
                });

                glib::spawn_future_local(glib::clone!(
                    #[weak(rename_to = view)]
                    self.obj(),
                    async move {
                        let imp = view.imp();
                        if let Ok(res) = receiver.recv().await {
                            imp.downloading_ids.borrow_mut().remove(&book_id);
                            imp.sync_spinner.set_spinning(false);
                            imp.sync_spinner.set_visible(false);

                            match res {
                                Ok(path_str) => {
                                    imp.load_local_library();
                                    let file = gio::File::for_path(PathBuf::from(path_str));
                                    let page = parse_progress_page(&progress);
                                    view.emit_by_name::<()>("open-book", &[&file, &page, &book_id]);
                                }
                                Err(e) => {
                                    log::error!("Failed to download book {}: {}", book_id, e);
                                    imp.window_title.set_subtitle(&format!("{}: {}", gettext("Download failed"), e));
                                }
                            }
                        }
                    }
                ));
            }
        }
    }
}

glib::wrapper! {
    pub struct PpsLibraryView(ObjectSubclass<imp::PpsLibraryView>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PpsLibraryView {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn refresh_library(&self) {
        self.imp().load_local_library();
    }
}

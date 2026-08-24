use crate::deps::*;
use crate::flyreader::{
    clear_credentials, load_credentials, save_credentials, start_auth_server,
    sync_library, Credentials,
};
use std::cell::RefCell;
use std::thread;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/org/gnome/papers/ui/flyreader-settings-dialog.ui")]
    pub struct PpsFlyreaderSettingsDialog {
        #[template_child]
        pub(super) status_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub(super) status_icon: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) sign_in_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) disconnect_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) client_id_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub(super) client_secret_row: TemplateChild<adw::PasswordEntryRow>,
        #[template_child]
        pub(super) sync_now_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) sync_spinner: TemplateChild<gtk::Spinner>,

        pub(super) is_syncing: RefCell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PpsFlyreaderSettingsDialog {
        const NAME: &'static str = "PpsFlyreaderSettingsDialog";
        type Type = super::PpsFlyreaderSettingsDialog;
        type ParentType = adw::PreferencesDialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PpsFlyreaderSettingsDialog {
        fn constructed(&self) {
            self.parent_constructed();
            self.refresh_ui();
        }
    }

    impl WidgetImpl for PpsFlyreaderSettingsDialog {}
    impl AdwDialogImpl for PpsFlyreaderSettingsDialog {}
    impl PreferencesDialogImpl for PpsFlyreaderSettingsDialog {}

    #[gtk::template_callbacks]
    impl PpsFlyreaderSettingsDialog {
        #[template_callback]
        fn on_sign_in_clicked(&self) {
            let client_id = self.client_id_row.text().to_string();
            let client_secret = self.client_secret_row.text().to_string();

            if client_id.trim().is_empty() {
                self.status_row.set_subtitle(&gettext("Please provide a Client ID"));
                return;
            }

            self.status_row.set_subtitle(&gettext("Opening browser for authorization…"));
            let (auth_url, rx) = start_auth_server(client_id.trim().to_string(), client_secret.trim().to_string());

            // Open the default browser
            let _ = gio::AppInfo::launch_default_for_uri(&auth_url, None::<&gio::AppLaunchContext>);

            // Listen for result in background and update UI on main thread
            let (sender, receiver) = async_channel::bounded(1);
            thread::spawn(move || {
                if let Ok(res) = rx.recv() {
                    let _ = sender.send_blocking(res);
                }
            });

            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = dialog)]
                self.obj(),
                async move {
                    let imp = dialog.imp();
                    if let Ok(res) = receiver.recv().await {
                        match res {
                            Ok(_) => {
                                imp.refresh_ui();
                                imp.on_sync_now_clicked();
                            }
                            Err(e) => {
                                imp.status_row.set_subtitle(&format!("{}: {}", gettext("Sign-in failed"), e));
                            }
                        }
                    }
                }
            ));
        }

        #[template_callback]
        fn on_disconnect_clicked(&self) {
            let _ = clear_credentials();
            self.refresh_ui();
        }

        #[template_callback]
        fn on_save_credentials_clicked(&self) {
            let client_id = self.client_id_row.text().to_string();
            let client_secret = self.client_secret_row.text().to_string();

            if let Ok(Some(mut creds)) = load_credentials() {
                creds.client_id = client_id.trim().to_string();
                creds.client_secret = client_secret.trim().to_string();
                let _ = save_credentials(&creds);
            } else if !client_id.trim().is_empty() {
                let creds = Credentials {
                    client_id: client_id.trim().to_string(),
                    client_secret: client_secret.trim().to_string(),
                    access_token: String::new(),
                    refresh_token: String::new(),
                    expires_at: 0,
                };
                let _ = save_credentials(&creds);
            }
            self.refresh_ui();
        }

        #[template_callback]
        pub(super) fn on_sync_now_clicked(&self) {
            if *self.is_syncing.borrow() {
                return;
            }
            *self.is_syncing.borrow_mut() = true;
            self.sync_spinner.set_visible(true);
            self.sync_spinner.set_spinning(true);
            self.sync_now_button.set_sensitive(false);
            self.status_row.set_subtitle(&gettext("Synchronizing library…"));

            let (sender, receiver) = async_channel::bounded(1);
            thread::spawn(move || {
                let result = sync_library();
                let _ = sender.send_blocking(result);
            });

            glib::spawn_future_local(glib::clone!(
                #[weak(rename_to = dialog)]
                self.obj(),
                async move {
                    let imp = dialog.imp();
                    if let Ok(result) = receiver.recv().await {
                        *imp.is_syncing.borrow_mut() = false;
                        imp.sync_spinner.set_spinning(false);
                        imp.sync_spinner.set_visible(false);
                        imp.sync_now_button.set_sensitive(true);

                        match result {
                            Ok(books) => {
                                imp.status_row.set_subtitle(&format!("{} ({} books synced)", gettext("Connected to Google Drive"), books.len()));
                            }
                            Err(e) => {
                                imp.status_row.set_subtitle(&format!("{}: {}", gettext("Sync failed"), e));
                            }
                        }
                    }
                }
            ));
        }

        pub(super) fn refresh_ui(&self) {
            match load_credentials() {
                Ok(Some(creds)) => {
                    self.client_id_row.set_text(&creds.client_id);
                    self.client_secret_row.set_text(&creds.client_secret);

                    if !creds.access_token.is_empty() || !creds.refresh_token.is_empty() {
                        self.status_row.set_subtitle(&gettext("Connected to Google Drive"));
                        self.status_icon.set_icon_name(Some("emblem-ok-symbolic"));
                        self.sign_in_button.set_visible(false);
                        self.disconnect_button.set_visible(true);
                        self.sync_now_button.set_sensitive(true);
                    } else {
                        self.status_row.set_subtitle(&gettext("Credentials set, not authenticated"));
                        self.status_icon.set_icon_name(Some("network-offline-symbolic"));
                        self.sign_in_button.set_visible(true);
                        self.disconnect_button.set_visible(false);
                        self.sync_now_button.set_sensitive(false);
                    }
                }
                _ => {
                    // Try to load from environment if available
                    let env_id = std::env::var("DESKTOP_GOOGLE_CLIENT_ID")
                        .or_else(|_| std::env::var("GOOGLE_CLIENT_ID"))
                        .unwrap_or_default();
                    let env_secret = std::env::var("DESKTOP_GOOGLE_CLIENT_SECRET")
                        .or_else(|_| std::env::var("GOOGLE_CLIENT_SECRET"))
                        .unwrap_or_default();

                    self.client_id_row.set_text(&env_id);
                    self.client_secret_row.set_text(&env_secret);

                    self.status_row.set_subtitle(&gettext("Not connected"));
                    self.status_icon.set_icon_name(Some("network-offline-symbolic"));
                    self.sign_in_button.set_visible(true);
                    self.disconnect_button.set_visible(false);
                    self.sync_now_button.set_sensitive(false);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct PpsFlyreaderSettingsDialog(ObjectSubclass<imp::PpsFlyreaderSettingsDialog>)
        @extends adw::PreferencesDialog, adw::Dialog, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PpsFlyreaderSettingsDialog {
    pub fn new() -> Self {
        glib::Object::new()
    }
}

extern crate adw;
extern crate gio;
extern crate gstreamer as gst;
extern crate gtk4 as gtk;
extern crate open;

use adw::prelude::MessageDialogExt;
use gettextrs::*;
#[allow(unused_imports)]
use gio::prelude::*;
#[allow(unused_imports)]
use glib::SendWeakRef;
use gstreamer::glib;
use gtk::gdk;
use gtk::prelude::*;
use std::io::Write;
#[allow(unused_imports)]
use std::os::raw::c_void;
use std::path;
use std::string;
use std::sync::Mutex;

use crate::config;
use crate::debug_infos::DebugInfos;
use crate::PlaybackState;

lazy_static! {
    pub static ref INHIBIT_COOKIE: Mutex<Option<u32>> = Mutex::new(None);
    pub static ref INITIAL_POSITION: Mutex<Option<(i32, i32)>> = Mutex::new(None);
    pub static ref INITIAL_SIZE: Mutex<Option<(i32, i32)>> = Mutex::new(None);
    pub static ref AUTOHIDE_SOURCE: Mutex<Option<glib::SourceId>> = Mutex::new(None);
    pub static ref AUTO_HIDE_TIMEOUT_SECONDS: u32 = 2;
}

#[cfg(target_os = "macos")]
use crate::iokit_sleep_disabler;

pub fn create_app() -> adw::Application {
    let gtk_app = adw::Application::builder()
        .application_id(config::app_id())
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    let style_manager = adw::StyleManager::default();
    style_manager.set_property("color-scheme", adw::ColorScheme::PreferDark);

    gtk_app
}

pub struct UIContext {
    window: adw::ApplicationWindow,
    header_bar: gtk::HeaderBar,
    motion_controller: gtk::EventControllerMotion,
    video_renderer: gtk::Picture,
    pause_button: gtk::Button,
    progress_bar: gtk::Scale,
    #[allow(deprecated)]
    volume_button: gtk::VolumeButton,
    toolbar_revealer: gtk::Revealer,
    track_synchronization_window: adw::ApplicationWindow,
    shortcuts_window: gtk::ShortcutsWindow,
    audio_offset_entry: gtk::SpinButton,
    subtitle_offset_entry: gtk::SpinButton,
    subtitle_track_menu: gio::Menu,
    audio_track_menu: gio::Menu,
    video_track_menu: gio::Menu,
    audio_visualization_menu: gio::Menu,
    volume_signal_handler_id: Option<glib::SignalHandlerId>,
    position_signal_handler_id: Option<glib::SignalHandlerId>,
    audio_offset_entry_signal_handler_id: Option<glib::SignalHandlerId>,
    subtitle_offset_entry_signal_handler_id: Option<glib::SignalHandlerId>,
    app: adw::Application,
}

impl UIContext {
    pub fn new(gtk_app: adw::Application) -> Self {
        let builder = gtk::Builder::from_string(include_str!("../data/net.base_art.Glide.ui"));

        let header_bar: gtk::HeaderBar = builder.object("header-bar").unwrap();

        let pause_button = {
            let button: gtk::Button = builder.object("pause-button").unwrap();
            button
                .clone()
                .upcast::<gtk::Actionable>()
                .set_action_name(Some("app.pause"));
            button
        };

        pause_button.set_icon_name("media-playback-start-symbolic");

        let button: gtk::Button = builder.object("seek-backward-button").unwrap();
        button
            .upcast::<gtk::Actionable>()
            .set_action_name(Some("app.seek-backward"));

        let button: gtk::Button = builder.object("seek-forward-button").unwrap();
        button
            .upcast::<gtk::Actionable>()
            .set_action_name(Some("app.seek-forward"));

        let button: gtk::Button = builder.object("fullscreen-button").unwrap();
        button
            .upcast::<gtk::Actionable>()
            .set_action_name(Some("app.fullscreen"));

        let video_renderer: gtk::Picture = builder.object("video-renderer").unwrap();

        if let Some(display) = gdk::Display::default() {
            let overlay: gtk::Overlay = builder.object("overlay").unwrap();
            overlay.add_css_class("video-renderer-overlay");

            let css_provider = gtk::CssProvider::new();
            css_provider.load_from_string(include_str!("../data/custom-style.css"));
            gtk::style_context_add_provider_for_display(&display, &css_provider, 256);
        }

        let progress_bar: gtk::Scale = builder.object("progress-bar").unwrap();
        #[allow(deprecated)]
        let volume_button: gtk::VolumeButton = builder.object("volume-button").unwrap();

        let toolbar_revealer: gtk::Revealer = builder.object("toolbar-revealer").unwrap();

        let click_controller = gtk::GestureClick::new();
        let weak_app = gtk_app.downgrade();
        click_controller.connect_released(move |_event, npress, _x, _y| {
            let app = match weak_app.upgrade() {
                Some(a) => a,
                None => return,
            };

            if npress >= 2 {
                app.activate_action("fullscreen", None);
            } else if let Ok(cookie) = INHIBIT_COOKIE.lock() {
                if (*cookie).is_some() {
                    app.activate_action("pause", None);
                }
            }
        });
        toolbar_revealer.add_controller(click_controller);

        let window: adw::ApplicationWindow = builder.object("application-window").unwrap();

        let track_synchronization_window: adw::ApplicationWindow = builder.object("synchronization-window").unwrap();

        let action = gio::SimpleAction::new("close", None);
        track_synchronization_window.add_action(&action);
        let window_weak = SendWeakRef::from(track_synchronization_window.downgrade());
        action.connect_activate(move |_, _| {
            if let Some(window) = window_weak.upgrade() {
                window.set_visible(false);
            }
        });

        let button: gtk::Button = builder.object("synchronization-window-close-button").unwrap();
        button.upcast::<gtk::Actionable>().set_action_name(Some("win.close"));

        let button: gtk::Button = builder.object("audio-offset-reset-button").unwrap();
        button
            .upcast::<gtk::Actionable>()
            .set_action_name(Some("app.audio-offset-reset"));

        let button: gtk::Button = builder.object("subtitle-offset-reset-button").unwrap();
        button
            .upcast::<gtk::Actionable>()
            .set_action_name(Some("app.subtitle-offset-reset"));

        let button: gtk::Button = builder.object("video-frame-step-button").unwrap();
        button
            .upcast::<gtk::Actionable>()
            .set_action_name(Some("app.video-frame-step"));

        let audio_offset_entry: gtk::SpinButton = builder.object("audio-video-offset").unwrap();
        let subtitle_offset_entry: gtk::SpinButton = builder.object("subtitle-video-offset").unwrap();

        let subtitle_track_menu: gio::Menu = builder.object("subtitle-track-menu").unwrap();
        let audio_track_menu: gio::Menu = builder.object("audio-track-menu").unwrap();
        let video_track_menu: gio::Menu = builder.object("video-track-menu").unwrap();
        let audio_visualization_menu: gio::Menu = builder.object("audio-visualization-menu").unwrap();

        let shortcuts_window: gtk::ShortcutsWindow = builder.object("shortcuts-window").unwrap();

        #[cfg(not(target_os = "linux"))]
        {
            let menu: gio::Menu = builder.object("main-menu").unwrap();
            menu.append(Some("Quit"), Some("app.quit"));
            menu.append(Some("About"), Some("app.about"));
        }

        let window_weak = SendWeakRef::from(window.downgrade());
        gtk_app.connect_startup(move |app| {
            let accels_per_action: Vec<(&str, Vec<&str>)> = vec![
                ("open-media", vec!["<Primary>o"]),
                ("quit", vec!["<Primary>q", "q", "<Primary>w"]),
                ("fullscreen", vec!["<Primary>f", "F", "F11"]),
                ("restore", vec!["Escape"]),
                ("pause", vec!["space"]),
                ("seek-forward", vec!["<Primary>Right"]),
                ("seek-backward", vec!["<Primary>Left"]),
                ("audio-volume-increase", vec!["<Primary>Up"]),
                ("audio-volume-decrease", vec!["<Primary>Down"]),
                ("audio-mute", vec!["<Primary>m"]),
                ("open-subtitle-file", vec!["<Primary>s"]),
                ("dump-pipeline", vec!["<Ctrl>d"]),
                ("show-shortcuts", vec!["<Primary>question"]),
                ("video-frame-step", vec!["<Primary>n"]),
                ("speed-increase", vec!["Page_Up"]),
                ("speed-decrease", vec!["Page_Down"]),
            ];
            for (action, accels) in accels_per_action.iter() {
                app.set_accels_for_action(&format!("app.{action}"), accels);
            }

            if let Some(window) = window_weak.upgrade() {
                window.set_application(Some(app));
            }
        });

        let motion_controller = gtk::EventControllerMotion::builder().build();
        window.add_controller(motion_controller.clone());

        let scroll_controller = gtk::EventControllerScroll::builder()
            .flags(gtk::EventControllerScrollFlags::HORIZONTAL)
            .build();
        let weak_app = gtk_app.downgrade();
        scroll_controller.connect_scroll(move |_controller, delta_x, _delta_y| -> glib::Propagation {
            let app = match weak_app.upgrade() {
                Some(a) => a,
                None => return glib::Propagation::Stop,
            };
            let action = if delta_x < 0.0 {
                "drag-seek-forward"
            } else {
                "seek-backward"
            };
            app.activate_action(action, None);
            glib::Propagation::Stop
        });
        window.add_controller(scroll_controller.clone());

        if cfg!(feature = "devel") {
            window.add_css_class("devel");
        }

        Self {
            window,
            header_bar,
            motion_controller,
            video_renderer,
            pause_button,
            progress_bar,
            volume_button,
            toolbar_revealer,
            track_synchronization_window,
            shortcuts_window,
            audio_offset_entry,
            subtitle_offset_entry,
            subtitle_track_menu,
            audio_track_menu,
            video_track_menu,
            audio_visualization_menu,
            volume_signal_handler_id: None,
            position_signal_handler_id: None,
            audio_offset_entry_signal_handler_id: None,
            subtitle_offset_entry_signal_handler_id: None,
            app: gtk_app,
        }
    }

    pub fn open_track_synchronization_window(&self) {
        let window = &self.track_synchronization_window;
        window.set_transient_for(Some(&self.window));
        window.set_visible(true);
    }

    pub fn show_shortcuts(&self) {
        let window = &self.shortcuts_window;
        window.set_transient_for(Some(&self.window));
        window.set_visible(true);
    }

    pub fn start_autohide_toolbar(&self) {
        let toolbar_weak = self.toolbar_revealer.downgrade();
        let window_weak = self.window.downgrade();
        let coords_cache: std::sync::Arc<Mutex<(f64, f64)>> = std::sync::Arc::new(Mutex::new((0.0, 0.0)));
        self.motion_controller.connect_motion(move |_controller, x, y| {
            let coords = (x, y);
            let mut cached_coords = coords_cache.lock().unwrap();
            if coords == *cached_coords {
                return;
            }
            *cached_coords = coords;

            if let Some(source) = AUTOHIDE_SOURCE.lock().unwrap().take() {
                source.remove();
            }

            let window = match window_weak.upgrade() {
                Some(t) => t,
                None => return,
            };

            let cursor = gtk::gdk::Cursor::from_name("default", None);
            window.set_cursor(cursor.as_ref());

            let toolbar = match toolbar_weak.upgrade() {
                Some(t) => t,
                None => return,
            };
            toolbar.set_reveal_child(true);

            let window_weak2 = SendWeakRef::from(window_weak.clone());
            let toolbar_weak2 = SendWeakRef::from(toolbar_weak.clone());
            *AUTOHIDE_SOURCE.lock().unwrap() = Some(glib::timeout_add_seconds(*AUTO_HIDE_TIMEOUT_SECONDS, move || {
                if let Some(toolbar) = toolbar_weak2.upgrade() {
                    toolbar.set_reveal_child(false);
                }
                if let Ok(cookie) = INHIBIT_COOKIE.lock() {
                    if cookie.is_some() {
                        let window = match window_weak2.upgrade() {
                            Some(t) => t,
                            None => {
                                *AUTOHIDE_SOURCE.lock().unwrap() = None;
                                return glib::ControlFlow::Break;
                            }
                        };

                        let cursor = gtk::gdk::Cursor::from_name("none", None);
                        window.set_cursor(cursor.as_ref());
                    }
                }
                *AUTOHIDE_SOURCE.lock().unwrap() = None;
                glib::ControlFlow::Break
            }));
        });
    }

    pub fn show_toolbar(&self) {
        self.toolbar_revealer.set_reveal_child(true);
        self.start_autohide_toolbar();
    }

    pub fn enter_fullscreen(&self) {
        let window = &self.window;
        #[cfg(target_os = "macos")]
        {
            *INHIBIT_COOKIE.lock().unwrap() = Some(iokit_sleep_disabler::prevent_display_sleep("Glide full-screen"));
        }
        #[cfg(not(target_os = "macos"))]
        {
            let flags = gtk::ApplicationInhibitFlags::SUSPEND | gtk::ApplicationInhibitFlags::IDLE;
            *INHIBIT_COOKIE.lock().unwrap() = Some(self.app.inhibit(Some(window), flags, Some("Glide full-screen")));
        }
        *INITIAL_SIZE.lock().unwrap() = Some(window.default_size());
        //*INITIAL_POSITION.lock().unwrap() = Some(window.position());
        self.header_bar.set_visible(false);
        window.fullscreen();
        let cursor = gtk::gdk::Cursor::from_name("none", None);
        window.set_cursor(cursor.as_ref());
    }

    pub fn leave_fullscreen(&self) {
        let window = &self.window;
        if let Ok(mut cookie) = INHIBIT_COOKIE.lock() {
            #[cfg(target_os = "macos")]
            iokit_sleep_disabler::release_sleep_assertion(cookie.unwrap());
            #[cfg(not(target_os = "macos"))]
            self.app.uninhibit(cookie.unwrap());
            *cookie = None;
        }
        window.unfullscreen();
        self.header_bar.set_visible(true);
        let cursor = gtk::gdk::Cursor::from_name("default", None);
        window.set_cursor(cursor.as_ref());
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn open_dialog<F>(&self, relative_uri: Option<glib::GString>, f: F)
    where
        F: Fn(glib::GString) + Send + Sync + 'static,
    {
        let mut dialog_builder = gtk::FileDialog::builder()
            .title(gettext("Choose a file"))
            .accept_label(gettext("Open"));
        if let Some(uri) = relative_uri {
            if let Ok((filename, _)) = glib::filename_from_uri(&uri) {
                if let Some(folder) = filename.parent() {
                    dialog_builder = dialog_builder.initial_folder(&gio::File::for_path(folder));
                }
            }
        }
        let dialog = dialog_builder.build();
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let Ok(file) = result {
                let filename = file.uri();
                f(filename);
            }
        });
    }

    pub fn start<F: Fn() + Send + Sync + 'static>(&self, f: F) {
        self.window.set_application(Some(&self.app));
        self.window.set_visible(true);
        self.window.connect_close_request(move |_| {
            f();
            glib::Propagation::Proceed
        });

        self.start_autohide_toolbar();
    }

    pub fn stop(&self) {
        self.app.quit();
    }

    pub fn set_progress_bar_format_callback<F>(&self, f: F)
    where
        F: Fn(f64) -> string::String + Send + Sync + 'static,
    {
        self.progress_bar
            .set_format_value_func(move |_scale: &gtk::Scale, value: f64| f(value));
    }

    pub fn set_volume_value_changed_callback<F: Fn(f64) + Send + Sync + 'static>(&mut self, f: F) {
        let volume_scale = self.volume_button.clone().upcast::<gtk::ScaleButton>();
        self.volume_signal_handler_id = Some(volume_scale.connect_value_changed(move |_, value| {
            f(value);
        }));
    }

    pub fn set_position_changed_callback<F: Fn(u64) + Send + Sync + 'static>(&mut self, f: F) {
        let range = self.progress_bar.clone().upcast::<gtk::Range>();
        self.position_signal_handler_id = Some(range.connect_value_changed(move |range| {
            f(range.value() as u64);
        }));
    }

    pub fn set_drop_data_callback<F: Fn(&str) + Send + Sync + 'static>(&mut self, f: F) {
        let dest = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
        dest.set_types(&[gio::File::static_type()]);
        dest.connect_drop(move |target, _value, _x, _y| -> bool {
            if let Some(value) = target.value_as::<gio::File>() {
                f(&value.uri());
            }
            true
        });
        self.window.add_controller(dest);
    }

    pub fn set_audio_offset_entry_updated_callback<F: Fn(i64) + Send + Sync + 'static>(&mut self, f: F) {
        let entry = self.audio_offset_entry.clone();
        self.audio_offset_entry_signal_handler_id = Some(entry.connect_value_changed(move |button| {
            f((button.value() * 1000000000_f64) as i64);
        }));
    }

    pub fn set_subtitle_offset_entry_updated_callback<F: Fn(i64) + Send + Sync + 'static>(&mut self, f: F) {
        let entry = self.subtitle_offset_entry.clone();
        self.subtitle_offset_entry_signal_handler_id = Some(entry.connect_value_changed(move |button| {
            f((button.value() * 1000000000_f64) as i64);
        }));
    }

    pub fn volume_changed(&self, volume: f64) {
        let button = &self.volume_button;
        let scale = button.clone().upcast::<gtk::ScaleButton>();
        if let Some(ref handler_id) = self.volume_signal_handler_id {
            glib::signal_handler_block(&scale, handler_id);
            scale.set_value(volume);
            glib::signal_handler_unblock(&scale, handler_id);
        }
    }

    pub fn audio_video_offset_changed(&self, offset: i64) {
        let entry = &self.audio_offset_entry;
        if let Some(ref handler_id) = self.audio_offset_entry_signal_handler_id {
            glib::signal_handler_block(entry, handler_id);
            entry.set_value(offset as f64 / 1000000000_f64);
            glib::signal_handler_unblock(entry, handler_id);
        }
    }

    pub fn subtitle_video_offset_changed(&self, offset: i64) {
        let entry = &self.subtitle_offset_entry;
        if let Some(ref handler_id) = self.subtitle_offset_entry_signal_handler_id {
            glib::signal_handler_block(entry, handler_id);
            entry.set_value(offset as f64 / 1000000000_f64);
            glib::signal_handler_unblock(entry, handler_id);
        }
    }

    pub fn set_position_range_value(&self, position: u64) {
        let range = self.progress_bar.clone().upcast::<gtk::Range>();
        if let Some(ref handler_id) = self.position_signal_handler_id {
            glib::signal_handler_block(&range, handler_id);
            range.set_value(position as f64);
            glib::signal_handler_unblock(&range, handler_id);
        }
    }

    pub fn set_audio_cover_art(&self, sample: &gst::Sample) -> Result<(), anyhow::Error> {
        let buffer = sample
            .buffer()
            .ok_or(anyhow::anyhow!("Failed to map cover art sample"))?;

        let mut temp_file = tempfile::NamedTempFile::new()?;
        let data = buffer.map_readable()?;
        temp_file.write_all(data.as_slice())?;

        let file = gio::File::for_path(temp_file.path().display().to_string());
        self.video_renderer.set_file(Some(&file));
        Ok(())
    }

    pub fn set_video_paintable(&self, paintable: &gdk::Paintable) {
        self.video_renderer.set_paintable(Some(paintable));
    }

    pub fn resize_video_renderer(&self, width: u32, height: u32) {
        let surface = self.window.surface().unwrap();
        if let Some(monitor) = self.video_renderer.display().monitor_at_surface(&surface) {
            let hidpi_scale = self.video_renderer.scale_factor() as f64;

            let monitor_geometry = monitor.geometry();
            let monitor_width = monitor_geometry.width() as f64 * hidpi_scale;
            let monitor_height = monitor_geometry.height() as f64 * hidpi_scale;
            let monitor_area = monitor_width * monitor_height;

            let video_width = width as f64;
            let video_height = height as f64;
            let video_area = video_width * video_height;

            let ratio: f64 = 0.55;
            let size_scale = f64::sqrt(monitor_area / video_area * ratio);

            let target_scale = f64::min(1.0, size_scale);
            let natural_width = video_width * target_scale;
            let natural_height = video_height * target_scale;

            if natural_width > 0.0 && natural_height > 0.0 {
                self.video_renderer
                    .set_size_request(natural_width as i32, natural_height as i32);
            }
        }
    }

    pub fn set_window_title(&self, title: &str) {
        self.window.set_title(Some(title));
    }

    pub fn set_position_range_end(&self, end: f64) {
        let progress_bar = &self.progress_bar;
        let range = progress_bar.clone().upcast::<gtk::Range>();
        if let Some(ref handler_id) = self.position_signal_handler_id {
            glib::signal_handler_block(&range, handler_id);
            range.set_range(0.0, end);
            glib::signal_handler_unblock(&range, handler_id);
        }

        // Force the GtkScale to recompute its label widget size.
        progress_bar.set_draw_value(false);
        progress_bar.set_draw_value(true);
    }

    pub fn display_about_dialog(&self) {
        let debug_info = DebugInfos::new();

        let mut builder = adw::AboutWindow::builder()
            .application_name("Glide")
            .developer_name("Philippe Normand")
            .artists(["Jakub Steiner"])
            .website("http://github.com/philn/glide")
            .issue_url("https://github.com/philn/glide/issues/new")
            .debug_info(debug_info.to_json().unwrap())
            .application(&self.app)
            .transient_for(&self.window);

        let version_env_var_name = if cfg!(feature = "devel") {
            "VERGEN_GIT_DESCRIBE"
        } else {
            "CARGO_PKG_VERSION"
        };
        if let Ok(version) = std::env::var(version_env_var_name) {
            builder = builder.version(version);
        }
        let dialog = builder.build();
        dialog.set_visible(true);
    }

    pub fn playback_state_changed(&self, playback_state: &PlaybackState) {
        match playback_state {
            PlaybackState::Paused => {
                self.pause_button.set_icon_name("media-playback-start-symbolic");
            }
            PlaybackState::Playing => {
                self.pause_button.set_icon_name("media-playback-pause-symbolic");
            }
            _ => {}
        };
    }

    pub fn update_subtitle_track_menu(&self, section: &gio::Menu) {
        // TODO: Would be nice to keep previous external subs in the menu.
        self.subtitle_track_menu.remove_all();
        self.subtitle_track_menu.append_section(None, section);
    }

    pub fn update_audio_track_menu(&self, section: &gio::Menu) {
        self.audio_track_menu.remove_all();
        self.audio_track_menu.append_section(None, section);
    }

    pub fn update_video_track_menu(&self, section: &gio::Menu) {
        self.video_track_menu.remove_all();
        self.video_track_menu.append_section(None, section);
    }

    pub fn clear_audio_visualization_menu(&self) {
        self.audio_visualization_menu.remove_all();
    }

    pub fn update_audio_visualization_menu(&self, section: &gio::Menu) {
        self.audio_visualization_menu.append_section(None, section);
        self.audio_visualization_menu.freeze();
    }

    pub fn mutable_audio_visualization_menu(&self) -> bool {
        self.audio_visualization_menu.is_mutable()
    }

    pub fn show_error_dialog(&self, report_path: Option<String>, debug: Option<String>) {
        let body = if report_path.is_some() {
            gettext("An error report was saved. If you decide to file a bug, please include the report file.")
        } else {
            let fall_back = gettext("Missing debug message");
            format!("{} {}", gettext("Debug informations:"), debug.expect(&fall_back))
        };
        let dialog = adw::MessageDialog::builder()
            .title(gettext("An error occurred"))
            .body(format!("{} {body}", gettext("Glide failed to play this media file.")))
            .decorated(true)
            .transient_for(&self.window)
            .build();

        if let Some(path_str) = report_path {
            let path = path::PathBuf::from(path_str);
            let dir_name = path.parent().unwrap().display();
            let label = path.file_name().unwrap().to_str().unwrap();
            let link_button = gtk4::LinkButton::builder()
                .label(label)
                .uri(format!("file://{dir_name}"))
                .build();
            dialog.set_extra_child(Some(&link_button));
        }
        dialog.add_response("cancel", &gettext("Cancel"));
        dialog.add_response("report", &gettext("Report"));
        dialog.connect_response(Some("report"), move |_dialog, _response| {
            let _ = open::that_detached("https://github.com/philn/glide/issues/new");
        });
        dialog.present();
    }
}

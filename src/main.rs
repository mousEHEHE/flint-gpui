#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use assets::Assets;
use gpui::prelude::*;
use gpui::{
    px, relative, size, AnyView, App, Application, AssetSource, Bounds, TitlebarOptions,
    WindowBounds, WindowOptions,
};
use gpui_component::{theme::ThemeMode, Root};

mod announcement;
mod app_discovery;
mod app_icon;
mod app_lock;
mod assets;
mod authorized_keys;
mod avatar;
mod core_errors;
mod file_associations;
mod file_edit;
mod file_open;
mod host_tools;
mod i18n;
mod import;
mod import_files;
mod logging;
mod mcp;
#[cfg(windows)]
mod native_window;
mod open_tabs;
mod preferences;
mod release_message;
mod release_notes;
mod self_update;
mod server_stats;
mod settings_sync;
#[cfg(unix)]
mod ssh_agents;
// Reads the Termius app's local database. Only Windows stores the vault key
// in a form flint can use; on macOS and Linux a signed-in Termius encrypts its
// hosts with an account key that is not kept locally, so the feature is
// Windows only. The termius-export JSON importer works on every platform.
#[cfg(windows)]
mod termius_local;
mod theme;
mod touch_id;
mod ui;
mod update;
mod version;
mod window_placement;

use flint_core::{
    account, connection, local_shell, root_sftp, shell, ssh, ssh_target, terminal_folder,
    text_encoding, tmux, totp, transfer_resume, vault, x11_forward,
};
use preferences::{Preferences, ThemePreference};
use ui::root_view::RootView;

fn main() {
    flint_core::app::set_version(version::CURRENT);

    vault::memory::disable_core_dumps();

    // Before anything that may print: stdout carries the protocol.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "mcp") {
        mcp::bridge::run();
    }

    logging::init();
    // Before the cleanup: it would remove the update that a running flint is installing.
    app_lock::claim_data_folder();
    std::thread::spawn(self_update::remove_leftovers);

    let platform = gpui_platform::current_platform(false);
    Application::with_platform(platform)
        .with_assets(Assets)
        .run(|cx: &mut App| {
            // The assets folder is embedded whole, so the font comes from
            // there and is not compiled in a second time.
            let fonts = [
                "fonts/CascadiaCode.ttf",
                // A theme that names it falls back to the default elsewhere.
                #[cfg(target_os = "macos")]
                "fonts/FlintMono.ttf",
                "fonts/CaskaydiaMonoNerdFontMono.ttf",
                "fonts/Inter-Regular.ttf",
                "fonts/Inter-Medium.ttf",
                "fonts/Inter-SemiBold.ttf",
                "fonts/Inter-Bold.ttf",
            ]
            .map(|path| {
                Assets
                    .load(path)
                    .expect("read the embedded assets")
                    .expect("the fonts are among the embedded assets")
            });
            cx.text_system()
                .add_fonts(fonts.into())
                .expect("load the bundled fonts");

            gpui_component::init(cx);
            crate::ui::terminal_view::init(cx);
            crate::ui::file_pane_keys::init(cx);
            crate::ui::app_view::init(cx);
            crate::ui::settings::init(cx);
            crate::ui::session_recording::finish_on_quit(cx);

            // Loaded before the vault so the unlock screen is already themed.
            let prefs = Preferences::load_or_default();
            i18n::set(prefs.language);
            let theme_preference = prefs.theme;
            cx.set_global(prefs);
            crate::ui::keymap::apply(cx);
            theme::init(cx);
            theme::apply_preference(theme_preference, None, cx);
            crate::ui::import_view::probe_termius(cx);

            let screen = cx.primary_display().map(|display| display.visible_bounds());
            let bounds = match screen {
                Some(screen) => {
                    let scale = Preferences::ui_scale(cx)
                        .unwrap_or_else(|| theme::auto_ui_scale(screen.size.width.into()));
                    Bounds::centered_at(
                        screen.center(),
                        theme::start_window_size(screen.size, scale),
                    )
                }
                None => Bounds::centered(None, size(px(1100.), px(700.)), cx),
            };
            let (display_id, bounds) = match window_placement::restored(cx) {
                Some((display, bounds)) => (Some(display), bounds),
                None => (None, WindowBounds::Windowed(bounds)),
            };
            cx.open_window(
                WindowOptions {
                    display_id,
                    window_bounds: Some(bounds),
                    window_min_size: Some(size(
                        px(window_placement::MIN_WIDTH),
                        px(window_placement::MIN_HEIGHT),
                    )),
                    titlebar: Some(TitlebarOptions {
                        title: Some("flint".into()),
                        appears_transparent: true,
                        // Centred in the 44px title row, as the hosts screen draws it.
                        traffic_light_position: Some(gpui::point(px(18.), px(15.))),
                    }),
                    // macOS: a movable window makes the native title bar drag-track
                    // every click in its strip before delivering it, which lags the
                    // title-bar buttons. Disable native moving; we drag the window
                    // ourselves via `start_window_move()` on the drag region.
                    // Windows must keep it: there the drag region only works
                    // because the platform maps it to a caption hit-test, and gpui
                    // skips that mapping when the window is not movable.
                    is_movable: !cfg!(target_os = "macos"),
                    window_background: theme::window_background(cx),
                    ..Default::default()
                },
                |window, cx| {
                    window
                        .observe_window_appearance(|window, cx| {
                            if cx.global::<Preferences>().theme == ThemePreference::System {
                                let mode = ThemeMode::from(window.appearance());
                                theme::apply_mode(mode, Some(window), cx);
                            }
                            theme::apply_window_background(window, cx);
                        })
                        .detach();

                    shell::set_window_visible(window.is_visible());
                    window
                        .observe_window_visibility(|visibility, _, _| {
                            tracing::debug!(?visibility, "window visibility changed");
                            shell::set_window_visible(visibility.is_visible());
                        })
                        .detach();

                    #[cfg(windows)]
                    native_window::keep_drag_smooth(window);
                    theme::apply_window_background(window, cx);
                    theme::sync_ui_scale(window, cx);
                    let view = cx.new(|cx| RootView::new(window, cx));
                    // gpui defaults every line box to 1.618x the font size, which
                    // makes rows a third taller than the text needs. The whole UI
                    // is chrome, not prose, so it inherits a tight line box here.
                    // Root paints the theme background under everything; where
                    // the window can blur, `RootView` paints `theme::root_fill`.
                    cx.new(|cx| {
                        cx.observe_window_bounds(window, |_, window, cx| {
                            window_placement::remember(window, cx)
                        })
                        .detach();
                        let mut root =
                            Root::new(AnyView::from(view), window, cx).line_height(relative(1.3));
                        root.text_style().font_fallbacks = theme::font_fallbacks();
                        if theme::can_blur() {
                            root.bg(gpui::transparent_black())
                        } else {
                            root
                        }
                    })
                },
            )
            .expect("open window");
            // Windows sets the icon on the window, which did not exist at the first apply.
            crate::app_icon::apply(cx);

            // Clicking a transfer notification should bring flint forward, not
            // just dismiss the banner.
            cx.on_system_notification_response(|_response, cx| {
                cx.activate(true);
            });

            cx.activate(true);
        });
}

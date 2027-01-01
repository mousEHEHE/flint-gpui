pub mod agent_question;
pub mod agent_service;
pub mod app_menu;
pub mod app_picker;
pub mod app_view;
pub mod auto_lock;
pub mod closed_tabs;
pub mod command_marks;
pub mod command_palette;
pub mod confirm_dialog;
pub mod context_menu;
pub mod controls;
pub mod create_vault_view;
pub mod feedback_view;
pub mod file_editor;
pub mod file_pane;
pub mod file_pane_keys;
pub mod file_preview;
pub mod file_selection;
pub mod file_text;
pub mod files_view;
pub mod folder_history;
pub mod forwards_popover;
pub(crate) mod grid_layout;
pub(crate) mod grid_tiles;
pub mod hidden_hosts;
pub mod host_color;
pub mod host_icon;
pub mod host_labels;
pub mod host_sharing;
pub mod image_paste;
pub mod import_view;
pub mod kept_transfers;
pub mod keyboard_layout;
pub mod keymap;
pub mod lock_screen;
pub mod motion;
pub mod mouse_report;
pub mod name_dialog;
pub(crate) mod notes_view;
pub mod onboarding_view;
pub mod passphrase_prompt;
pub mod password_strength;
pub mod peer_link;
pub mod phrase_panel;
pub mod phrase_view;
pub mod root_view;
mod save_output;
pub mod server_form;
pub mod server_panel;
pub mod server_session;
pub mod servers_view;
pub(crate) mod session_recording;
pub mod settings;
pub mod sftp_browser;
pub(crate) mod shared_typing;
pub mod shortcut_hints;
pub mod sidebar;
pub mod snippet_prompt;
pub mod sudo_prompt;
pub mod sync_picture;
pub mod sync_service;
pub mod tasks_popover;
pub mod terminal_element;
pub(crate) mod terminal_grid;
pub mod terminal_keymap;
pub mod terminal_link;
pub mod terminal_palette;
pub mod terminal_search;
pub mod terminal_suggestions;
pub mod terminal_tabs;
pub mod terminal_view;
pub mod theme_preview;
pub(crate) mod tmux_tabs;
pub mod transfer_conflict;
pub mod transfer_rate;
pub mod unlock_view;
pub mod update_consent_view;
pub mod update_service;
pub mod update_view;
pub mod whats_new_view;
pub mod window_chrome;

/// The chrome every dialog shares: the opaque floating surface, the hairline
/// meant for surfaces above the chrome, and the dialog radius.
/// gpui-component paints its own soft shadow over any we set here.
pub fn dialog_chrome(dialog: gpui_component::dialog::Dialog) -> gpui_component::dialog::Dialog {
    use gpui::prelude::*;

    dialog
        .bg(crate::theme::pop_surface())
        .border_color(crate::theme::float_border())
        .rounded(rems_from_px(crate::theme::dialog_radius()))
        .shadow(modal_shadow())
}

/// The chrome of a menu, popover or other small floating surface.
pub fn float_chrome<E: gpui::Styled>(element: E) -> E {
    element
        .bg(crate::theme::pop_surface())
        .border_1()
        .border_color(crate::theme::float_border())
        .rounded(rems_from_px(crate::theme::menu_radius()))
        .shadow(float_shadow())
}

/// The look of a card on a page: lit from above, with an edge.
pub fn raise<E: gpui::Styled>(element: E) -> E {
    element
        .bg(crate::theme::card_fill())
        .border_1()
        .border_color(crate::theme::border())
        .shadow(crate::theme::card_shadow())
}

/// Puts the text of a toast level with its icon, which gpui-component keeps 18px from the top.
pub const TOAST_PADDING: gpui::Pixels = gpui::px(17.);

/// A size that follows the interface scale; equals `px(value)` at 100%.
pub const fn rems_from_px(value: f32) -> gpui::Rems {
    gpui::rems(value / crate::theme::UI_REM_BASE)
}

/// For APIs that take only `Pixels`, such as a dialog's width.
pub fn scaled_px(value: gpui::Pixels, cx: &gpui::App) -> gpui::Pixels {
    value * crate::theme::rem_scale(cx)
}

/// Which side panel a drag resizes. Also the (empty) drag preview.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    Sidebar,
    ServerPanel,
}

impl ResizeEdge {
    /// `width` is in real pixels; it is stored in 100% units.
    pub fn set_width(self, width: f32, cx: &mut gpui::App) {
        self.set_unscaled_width(width / crate::theme::rem_scale(cx), cx);
    }

    fn set_unscaled_width(self, width: f32, cx: &mut gpui::App) {
        match self {
            Self::Sidebar => crate::preferences::Preferences::set_sidebar_width(width, cx),
            Self::ServerPanel => crate::preferences::Preferences::set_server_panel_width(width, cx),
        }
    }

    fn reset_width(self, cx: &mut gpui::App) {
        match self {
            Self::Sidebar => crate::preferences::Preferences::reset_sidebar_width(cx),
            Self::ServerPanel => {
                self.set_unscaled_width(crate::preferences::default_server_panel_width(), cx)
            }
        }
    }
}

impl gpui::Render for ResizeEdge {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::Empty
    }
}

/// A strip on the panel's inner edge. The parent row's `on_drag_move` does the
/// resizing; a double click puts the default width back.
pub fn resize_edge(edge: ResizeEdge) -> gpui::Stateful<gpui::Div> {
    use gpui::{div, prelude::*};

    let group = match edge {
        ResizeEdge::Sidebar => "sidebar-resize",
        ResizeEdge::ServerPanel => "server-panel-resize",
    };
    let line = div()
        .absolute()
        .top_0()
        .h_full()
        .w(rems_from_px(2.))
        .group_hover(group, |s| s.bg(crate::theme::accent()));
    let (strip, line) = match edge {
        ResizeEdge::Sidebar => (div().right_0(), line.right_0()),
        ResizeEdge::ServerPanel => (div().left_0(), line.left_0()),
    };
    strip
        .id(group)
        .group(group)
        .absolute()
        .top_0()
        .h_full()
        .w(rems_from_px(6.))
        .cursor_col_resize()
        .child(line)
        .on_drag(edge, |edge, _, _, cx| cx.new(|_| *edge))
        .on_click(move |event, window, cx| {
            if event.click_count() == 2 {
                edge.reset_width(cx);
                window.refresh();
            }
        })
}

pub const DIALOG_NARROW: gpui::Pixels = gpui::px(400.);
pub const DIALOG_WIDE: gpui::Pixels = gpui::px(480.);
/// For the dialogs with release notes: the list alone, and a highlight with its picture.
pub const DIALOG_NOTES: gpui::Pixels = gpui::px(580.);
pub const DIALOG_HIGHLIGHT: gpui::Pixels = gpui::px(680.);

/// The soft shadow a dialog casts, so every dialog sits at the same height.
/// Menus and popovers cast the lighter `float_shadow`, cards `theme::card_shadow`.
pub fn modal_shadow() -> Vec<gpui::BoxShadow> {
    drop_shadow(crate::theme::modal_shadow())
}

/// A menu's or popover's shadow: small surfaces sit just above the chrome,
/// and the dialog's shadow made a dark smudge around them.
pub fn float_shadow() -> Vec<gpui::BoxShadow> {
    drop_shadow(crate::theme::float_shadow())
}

fn drop_shadow(style: crate::theme::ShadowStyle) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: style.color,
        offset: gpui::point(gpui::px(0.), gpui::px(style.offset_y)),
        blur_radius: gpui::px(style.blur),
        spread_radius: gpui::px(0.),
        inset: false,
    }]
}

/// How tall a dialog's content may grow before it has to scroll.
///
/// gpui-component pins a dialog's top at a tenth of the window and gives it no
/// height cap of its own, so tall content just runs off the bottom, taking the
/// confirm buttons with it. This leaves room for that top offset, the dialog's
/// own 16px padding on each side and a matching gap at the bottom.
pub fn dialog_max_height(window: &gpui::Window) -> gpui::Pixels {
    let viewport = window.viewport_size().height;
    (viewport * 0.9 - gpui::px(48.)).max(gpui::px(200.))
}

/// `user@host`, with the port only when it is not 22.
pub fn ssh_address(username: &str, host: &str, port: u16) -> String {
    let host = bracket_ipv6(host);
    if port == 22 {
        format!("{username}@{host}")
    } else {
        format!("{username}@{host}:{port}")
    }
}

/// An IPv6 host needs brackets, or its colons read as the port separator.
pub fn bracket_ipv6(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

pub enum VaultState {
    Locked,
    AwaitingPhraseConfirmation {
        manager: crate::vault::VaultManager,
        phrase: crate::vault::RecoveryPhrase,
        is_rotation: bool,
    },
    Unlocked {
        manager: crate::vault::VaultManager,
    },
}

impl VaultState {
    pub fn manager(&self) -> Option<&crate::vault::VaultManager> {
        match self {
            VaultState::Unlocked { manager } => Some(manager),
            _ => None,
        }
    }

    pub fn manager_mut(&mut self) -> Option<&mut crate::vault::VaultManager> {
        match self {
            VaultState::Unlocked { manager } => Some(manager),
            _ => None,
        }
    }

    /// The phrase of a vault just made on this device is on screen.
    pub fn is_showing_first_phrase(&self) -> bool {
        matches!(
            self,
            VaultState::AwaitingPhraseConfirmation {
                is_rotation: false,
                ..
            }
        )
    }

    /// Go from `Unlocked` back to `Locked`, wiping the DEK and dropping the
    /// decrypted records. Any other state is left alone: a recovery phrase
    /// still waiting to be confirmed must not be thrown away.
    pub fn lock(&mut self) {
        if !matches!(self, VaultState::Unlocked { .. }) {
            return;
        }
        if let VaultState::Unlocked { manager } = std::mem::replace(self, VaultState::Locked) {
            manager.lock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::format::KdfParams;
    use crate::vault::{RecoveryPhrase, VaultManager};
    use secrecy::SecretString;

    fn new_vault(dir: &std::path::Path) -> (VaultManager, RecoveryPhrase) {
        VaultManager::create_with_params(
            &dir.join("vault.bin"),
            &SecretString::new("hunter2".to_string()),
            KdfParams {
                m_cost: 256,
                t_cost: 1,
                p_cost: 1,
            },
        )
        .unwrap()
    }

    #[test]
    fn every_font_size_is_on_the_scale() {
        const SCALE: [&str; 6] = ["11.", "12.", "13.", "15.", "17.", "20."];
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
        let mut files = Vec::new();
        crate::i18n::tests::rust_files(&folder, &mut files);
        for path in files {
            let code = crate::i18n::tests::shown_code(&path);
            for call in code.split("text_size(rems_from_px(").skip(1) {
                let size = call.split(')').next().unwrap();
                let is_number = size.starts_with(|c: char| c.is_ascii_digit());
                assert!(!is_number || SCALE.contains(&size), "{size} in {path:?}");
            }
            for helper in ["xs", "sm", "base", "lg", "xl"] {
                assert!(
                    !code.contains(&format!(".text_{helper}()")),
                    "text_{helper} in {path:?}"
                );
            }
        }
    }

    #[test]
    fn ssh_address_brackets_ipv6_and_hides_port_22() {
        assert_eq!(ssh_address("root", "example.com", 22), "root@example.com");
        assert_eq!(
            ssh_address("root", "example.com", 2222),
            "root@example.com:2222"
        );
        assert_eq!(ssh_address("root", "::1", 22), "root@[::1]");
        assert_eq!(ssh_address("root", "fe80::1", 2222), "root@[fe80::1]:2222");
        assert_eq!(
            ssh_address("root", "[fe80::1]", 2222),
            "root@[fe80::1]:2222"
        );
    }

    #[test]
    fn locking_an_unlocked_vault_drops_the_manager() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, _) = new_vault(dir.path());
        let mut state = VaultState::Unlocked { manager };

        state.lock();

        assert!(matches!(state, VaultState::Locked));
        assert!(state.manager().is_none());
    }

    #[test]
    fn locking_keeps_a_recovery_phrase_that_is_not_confirmed_yet() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, phrase) = new_vault(dir.path());
        let mut state = VaultState::AwaitingPhraseConfirmation {
            manager,
            phrase,
            is_rotation: false,
        };

        state.lock();

        assert!(matches!(
            state,
            VaultState::AwaitingPhraseConfirmation { .. }
        ));
    }

    #[test]
    fn only_a_new_vault_shows_its_first_phrase() {
        let awaiting = |is_rotation| {
            let dir = tempfile::tempdir().unwrap();
            let (manager, phrase) = new_vault(dir.path());
            VaultState::AwaitingPhraseConfirmation {
                manager,
                phrase,
                is_rotation,
            }
        };
        assert!(awaiting(false).is_showing_first_phrase());
        assert!(!awaiting(true).is_showing_first_phrase());
        assert!(!VaultState::Locked.is_showing_first_phrase());
    }

    #[test]
    fn locking_a_locked_vault_changes_nothing() {
        let mut state = VaultState::Locked;
        state.lock();
        assert!(matches!(state, VaultState::Locked));
    }
}

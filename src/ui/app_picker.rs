use gpui::prelude::*;
use gpui::{div, App, Context, Entity, EventEmitter, Window};
use gpui_component::{
    dialog::DialogAction,
    h_flex,
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _,
};
use std::path::PathBuf;

use crate::app_discovery::{discover_apps, DiscoveredApp};
use crate::core_errors::tr_error;
use crate::file_associations::SharedFileAssociations;
use crate::file_open::open_in_specific_app;
use crate::i18n::tr;
use crate::trf;
use crate::ui::{
    controls::{self, TabStop as _},
    rems_from_px,
};

pub struct AppPicker {
    extension: String,
    file_to_open: PathBuf,
    /// `None` until the list of installed apps has been read.
    apps: Option<Vec<DiscoveredApp>>,
    // Created lazily on first render since Window is needed for InputState::new.
    filter_input: Option<Entity<InputState>>,
    file_associations: SharedFileAssociations,
}

pub enum AppPickerEvent {
    Done,
    /// The chosen app could not be started; the text is for the user.
    OpenFailed(String),
}

impl EventEmitter<AppPickerEvent> for AppPicker {}

impl AppPicker {
    pub fn new(
        extension: String,
        file_to_open: PathBuf,
        file_associations: SharedFileAssociations,
        cx: &mut Context<Self>,
    ) -> Self {
        // Finding the apps reads several folders (the registry on Windows).
        cx.spawn(async move |this, cx| {
            let apps = cx.background_spawn(async { discover_apps() }).await;
            this.update(cx, |this, cx| {
                this.apps = Some(apps);
                cx.notify();
            })
            .ok();
        })
        .detach();

        Self {
            extension,
            file_to_open,
            apps: None,
            filter_input: None,
            file_associations,
        }
    }

    fn ensure_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(fi) = &self.filter_input {
            return fi.clone();
        }
        let fi = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Search apps\u{2026}")));
        cx.subscribe(&fi, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        self.filter_input = Some(fi.clone());
        fi
    }

    fn filtered_apps<'a>(&'a self, cx: &App) -> Vec<&'a DiscoveredApp> {
        let filter = self
            .filter_input
            .as_ref()
            .map(|fi| fi.read(cx).value().to_lowercase())
            .unwrap_or_default();
        self.apps
            .iter()
            .flatten()
            .filter(|a| {
                filter.is_empty()
                    || a.name.to_lowercase().contains(&filter)
                    || a.path.to_string_lossy().to_lowercase().contains(&filter)
            })
            .collect()
    }

    fn confirm_with(&mut self, app_path: PathBuf, cx: &mut Context<Self>) {
        self.file_associations
            .borrow_mut()
            .set(&self.extension, app_path.clone());
        if let Err(e) = self.file_associations.borrow().save() {
            tracing::warn!(?e, "failed to save file associations");
        }
        if let Err(e) = open_in_specific_app(&app_path, &self.file_to_open) {
            tracing::warn!(?e, app = %app_path.display(), "failed to open file with selected app");
            cx.emit(AppPickerEvent::OpenFailed(trf!(
                "Could not open the file in the chosen app: {e}",
                e = tr_error(&e)
            )));
            return;
        }
        cx.emit(AppPickerEvent::Done);
    }

    fn choose_another(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            #[cfg(target_os = "macos")]
            let extensions: &[&str] = &["app"];
            #[cfg(target_os = "windows")]
            let extensions: &[&str] = &["exe"];
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let extensions: &[&str] = &[];

            let picked = rfd::AsyncFileDialog::new()
                .set_title(tr("Choose application"))
                .add_filter(tr("Application"), extensions)
                .pick_file()
                .await;
            let Some(handle) = picked else { return };
            let app_path = handle.path().to_path_buf();
            this.update(cx, |this, cx| this.confirm_with(app_path, cx))
                .ok();
        })
        .detach();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(AppPickerEvent::Done);
    }
}

impl Render for AppPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let filter_input = self.ensure_filter_input(window, cx);
        let filtered = self.filtered_apps(cx);
        let empty_text = if self.apps.is_some() {
            tr("No apps found")
        } else {
            tr("Looking for apps\u{2026}")
        };
        let fg = cx.theme().foreground;
        // Title from the file itself: ".yml" for extensioned files, otherwise
        // the bare name (Dockerfile, Makefile) since `extension` would just be
        // the lowercased file name.
        let title = match self.file_to_open.extension().and_then(|s| s.to_str()) {
            Some(ext) if !ext.is_empty() => trf!("Open .{ext} files with", ext = ext),
            _ => {
                let name = self
                    .file_to_open
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(tr("file"));
                trf!("Open {name} with", name = name)
            }
        };

        v_flex()
            .gap(rems_from_px(10.))
            .child(controls::dialog_title(title))
            .child(controls::text_field(&filter_input))
            .child(if filtered.is_empty() {
                div()
                    .py(rems_from_px(12.))
                    .text_size(rems_from_px(13.))
                    .text_color(crate::theme::text_dim())
                    .child(empty_text)
                    .into_any_element()
            } else {
                v_flex()
                    .id("picker-app-list")
                    .max_h(rems_from_px(240.))
                    .overflow_y_scroll()
                    .p(rems_from_px(4.))
                    .gap(rems_from_px(crate::theme::row_gap()))
                    .border_1()
                    .border_color(crate::theme::border())
                    .rounded(rems_from_px(crate::theme::control_radius()))
                    .children(filtered.into_iter().enumerate().map(|(i, app)| {
                        let app_path = app.path.clone();
                        let name = app.name.clone();
                        h_flex()
                            .id(("app-row", i))
                            .tab_stop_ring()
                            .flex_none()
                            .h(rems_from_px(crate::theme::row_height_compact()))
                            .px(rems_from_px(8.))
                            .gap(rems_from_px(6.))
                            .items_center()
                            .rounded(rems_from_px(crate::theme::row_radius()))
                            .cursor_pointer()
                            .hover(|s| s.bg(crate::theme::row_hover()))
                            .active(|s| s.bg(crate::theme::row_selected()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems_from_px(13.))
                                    .text_color(fg)
                                    .child(name),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_with(app_path.clone(), cx);
                            }))
                    }))
                    .into_any_element()
            })
            .child(
                div().mt(rems_from_px(4.)).child(controls::dialog_footer(
                    DialogAction::new().child(
                        controls::quiet_button("picker-cancel", tr("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
                    DialogAction::new().child(
                        controls::quiet_button(
                            "picker-choose-another",
                            tr("Choose another\u{2026}"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.choose_another(cx))),
                    ),
                )),
            )
    }
}

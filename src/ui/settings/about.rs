use gpui::prelude::*;
use gpui::{div, App, ClipboardItem, Context, Window};
use gpui_component::{h_flex, tooltip::Tooltip, v_flex, Disableable as _, Icon};

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::preferences::{Preferences, UpdateChecks};
use crate::trf;
use crate::ui::rems_from_px;
use crate::ui::update_service::UpdateService;

use super::appearance::{apply_appearance, apply_language};
use super::common::{findable, note_line, row, wide_row};
use super::view::{SettingsView, SettingsViewEvent};
use crate::ui::controls::{self, group, TabStop as _};

/// Opens the preferences file, or shows it in Finder or Explorer. Writes
/// it first, so it exists and holds what the app shows.
fn open_settings_file(is_reveal: bool, cx: &mut App) {
    if let Err(e) = cx.global::<Preferences>().save() {
        tracing::warn!(?e, "failed to save preferences");
    }
    let Some(path) = Preferences::path() else {
        return;
    };
    // Finder and Explorer can take a moment to answer; keep the UI free.
    std::thread::spawn(move || {
        // No app for .json on this computer: show the file instead.
        if !is_reveal && crate::file_open::open_in_default_app(&path).is_ok() {
            return;
        }
        if let Err(e) = crate::file_open::reveal_in_file_manager(&path) {
            tracing::warn!(?e, path = %path.display(), "could not show the settings file");
        }
    });
}

impl SettingsView {
    pub(super) fn render_about(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let version = crate::version::label();
        let log_path = crate::logging::log_file_path();
        let log_file = log_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| tr("not available").to_string());
        let value = |text: String| {
            div()
                .max_w(rems_from_px(360.))
                .text_right()
                .text_size(rems_from_px(13.))
                .text_color(crate::theme::muted_gray())
                .child(text)
        };
        let path = div()
            .max_w(rems_from_px(360.))
            .text_right()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_middle()
            .font_family(crate::theme::mono_font())
            .text_size(rems_from_px(12.))
            .text_color(crate::theme::text_dim())
            .child(log_file);
        let path = match log_path.filter(|path| path.exists()) {
            Some(log_path) => path
                .id("about-log-file")
                .tab_stop_ring()
                .cursor_pointer()
                .hover(|style| style.text_color(crate::theme::text()).underline())
                .tooltip(|window, cx| {
                    Tooltip::new(tr(crate::ui::update_view::REVEAL_LABEL)).build(window, cx)
                })
                .on_click(move |_, _, _| {
                    let log_path = log_path.clone();
                    // Finder and Explorer can take a moment to answer; keep the UI free.
                    std::thread::spawn(move || {
                        if let Err(e) = crate::file_open::reveal_in_file_manager(&log_path) {
                            tracing::warn!(?e, path = %log_path.display(), "could not show the log file");
                        }
                    });
                })
                .into_any_element(),
            None => path.into_any_element(),
        };

        let whats_new = controls::quiet_button("about-whats-new", tr("What's new"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsViewEvent::ShowWhatsNew)));
        let version = h_flex()
            .gap(rems_from_px(8.))
            .child(value(version))
            .child(whats_new);

        let mut about_rows = vec![
            row(tr("Version"), None, version).into_any_element(),
            row(tr("License"), None, value("GPL-3.0-only".into())).into_any_element(),
            row(tr("Log file"), None, path).into_any_element(),
        ];
        if crate::update::platform().is_some() {
            about_rows.extend(self.render_update_check(cx));
        }

        let star = controls::quiet_button("about-star", tr("Star"))
            .icon(Icon::empty().path("icons/star.svg"))
            .on_click(|_, _, cx| cx.open_url(crate::logging::REPOSITORY_URL));
        let links = h_flex()
            .gap(rems_from_px(8.))
            .flex_wrap()
            .child(
                controls::quiet_button("about-repository", tr("Repository"))
                    .on_click(|_, _, cx| cx.open_url(crate::logging::REPOSITORY_URL)),
            )
            .child(
                controls::quiet_button("about-report-issue", tr("Report an issue"))
                    .on_click(|_, _, cx| cx.open_url(crate::logging::ISSUES_URL)),
            )
            .child(
                controls::quiet_button("about-copy-diagnostics", tr("Copy diagnostics")).on_click(
                    |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            crate::logging::diagnostics_text(),
                        ));
                    },
                ),
            );

        v_flex()
            .child(group("", about_rows))
            .child(group(tr("Settings"), self.render_settings_file(cx)))
            .child(group(
                tr("Help"),
                vec![
                    row(
                        tr("Like flint?"),
                        Some(tr("A star on GitHub helps other people find it.").into()),
                        star,
                    )
                    .into_any_element(),
                    findable(
                        tr("Help"),
                        controls::block(links).child(controls::description_text(tr(
                            "Diagnostics are just the version and your OS. The log file has \
                             host and user names, so look through it before you attach it.",
                        ))),
                    )
                    .into_any_element(),
                ],
            ))
            .child(
                controls::description_text(tr(
                    "flint is free software (GPL-3.0) with no warranty.",
                ))
                .mt(rems_from_px(16.)),
            )
    }

    fn render_settings_file(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let file_buttons = h_flex()
            .gap(rems_from_px(8.))
            .child(
                controls::quiet_button("settings-file-open", tr("Open"))
                    .on_click(|_, _, cx| open_settings_file(false, cx)),
            )
            .child(
                controls::quiet_button(
                    "settings-file-reveal",
                    tr(crate::ui::update_view::REVEAL_LABEL),
                )
                .on_click(|_, _, cx| open_settings_file(true, cx)),
            );
        let transfer_buttons = h_flex()
            .gap(rems_from_px(8.))
            .child(
                controls::quiet_button("settings-export", tr("Export settings…"))
                    .on_click(cx.listener(|this, _, window, cx| this.export_settings(window, cx))),
            )
            .child(
                controls::quiet_button("settings-import", tr("Import settings…"))
                    .on_click(cx.listener(|this, _, window, cx| this.import_settings(window, cx))),
            );
        vec![
            findable(
                tr("Settings file"),
                wide_row(
                    controls::row_label(tr("Settings file")),
                    tr("preferences.json. Hand edits apply at the next start."),
                    file_buttons,
                ),
            )
            .into_any_element(),
            v_flex()
                .child(findable(
                    tr("Export or import"),
                    wide_row(
                        controls::row_label(tr("Export or import")),
                        tr("The vault, sync and pinned hosts stay on each computer"),
                        transfer_buttons,
                    ),
                ))
                .children(note_line(&self.settings_file_note))
                .into_any_element(),
        ]
    }

    fn export_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let json = match cx.global::<Preferences>().export_json() {
            Ok(json) => json,
            Err(e) => {
                tracing::error!(?e, "failed to export settings");
                return;
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            let handle = rfd::AsyncFileDialog::new()
                .set_file_name("flint-settings.json")
                .add_filter("JSON", &["json"])
                .save_file()
                .await;
            let Some(handle) = handle else { return };
            let path = handle.path().to_path_buf();
            let shown = path.display().to_string();
            let written = cx
                .background_executor()
                .spawn(async move { std::fs::write(&path, json) })
                .await;
            let note = match written {
                Ok(()) => {
                    tracing::info!(path = %shown, "settings exported");
                    Ok(trf!("Exported to {shown}", shown = shown))
                }
                Err(e) => {
                    tracing::error!(?e, path = %shown, "failed to export settings");
                    Err(trf!("Could not save the file: {e}", e = tr_error(&e)))
                }
            };
            this.update(cx, |this, cx| {
                this.settings_file_note = Some(note);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn import_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let handle = rfd::AsyncFileDialog::new()
                .add_filter("JSON", &["json"])
                .pick_file()
                .await;
            let Some(handle) = handle else { return };
            let path = handle.path().to_path_buf();
            let read = cx
                .background_executor()
                .spawn(async move { std::fs::read(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let note = match read {
                    Ok(data) => this.apply_imported_settings(&data, window, cx),
                    Err(e) => Err(trf!("Could not read the file: {e}", e = tr_error(&e))),
                };
                this.settings_file_note = Some(note);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply_imported_settings(
        &mut self,
        data: &[u8],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let imported = Preferences::import_json(cx.global::<Preferences>(), data).map_err(|e| {
            tracing::warn!(?e, "settings import refused");
            trf!("Not imported: {e}", e = tr_error(&e))
        })?;
        Preferences::update(cx, |prefs| *prefs = imported);
        apply_language(window, cx);
        apply_appearance(window, cx);
        let command = Preferences::editor_command(cx);
        self.editor_command
            .update(cx, |input, cx| input.set_value(command, window, cx));
        tracing::info!("settings imported");
        Ok(tr("Settings imported").into())
    }

    /// The "Check for updates on start" preference, with a button to check
    /// right now and how the last check ended.
    fn render_update_check(&mut self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let is_automatic = Preferences::update_checks(cx) == Some(UpdateChecks::OnStart);
        let service = UpdateService::global(cx);
        let (is_checking, result, has_update, checked) = {
            let service = service.read(cx);
            // Only after a check that went well: an error line needs no "when".
            let checked = service
                .checked_at()
                .filter(|_| !service.is_checking)
                .and_then(|at| at.elapsed().ok())
                .and_then(|passed| std::time::Instant::now().checked_sub(passed))
                .map(|at| trf!(" \u{b7} checked {when}", when = super::ago(at)));
            (
                service.is_checking,
                service.result_line(is_automatic),
                service.release.is_some(),
                checked.unwrap_or_default(),
            )
        };

        let check_controls = h_flex()
            .gap(rems_from_px(8.))
            .items_center()
            .when(has_update, |el| {
                el.child(
                    controls::primary_button("about-view-update", tr("View update")).on_click(
                        cx.listener(|_, _, _, cx| cx.emit(SettingsViewEvent::ViewUpdate)),
                    ),
                )
            })
            .child(
                controls::quiet_button("about-check-now", tr("Check now"))
                    .loading(is_checking)
                    .disabled(is_checking)
                    .on_click(|_, _, cx| {
                        UpdateService::global(cx).update(cx, |service, cx| service.check(cx));
                    }),
            );

        vec![
            row(
                tr("Check for updates on start"),
                Some(tr("On start and every 6 hours. It sends only your OS name.").into()),
                controls::switch("about-check-for-updates", is_automatic, |is_on, _, cx| {
                    let answer = if is_on {
                        UpdateChecks::OnStart
                    } else {
                        UpdateChecks::Manual
                    };
                    UpdateService::global(cx)
                        .update(cx, |service, cx| service.set_update_checks(answer, cx));
                }),
            )
            .into_any_element(),
            row(
                tr("Updates"),
                Some(format!("{result}{checked}").into()),
                check_controls,
            )
            .into_any_element(),
        ]
    }
}

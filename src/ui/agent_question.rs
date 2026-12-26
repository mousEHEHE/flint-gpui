//! The question a coding agent's call waits for. It lies over everything in the window and
//! takes no keyboard focus, so a key pressed for something else never says yes.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{deferred, div, Context, Entity, Role, ScrollHandle, SharedString, Window};
use gpui_component::{h_flex, v_flex, ActiveTheme as _};

use crate::i18n::tr;
use crate::mcp::calls::Action;
use crate::mcp::escape::{shortened, visible, visible_line};
use crate::mcp::gate::{Choice, Question};
use crate::theme;
use crate::ui::agent_service::AgentService;
use crate::ui::app_view::AppView;
use crate::ui::file_pane::fmt_size;
use crate::ui::{controls, rems_from_px};
use crate::{trf, trn};

/// Above menus and dialogs.
const PRIORITY: usize = 100;
/// A click aimed at what was here before must not say yes.
const SETTLE_TIME: Duration = Duration::from_millis(600);
/// Characters of a new file's text that are shown.
const MAX_CONTENT: usize = 4000;

pub struct AgentQuestion {
    service: Entity<AgentService>,
    /// The call on the screen, and since when.
    shown: Option<(u64, Instant)>,
    scroll: ScrollHandle,
}

impl AgentQuestion {
    pub fn install(window: &Window, cx: &mut Context<AppView>) -> Entity<Self> {
        let service = AgentService::global(cx);
        let (app_view, window) = (cx.weak_entity(), window.window_handle());
        service.update(cx, |service, _| service.attach(app_view, window));
        cx.new(|cx| {
            cx.observe(&service, |this: &mut Self, service, cx| {
                let call = service.read(cx).question().map(|question| question.call);
                if this.shown.map(|(shown, _)| shown) != call {
                    this.shown = call.map(|call| (call, Instant::now()));
                    this.scroll = ScrollHandle::new();
                }
                cx.notify();
            })
            .detach();
            Self {
                service,
                shown: None,
                scroll: ScrollHandle::new(),
            }
        })
    }

    fn answer(&mut self, call: u64, choice: Choice, cx: &mut Context<Self>) {
        let is_settled = self
            .shown
            .is_some_and(|(shown, since)| shown == call && since.elapsed() >= SETTLE_TIME);
        if choice == Choice::Deny || is_settled {
            self.service
                .update(cx, |service, cx| service.answer(call, choice, cx));
        }
    }

    fn render_buttons(&self, call: u64, cx: &mut Context<Self>) -> impl IntoElement {
        // The call is part of the ids: focus must not pass on to the next question.
        let answer = |choice| cx.listener(move |this, _, _, cx| this.answer(call, choice, cx));
        let deny =
            controls::quiet_button(("agent-deny", call), tr("Deny")).on_click(answer(Choice::Deny));
        let until_locked = controls::quiet_button(
            ("agent-allow-host", call),
            tr("Allow on this host until locked"),
        )
        .on_click(answer(Choice::AllowUntilLocked));
        let once = controls::quiet_button(("agent-allow", call), tr("Allow once"))
            .on_click(answer(Choice::AllowOnce));
        controls::dialog_footer(
            deny,
            h_flex()
                .gap(rems_from_px(8.))
                .child(until_locked)
                .child(once),
        )
    }
}

impl Render for AgentQuestion {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let service = self.service.read(cx);
        let Some(question) = service.question() else {
            return div().absolute();
        };
        let (call, words) = (question.call, Words::of(question));
        let behind = service.questions_behind();
        let text = div()
            .id(("agent-text", call))
            .max_h(rems_from_px(260.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(rems_from_px(10.))
            .py(rems_from_px(8.))
            .rounded(rems_from_px(theme::control_radius()))
            .border_1()
            .border_color(theme::border())
            .bg(theme::field())
            .font_family(theme::mono_font())
            .text_size(rems_from_px(12.))
            .text_color(theme::text_editor())
            .child(words.text);
        let card = crate::ui::float_chrome(v_flex())
            .id("agent-question")
            .role(Role::AlertDialog)
            .aria_label(words.title.clone())
            .w(rems_from_px(560.))
            .max_w(gpui::relative(0.95))
            .p(rems_from_px(16.))
            .gap(rems_from_px(10.))
            .child(controls::dialog_title(words.title))
            .child(line(words.host))
            .child(controls::description_text(words.client))
            .children(
                words
                    .path
                    .map(|path| line(path).font_family(theme::mono_font())),
            )
            .child(controls::description_text(words.size))
            .child(text)
            .when(behind > 0, |card| {
                card.child(controls::description_text(trf!(
                    "Calls that wait behind this one: {behind}",
                    behind = behind
                )))
            })
            .child(self.render_buttons(call, cx));
        let scrim = cx.theme().overlay;
        let overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(scrim)
            .flex()
            .items_center()
            .justify_center()
            .child(card);
        div()
            .absolute()
            .inset_0()
            .child(deferred(overlay).with_priority(PRIORITY))
    }
}

fn line(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(rems_from_px(13.))
        .text_color(theme::text())
        .child(text.into())
}

/// What the card says. Nothing of it can hide or turn text.
struct Words {
    title: SharedString,
    host: String,
    client: String,
    path: Option<String>,
    /// How much there is to read below, so a long text cannot pass for a short one.
    size: String,
    text: String,
}

impl Words {
    fn of(question: &Question) -> Self {
        let (title, path, size, text) = match &question.action {
            Action::Run { command, .. } => {
                let size = trf!(
                    "{extent}. Scroll to read all of it.",
                    extent = extent(command)
                );
                // Longer than the command when something in it is written out.
                let text = visible(command);
                let size = match text.lines().count() {
                    ..=10 if text.len() < 600 => extent(command),
                    _ => size,
                };
                let title = tr("An AI agent wants to run a command");
                (title, None, size, text)
            }
            Action::Read { path } => {
                let title = tr("An AI agent wants to read a file");
                (title, None, tr("The path:").into(), visible_line(path))
            }
            Action::Write { path, content } => {
                let title = tr("An AI agent wants to write a file");
                let shown = content.chars().count().min(MAX_CONTENT);
                let size = match content.chars().nth(MAX_CONTENT) {
                    None => trf!("The new content, {extent}:", extent = extent(content)),
                    Some(_) => trf!(
                        "The new content is {extent}. Only its first {shown} characters are here:",
                        extent = extent(content),
                        shown = shown
                    ),
                };
                let text = visible(&shortened(content, MAX_CONTENT));
                (title, Some(visible_line(path)), size, text)
            }
        };
        let client = match question.client.trim() {
            "" => tr("The program did not give its name.").to_string(),
            name => trf!(
                "The program calls itself \u{201C}{name}\u{201D}. Flint cannot check that.",
                name = visible_line(name)
            ),
        };
        let name = visible_line(&question.label);
        let address = visible_line(&question.target.address());
        let host = match &question.jump {
            None => trf!("On {name} ({address})", name = name, address = address),
            Some(jump) => trf!(
                "On {name} ({address}), through jump host {jump}",
                name = name,
                address = address,
                jump = visible_line(jump)
            ),
        };
        Self {
            title: title.into(),
            host,
            client,
            path,
            size,
            text,
        }
    }
}

fn extent(text: &str) -> String {
    trn!(
        text.lines().count(),
        "{count} line, {size}",
        "{count} lines, {size}",
        size = fmt_size(text.len() as u64)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::gate::Target;

    fn words(client: &str, action: Action) -> Words {
        Words::of(&Question {
            call: 1,
            target: Target::for_test("web\u{202e}.example.com"),
            label: "we\u{200b}b\nx".into(),
            jump: None,
            client: client.into(),
            action,
        })
    }

    fn run(command: &str) -> Words {
        let timeout = Duration::from_secs(1);
        let command = command.to_string();
        words("claude-code", Action::Run { command, timeout })
    }

    #[test]
    fn nothing_on_the_card_can_hide() {
        let shown = run("ls\u{2066}\x1b[8m\nid");
        assert_eq!(shown.text, "ls\\u{2066}\\u{1b}[8m\nid");
        let host = "On we\\u{200b}b\\nx (root@web\\u{202e}.example.com:22)";
        assert_eq!(shown.host, host);
        let path = "/tmp/\u{202e}a\nb".to_string();
        let read = words("a\u{202e}b", Action::Read { path: path.clone() });
        assert_eq!(read.text, "/tmp/\\u{202e}a\\nb");
        assert!(read.client.contains("a\\u{202e}b"));
        assert!(words(" ", Action::Read { path })
            .client
            .contains("did not give"));
    }

    #[test]
    fn the_jump_host_is_named_and_an_ipv6_address_has_brackets() {
        let words = Words::of(&Question {
            call: 1,
            target: Target::for_test("2001:db8::1"),
            label: "web".into(),
            jump: Some("ga\u{202e}te".into()),
            client: String::new(),
            action: Action::Read { path: "/a".into() },
        });
        let host = "On web (root@[2001:db8::1]:22), through jump host ga\\u{202e}te";
        assert_eq!(words.host, host);
    }

    #[test]
    fn a_long_text_says_how_long_it_is() {
        let hidden = format!("true{}rm -rf /", "\n".repeat(200));
        let shown = run(&hidden);
        assert_eq!(shown.text, hidden);
        assert!(shown.size.starts_with("201 lines") && shown.size.contains("Scroll"));
        assert_eq!(run("uptime").size, "1 line, 6 B");
        // Short as sent, long as shown.
        let shown = run(&format!("true{}rm -rf /", "\u{2003}".repeat(100)));
        assert!(shown.text.len() > 800 && shown.size.contains("Scroll"));

        let write = |content: String| {
            let path = "/etc/motd".to_string();
            words("", Action::Write { path, content })
        };
        let short = write("hi".into());
        assert_eq!(short.path.as_deref(), Some("/etc/motd"));
        assert_eq!(
            (short.size.as_str(), short.text.as_str()),
            ("The new content, 1 line, 2 B:", "hi")
        );
        let long = write("я".repeat(MAX_CONTENT + 1));
        assert!(long.size.contains("Only its first 4000 characters"));
        assert_eq!(long.text.chars().count(), MAX_CONTENT + 1);
        assert!(long.text.ends_with('\u{2026}'));
    }
}

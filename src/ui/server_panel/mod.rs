//! The panel on the right of a session: what the server is and how busy it
//! is, and what the vault keeps for it. It reads the host over an exec
//! channel every two seconds, and only while it is on screen.

mod metrics;
mod snippets;
mod tools;
pub(crate) use tools::ServerTools;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    div, AnyElement, ClipboardItem, Context, Div, Entity, EventEmitter, Task, WeakEntity, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
};

use crate::host_tools::Tool;
use crate::i18n::tr;
use crate::key;
use crate::preferences::{PanelSection, Preferences};
use crate::server_stats::{self, Sample, SystemInfo};
use crate::ssh::SshConnection;
use crate::theme;
use crate::ui::context_menu::{ContextMenuItem, PopoverMenu};
use crate::ui::controls::TabStop as _;
use crate::ui::rems_from_px;
use crate::ui::server_session::ServerSession;
use crate::ui::VaultState;

const TICK: Duration = Duration::from_secs(2);
/// The first two readings come this fast, so the numbers and the graphs show
/// within a second of opening: each reading needs the sample before it.
const FIRST_READINGS_DELAY: Duration = Duration::from_millis(500);
/// How often to look again while the session is still connecting.
const CONNECT_RETRY: Duration = Duration::from_millis(500);
/// Two minutes of points.
const HISTORY_LEN: usize = 60;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Snippets,
    Tools,
}

pub enum ServerPanelEvent {
    RunSnippet(uuid::Uuid),
}

/// One point of the graphs.
#[derive(Clone, Copy)]
struct Reading {
    cpu: f64,
    memory: f64,
    rx: f64,
    tx: f64,
}

pub struct ServerPanel {
    session: WeakEntity<ServerSession>,
    vault_state: Entity<VaultState>,
    tab: Tab,
    info: Option<SystemInfo>,
    /// The host printed no `/proc/stat`: only the system info shows.
    is_unsupported: bool,
    last_sample: Option<Sample>,
    history: VecDeque<Reading>,
    snippet_editor: Option<snippets::SnippetEditor>,
    pub(crate) tools: Entity<ServerTools>,
    is_sections_menu_open: bool,
    /// When the sections menu last closed itself, so the click on its button
    /// that closed it does not open it again.
    sections_menu_dismissed_at: Option<Instant>,
    /// Polling stops when the panel is off screen: hidden, or its tab is not
    /// in front. Every poll ends in a redraw, which keeps this fresh. `None`
    /// until the first render.
    last_rendered: Option<Instant>,
    /// Wakes the poll loop when the panel comes back on screen.
    wake: mpsc::UnboundedSender<()>,
    _poll_task: Task<()>,
}

enum NextStep {
    Read(Poll),
    Wait(Duration),
}

struct Poll {
    connection: SshConnection,
    needs_info: bool,
    needs_sample: bool,
}

impl EventEmitter<ServerPanelEvent> for ServerPanel {}

impl ServerPanel {
    pub fn new(
        session: WeakEntity<ServerSession>,
        vault_state: Entity<VaultState>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The snippets and the connection rows show what the vault holds.
        cx.observe(&vault_state, |_, _, cx| cx.notify()).detach();
        // Sections shown or hidden in Settings.
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        let tools = cx.new(|cx| tools::ServerTools::new(session.clone(), cx));
        let (wake, mut woken) = mpsc::unbounded();
        let poll_task = cx.spawn(async move |this, cx| {
            let mut delay = Duration::ZERO;
            loop {
                // A wake from `render` cuts the wait short.
                let timer = cx.background_executor().timer(delay);
                futures::future::select(timer, woken.next()).await;
                while woken.try_recv().is_ok() {}
                let Ok(step) = this.update(cx, |panel, cx| panel.next_step(cx)) else {
                    break;
                };
                let poll = match step {
                    NextStep::Read(poll) => poll,
                    NextStep::Wait(wait) => {
                        delay = wait;
                        continue;
                    }
                };
                let (info, sample) = read_host(&poll).await;
                let Ok(next) = this.update(cx, |panel, cx| {
                    panel.take_output(info, sample, cx);
                    panel.delay_after_poll()
                }) else {
                    break;
                };
                delay = next;
            }
        });
        Self {
            session,
            vault_state,
            tab: Tab::Overview,
            info: None,
            is_unsupported: false,
            last_sample: None,
            history: VecDeque::with_capacity(HISTORY_LEN),
            snippet_editor: None,
            tools,
            is_sections_menu_open: false,
            sections_menu_dismissed_at: None,
            last_rendered: None,
            wake,
            _poll_task: poll_task,
        }
    }

    fn is_on_screen(&self) -> bool {
        self.last_rendered
            .is_some_and(|rendered| rendered.elapsed() <= TICK * 2)
    }

    fn next_step(&self, cx: &Context<Self>) -> NextStep {
        // Off screen, the next render wakes the loop.
        if !self.is_on_screen() {
            return NextStep::Wait(TICK);
        }
        let connection = self
            .session
            .upgrade()
            .and_then(|session| session.read(cx).connection.clone());
        let Some(connection) = connection else {
            return NextStep::Wait(CONNECT_RETRY);
        };
        let needs_info = self.info.is_none();
        let needs_sample = !self.is_unsupported && is_any_metric_shown(cx);
        if !needs_info && !needs_sample {
            return NextStep::Wait(TICK);
        }
        NextStep::Read(Poll {
            connection,
            needs_info,
            needs_sample,
        })
    }

    /// Wakes the poll loop, which waits while the panel is off screen. After
    /// a long while the graphs start over, as the old line would join the new.
    fn come_back_on_screen(&mut self) {
        let is_long_gone = self
            .last_rendered
            .is_none_or(|rendered| rendered.elapsed() > TICK * 5);
        if is_long_gone {
            self.history.clear();
        }
        self.wake.unbounded_send(()).ok();
    }

    fn delay_after_poll(&self) -> Duration {
        if self.last_sample.is_some() && self.history.len() < 2 {
            FIRST_READINGS_DELAY
        } else {
            TICK
        }
    }

    fn take_output(
        &mut self,
        info: Option<String>,
        sample: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(info) = info.filter(|info| !info.trim().is_empty()) {
            let info = server_stats::parse_info(&info);
            tracing::debug!(host = %info.hostname, os = ?info.os_name, "server panel read the system info");
            self.info = Some(info);
        }
        // Empty output is a failed read, such as a channel refused for now.
        if let Some(output) = sample.filter(|output| !output.trim().is_empty()) {
            match server_stats::parse_sample(&output) {
                Some(sample) => self.add_sample(sample),
                None => {
                    tracing::info!(
                        "the host has no /proc/stat, so the server panel shows no metrics"
                    );
                    self.is_unsupported = true;
                }
            }
        }
        cx.notify();
    }

    fn add_sample(&mut self, sample: Sample) {
        if let Some(previous) = &self.last_sample {
            // The host's own clock: the time on the wire would make the rates jump.
            let elapsed = sample.uptime.saturating_sub(previous.uptime);
            // Off screen for a while: rates over the whole gap would not be
            // what the host does now.
            if elapsed > TICK * 5 {
                self.history.clear();
                self.last_sample = Some(sample);
                return;
            }
            if self.history.len() == HISTORY_LEN {
                self.history.pop_front();
            }
            self.history.push_back(Reading {
                cpu: server_stats::cpu_percent(&previous.cpu, &sample.cpu) as f64,
                memory: share(sample.memory.used(), sample.memory.total),
                rx: server_stats::bytes_per_second(previous.net_rx, sample.net_rx, elapsed),
                tx: server_stats::bytes_per_second(previous.net_tx, sample.net_tx, elapsed),
            });
        }
        self.last_sample = Some(sample);
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    pub(crate) fn show_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.set_tab(Tab::Tools, cx);
        self.tools.update(cx, |tools, cx| tools.pick(tool, cx));
    }

    /// The Snippets tab can be hidden in Settings.
    fn visible_tab(&self, cx: &gpui::App) -> Tab {
        let is_snippets_shown = Preferences::is_panel_section_shown(PanelSection::Snippets, cx);
        match self.tab {
            Tab::Snippets if !is_snippets_shown => Tab::Overview,
            tab => tab,
        }
    }

    fn render_header(&self, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .gap(rems_from_px(6.))
            .child(self.render_tabs(cx))
            .child(self.render_sections_menu(cx))
    }

    /// Picks which blocks the panel shows. Stays open while toggling.
    fn render_sections_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let trigger = Button::new("server-panel-sections")
            .ghost()
            .small()
            .size(rems_from_px(24.))
            .icon(Icon::empty().path("icons/sliders-horizontal.svg"))
            .tooltip(tr("Choose what the panel shows"))
            .on_click(cx.listener(|this, _, _, cx| {
                // The menu closes on mouse-down, before this click arrives.
                let is_toggled_off = this
                    .sections_menu_dismissed_at
                    .take()
                    .is_some_and(|at| at.elapsed() < Duration::from_millis(200));
                this.is_sections_menu_open = !this.is_sections_menu_open && !is_toggled_off;
                cx.notify();
            }));
        let items = PanelSection::ALL
            .into_iter()
            .enumerate()
            .map(|(ix, section)| {
                let is_shown = Preferences::is_panel_section_shown(section, cx);
                let item = ContextMenuItem::new(
                    ("server-panel-section", ix),
                    section.label(),
                    move |_, _, cx| Preferences::set_panel_section_shown(section, !is_shown, cx),
                );
                if is_shown {
                    item.icon("icons/check.svg")
                } else {
                    item
                }
            });
        PopoverMenu::new(
            "server-panel-sections-menu",
            self.is_sections_menu_open,
            trigger,
        )
        .items(items)
        .on_dismiss(cx.listener(|this, _, _, cx| {
            this.is_sections_menu_open = false;
            this.sections_menu_dismissed_at = Some(Instant::now());
            cx.notify();
        }))
    }

    fn render_tabs(&self, cx: &Context<Self>) -> impl IntoElement {
        let visible_tab = self.visible_tab(cx);
        let option = |id: &'static str, tab: Tab, label: &'static str| {
            segment(id, label, visible_tab == tab, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx)))
        };
        let is_snippets_shown = Preferences::is_panel_section_shown(PanelSection::Snippets, cx);
        segments()
            .child(option(
                "server-panel-overview",
                Tab::Overview,
                tr("Overview"),
            ))
            .when(is_snippets_shown, |el| {
                el.child(option(
                    "server-panel-snippets",
                    Tab::Snippets,
                    tr("Snippets"),
                ))
            })
            .child(option("server-panel-tools", Tab::Tools, tr("Tools")))
    }

    /// The vault entry of the session's host.
    fn server_id(&self, cx: &gpui::App) -> Option<uuid::Uuid> {
        let session = self.session.upgrade()?;
        uuid::Uuid::parse_str(&session.read(cx).server_id).ok()
    }
}

impl Render for ServerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.is_on_screen() {
            self.come_back_on_screen();
        }
        self.last_rendered = Some(Instant::now());
        let content = match self.visible_tab(cx) {
            Tab::Overview => self.render_overview(cx),
            Tab::Snippets => self.render_snippets(window, cx),
            Tab::Tools => vec![self.tools.clone().into_any_element()],
        };
        v_flex()
            .relative()
            .w_full()
            .flex_none()
            .h_full()
            .bg(theme::inspector_background())
            .child(crate::ui::servers_view::seam_line())
            .child(
                div()
                    .flex_none()
                    .px(rems_from_px(12.))
                    .pt(rems_from_px(10.))
                    .pb(rems_from_px(6.))
                    .child(self.render_header(cx)),
            )
            .child(
                v_flex()
                    .id("server-panel-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(rems_from_px(12.))
                    .pt(rems_from_px(6.))
                    .pb(rems_from_px(12.))
                    .gap(rems_from_px(8.))
                    .children(content),
            )
    }
}

/// The system info and a sample, as far as `poll` asks for them: the output
/// for each, which is one and the same when both are read at once.
async fn read_host(poll: &Poll) -> (Option<String>, Option<String>) {
    let script = match (poll.needs_info, poll.needs_sample) {
        (true, true) => format!(
            "{}{}",
            server_stats::INFO_SCRIPT,
            server_stats::SAMPLE_SCRIPT
        ),
        (true, false) => server_stats::INFO_SCRIPT.to_string(),
        (false, _) => server_stats::SAMPLE_SCRIPT.to_string(),
    };
    let answer = poll
        .connection
        .run_script(&script, None, COMMAND_TIMEOUT)
        .await;
    let output = answer.ok().map(|output| output.stdout);
    (
        output.clone().filter(|_| poll.needs_info),
        output.filter(|_| poll.needs_sample),
    )
}

/// The track that holds a row of [`segment`]s.
fn segments() -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .p(rems_from_px(2.))
        .gap(rems_from_px(2.))
        .rounded(rems_from_px(theme::control_radius()))
        .bg(theme::field())
}

fn segment(
    id: &'static str,
    label: &'static str,
    is_active: bool,
    cx: &gpui::App,
) -> gpui::Stateful<Div> {
    let hover_color = crate::theme::muted_gray();
    div()
        .id(id)
        .flex_1()
        .tab_button()
        .h(rems_from_px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(theme::row_radius()))
        .text_size(rems_from_px(12.))
        .cursor_pointer()
        .text_color(if is_active {
            cx.theme().foreground
        } else {
            theme::text_dim()
        })
        .when(is_active, |el| el.bg(theme::row_selected()))
        .when(!is_active, |el| {
            el.hover(|s| s.bg(theme::row_hover()).text_color(hover_color))
        })
        .child(label)
}

/// A small icon button at the end of a row.
fn row_button(
    id: impl Into<gpui::ElementId>,
    icon: &'static str,
    tip: &'static str,
    cx: &gpui::App,
) -> gpui::Stateful<Div> {
    let text = cx.theme().foreground;
    div()
        .id(id)
        .flex_none()
        .size(rems_from_px(24.))
        .tab_button()
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems_from_px(theme::row_radius()))
        .text_color(crate::theme::muted_gray())
        .cursor_pointer()
        .hover(move |s| s.bg(theme::element_hover()).text_color(text))
        .active(|s| s.bg(theme::element_active()))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(Icon::empty().path(icon).size(rems_from_px(13.)))
}

fn section_title(text: &'static str) -> Div {
    div()
        .text_size(rems_from_px(12.))
        .font_semibold()
        .text_color(theme::muted_gray())
        .child(text)
}

/// A block of the panel on a card of its own.
fn section() -> Div {
    card().p(rems_from_px(12.))
}

/// Rows on one card, with a hairline between two. The hover plate of a row stays inside.
fn row_card(rows: Vec<AnyElement>) -> Div {
    card().children(crate::ui::controls::with_hairlines(rows).map(|row| row.p(rems_from_px(4.))))
}

fn card() -> Div {
    v_flex()
        .flex_none()
        .rounded(rems_from_px(theme::control_radius() + 2.))
        .border_1()
        .border_color(theme::card_edge())
        .bg(theme::card())
}

fn note(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .py(rems_from_px(8.))
        .text_size(rems_from_px(12.))
        .text_color(theme::text_dim())
        .child(text.into())
}

/// A click copies the value.
fn info_row(
    ix: usize,
    key: &'static str,
    value: String,
    cx: &Context<ServerPanel>,
) -> impl IntoElement {
    let copied = value.clone();
    h_flex()
        .id(("server-info", ix))
        .tab_button()
        .gap(rems_from_px(12.))
        .px(rems_from_px(6.))
        .mx(rems_from_px(-6.))
        .py(rems_from_px(3.))
        .rounded(rems_from_px(theme::row_radius()))
        .cursor_pointer()
        .hover(|s| s.bg(theme::row_hover()))
        .active(|s| s.bg(theme::element_active()))
        .child(
            div()
                .flex_none()
                .text_size(rems_from_px(12.))
                .text_color(crate::theme::muted_gray())
                .child(key),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_size(rems_from_px(12.))
                .text_color(cx.theme().foreground)
                .child(value),
        )
        .tooltip(|window, cx| Tooltip::new(tr("Copy")).build(window, cx))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone())))
}

/// `part` as a share of `whole`, 0 to 100.
fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    part as f64 / whole as f64 * 100.0
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = [key!("B"), key!("KB"), key!("MB"), key!("GB"), key!("TB")];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 {
        format!("{value:.0} {}", tr(UNITS[unit]))
    } else {
        format!("{value:.1} {}", tr(UNITS[unit]))
    }
}

/// The live readings feed only these sections; with all of them hidden the
/// server is not asked every two seconds.
fn is_any_metric_shown(cx: &gpui::App) -> bool {
    [
        PanelSection::Cpu,
        PanelSection::Memory,
        PanelSection::Network,
        PanelSection::Disks,
    ]
    .into_iter()
    .any(|section| Preferences::is_panel_section_shown(section, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_keep_three_figures_at_most() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(3_300_000_000), "3.1 GB");
        assert_eq!(format_bytes(150 * 1024 * 1024), "150 MB");
    }
}

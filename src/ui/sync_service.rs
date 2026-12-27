//! Keeps the open vault in step with the sync account: runs a round when
//! something changed, on a timer, and right after unlock. Also owns the
//! sign-in, so closing Settings while the browser is open does not lose it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use secrecy::SecretString;
use uuid::Uuid;

use crate::account::api::JoinRequest;
use crate::account::flow::{
    create_vault_for, log_out_quietly, retry_registered, sign_in_problem, take_in, Created,
    PreVaultError, Round, RoundWork, UnsavedVault,
};
use crate::account::team::{self, TeamError, TeamKeys};
use crate::account::{self, AccountError, Api, GitHubStep, OAuthError};
use crate::avatar;
use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::preferences::Preferences;
use crate::settings_sync;
use crate::ui::VaultState;
use crate::vault::sync::{
    AdoptedAccount, InviteSecret, PendingJoin, Registration, TeamContext, TeamUpdate,
};
use crate::vault::{RecoveryPhrase, SettingsState, SidebarLayout, VaultError, VaultManager};
use crate::{key, trf};

/// How often the vault is checked for edits to send.
const TICK: Duration = Duration::from_secs(20);
/// A slider drag or a run of clicks in Settings goes up as one settings version.
const SETTINGS_SEND_DELAY: Duration = Duration::from_secs(2);
/// How often the server is asked for changes when nothing was edited here.
const PULL_INTERVAL: Duration = Duration::from_secs(120);
/// How long to leave the server alone after a failed round.
const RETRY_DELAY: Duration = Duration::from_secs(60);
/// A round that leaves work behind is followed by another right away, but
/// only this many times: two devices editing one host must not spin forever.
const MAX_ROUNDS_IN_A_ROW: u8 = 3;
/// Coming back to the window checks the teams again, but not more often
/// than this: switching apps back and forth must not hit the server.
const REFRESH_AFTER: Duration = Duration::from_secs(30);

pub enum SignIn {
    Idle,
    /// Waiting for the user to finish with GitHub in the browser.
    Browser,
    /// GitHub is done; the password is needed to open or create the account.
    Password(Arc<GitHubStep>),
    Working(Arc<GitHubStep>),
}

pub struct SyncService {
    vault_state: Entity<VaultState>,
    /// The signed-in login's GitHub picture, once it is loaded.
    pub avatar: Option<Arc<gpui::Image>>,
    avatar_login: Option<String>,
    is_avatar_loading: bool,
    pub sign_in: SignIn,
    pub sign_in_error: Option<String>,
    is_cancelled: Arc<AtomicBool>,
    /// Counts sign-in attempts, so an answer to a cancelled one is ignored.
    attempt: u64,
    /// Counts sign-outs and deleted vaults, so an answer meant for one
    /// account or vault is not given to the next.
    generation: u64,
    /// An account made while the vault got locked. The server already has
    /// it, with a recovery phrase the user has not seen, so it is installed
    /// and the phrase shown as soon as the vault opens again.
    owed_registration: Option<(Registration, RecoveryPhrase)>,
    /// A new account whose vault write failed. The server has its recovery
    /// phrase, so a retry must use these same keys.
    unsaved_vault: Option<(Arc<GitHubStep>, Box<UnsavedVault>)>,
    pub is_syncing: bool,
    pub last_synced: Option<Instant>,
    /// The rounds chained after unlock or sign-in still run. A team vault
    /// often comes only in the third.
    is_first_series: bool,
    pub sync_error: Option<String>,
    retry_after: Option<Instant>,
    rounds_left: u8,
    was_unlocked: bool,
    teams_checked: Option<Instant>,
    /// A team action is running, or it is done and the teams are being
    /// fetched again. The pane shows a spinner for the whole stretch, so a
    /// row does not sit there looking alive after its button was pressed.
    pub is_team_busy: bool,
    is_settling: bool,
    pub team_error: Option<String>,
    /// Shown once after a team action that has something to say.
    pub team_notice: Option<String>,
    /// People waiting to be let into a team, by team. Each was checked
    /// against the secret of an invite link made on this device.
    pub join_requests: BTreeMap<Uuid, Vec<(Uuid, JoinRequest)>>,
    /// The sidebar layout the preferences and the vault last agreed on.
    sidebar_seen: SidebarLayout,
    /// The synced settings, as portable JSON, that the preferences and the vault last agreed on.
    settings_seen: String,
    settings_send_task: Option<Task<()>>,
}

/// Something the user asked to do with a team.
pub enum TeamAction {
    Create {
        name: String,
    },
    Invite {
        team_id: Uuid,
    },
    Revoke {
        team_id: Uuid,
        invite_id: Uuid,
    },
    Join {
        link: String,
    },
    Accept {
        team_id: Uuid,
        invite_id: Uuid,
        request: JoinRequest,
    },
    Remove {
        team_id: Uuid,
        user_ids: Vec<Uuid>,
    },
    SetRole {
        team_id: Uuid,
        user_id: Uuid,
        role: &'static str,
    },
    HandOver {
        team_id: Uuid,
        user_id: Uuid,
    },
    Leave {
        team_id: Uuid,
    },
    Delete {
        team_id: Uuid,
    },
    AddVault {
        team_id: Uuid,
        name: String,
    },
    RenameVault {
        team_id: Uuid,
        vault_id: Uuid,
        name: String,
    },
    DeleteVault {
        team_id: Uuid,
        vault_id: Uuid,
    },
    /// The plain members who see the vault from now on.
    SetAccess {
        team_id: Uuid,
        vault_id: Uuid,
        user_ids: Vec<Uuid>,
    },
}

enum TeamDone {
    Created(TeamUpdate),
    Invited(Uuid, InviteSecret),
    Joined(String, PendingJoin),
    Changed,
}

struct GlobalSyncService(Entity<SyncService>);

impl Global for GlobalSyncService {}

enum SignInEvent {
    OpenBrowser(String),
    Done(Result<GitHubStep, AccountError>),
}

enum Opened {
    Registered(Registration, RecoveryPhrase),
    Adopted(AdoptedAccount),
}

/// Run blocking work on its own thread and hand the result to async code.
fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> async_channel::Receiver<T> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.try_send(work());
    });
    rx
}

impl SyncService {
    pub fn install(vault_state: Entity<VaultState>, cx: &mut App) {
        let service = cx.new(|cx| Self::new(vault_state, cx));
        cx.set_global(GlobalSyncService(service));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalSyncService>().0.clone()
    }

    /// While true, an empty host list may only mean they have not arrived yet.
    pub fn is_first_sync_running(&self) -> bool {
        self.is_syncing && self.is_first_series
    }

    fn new(vault_state: Entity<VaultState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&vault_state, |this, vault_state, cx| {
            this.follow_vault_sidebar(cx);
            this.send_settings_soon(cx);
            this.refresh_avatar(cx);
            let is_unlocked = vault_state.read(cx).manager().is_some();
            let just_unlocked = is_unlocked && !this.was_unlocked;
            this.was_unlocked = is_unlocked;
            if !just_unlocked {
                return;
            }
            // A new session pulls its personal vault first again. See `is_first_pull`.
            this.last_synced = None;
            this.is_first_series = true;
            match this.owed_registration.take() {
                Some((registration, phrase)) => {
                    let installed = vault_state.update(cx, |vault_state, cx| {
                        cx.notify();
                        install(vault_state, Opened::Registered(registration, phrase))
                    });
                    if let Err(e) = installed {
                        tracing::error!(
                            ?e,
                            "could not attach the sync account made before the lock"
                        );
                        this.sign_in_error = Some(trf!(
                            "The sync account was created, but this vault could not be attached \
                             to it: {e}. Sign in with GitHub again.",
                            e = tr_error(&e)
                        ));
                    }
                }
                None => this.refresh_all(cx),
            }
        })
        .detach();
        cx.observe_global::<Preferences>(|this, cx| {
            this.send_sidebar_layout(cx);
            this.send_settings_soon(cx);
        })
        .detach();

        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK).await;
            if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                break;
            }
        })
        .detach();

        Self {
            vault_state,
            avatar: None,
            avatar_login: None,
            is_avatar_loading: false,
            sign_in: SignIn::Idle,
            sign_in_error: None,
            is_cancelled: Arc::new(AtomicBool::new(false)),
            attempt: 0,
            generation: 0,
            owed_registration: None,
            unsaved_vault: None,
            is_syncing: false,
            last_synced: None,
            is_first_series: false,
            sync_error: None,
            retry_after: None,
            rounds_left: 0,
            was_unlocked: false,
            teams_checked: None,
            is_team_busy: false,
            is_settling: false,
            team_error: None,
            team_notice: None,
            join_requests: BTreeMap::new(),
            sidebar_seen: preferred_sidebar_layout(cx),
            settings_seen: preferred_settings_json(cx),
            settings_send_task: None,
        }
    }

    /// A settings edit here goes to the other devices once it settles.
    fn send_settings_soon(&mut self, cx: &mut Context<Self>) {
        if preferred_settings_json(cx) == self.settings_seen {
            return;
        }
        self.settings_send_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTINGS_SEND_DELAY).await;
            this.update(cx, |this, cx| this.send_settings(false, cx))
                .ok();
        }));
    }

    /// Puts this device's settings into the vault as a new version. A seed only fills an empty
    /// slot and dates itself 0, so any edit on another device wins over it.
    fn send_settings(&mut self, is_seed: bool, cx: &mut Context<Self>) {
        let json = preferred_settings_json(cx);
        // Since the timer started, a version from another device was applied.
        if json == self.settings_seen && !is_seed {
            return;
        }
        let updated_at = if is_seed {
            0
        } else {
            crate::ui::sidebar::unix_now()
        };
        let device_id = settings_sync::own_device_id(cx);
        let state = settings_sync::state_of(cx.global::<Preferences>(), device_id, updated_at);
        let version = state.version;
        // Locked: the unlock sends it.
        let is_sent = self.vault_state.update(cx, |vault_state, _| {
            let vault = vault_state.manager_mut()?;
            if is_seed {
                vault.seed_synced_settings(state);
            } else {
                vault.set_synced_settings(state);
            }
            Some(())
        });
        if is_sent.is_some() {
            self.settings_seen = json;
            settings_sync::mark_applied(version, cx);
        }
    }

    /// No device has uploaded settings yet: this one's go up, losing to any later edit.
    pub fn seed_settings(&mut self, cx: &mut Context<Self>) {
        self.send_settings(true, cx);
    }

    /// Applies another device's settings here without sending them back as an edit of ours.
    pub fn take_synced_settings(&mut self, remote: &SettingsState, cx: &mut Context<Self>) {
        let applied = settings_sync::apply_portable(
            cx.global::<Preferences>(),
            &remote.json,
            settings_sync::is_same_os(remote),
            settings_sync::font_check(cx),
        );
        self.settings_seen = settings_sync::portable_json(&applied);
        let version = remote.version;
        Preferences::update(cx, |prefs| {
            *prefs = applied;
            prefs.applied_settings_version = Some(version);
        });
    }

    /// A sidebar edit here goes into the vault, and from there to the other devices.
    fn send_sidebar_layout(&mut self, cx: &mut Context<Self>) {
        let layout = preferred_sidebar_layout(cx);
        if layout == self.sidebar_seen {
            return;
        }
        // Locked: `follow_vault_sidebar` sends it after the unlock.
        let is_sent = self.vault_state.update(cx, |vault_state, _| {
            let vault = vault_state.manager_mut()?;
            vault.set_sidebar_layout(layout.clone());
            Some(())
        });
        if is_sent.is_some() {
            self.sidebar_seen = layout;
        }
    }

    /// A layout pulled from another device goes into the preferences. The first unlock after
    /// an upgrade seeds the vault with the layout this device had.
    fn follow_vault_sidebar(&mut self, cx: &mut Context<Self>) {
        let preferred = preferred_sidebar_layout(cx);
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        match vault.sidebar_layout().cloned() {
            Some(synced) if synced != self.sidebar_seen => {
                self.sidebar_seen = synced.clone();
                if synced != preferred {
                    Preferences::update(cx, |prefs| prefs.set_sidebar_layout(&synced));
                }
            }
            Some(_) => self.send_sidebar_layout(cx),
            None if preferred != Preferences::default().sidebar_layout() => {
                self.sidebar_seen = preferred.clone();
                self.vault_state.update(cx, |vault_state, _| {
                    if let Some(vault) = vault_state.manager_mut() {
                        vault.seed_sidebar_layout(preferred);
                    }
                });
            }
            None => {}
        }
    }

    /// Follow the signed-in login: drop the old picture, show the one on disk
    /// at once, and fetch a new one when it is missing or old.
    fn refresh_avatar(&mut self, cx: &mut Context<Self>) {
        let wanted = self
            .vault_state
            .read(cx)
            .manager()
            .and_then(|vault| vault.sync_state())
            .filter(|state| state.session_token.is_some())
            .map(|state| state.github_login.to_ascii_lowercase())
            .filter(|login| avatar::is_valid_login(login));
        if wanted == self.avatar_login {
            return;
        }
        self.avatar = None;
        self.avatar_login = wanted.clone();
        cx.notify();
        if let Some(login) = wanted {
            self.load_avatar(login, cx);
        }
    }

    // The first fetch can fail with the network still down; the server
    // answering is the sign to try again.
    fn retry_avatar(&mut self, cx: &mut Context<Self>) {
        if self.avatar.is_some() || self.is_avatar_loading {
            return;
        }
        if let Some(login) = self.avatar_login.clone() {
            self.load_avatar(login, cx);
        }
    }

    fn load_avatar(&mut self, login: String, cx: &mut Context<Self>) {
        self.is_avatar_loading = true;
        cx.spawn(async move |this, cx| {
            let name = login.clone();
            let cached = in_background(move || avatar::read_cache(&name))
                .recv()
                .await
                .ok()
                .flatten();
            let is_stale = cached.as_ref().is_none_or(|cached| cached.is_stale);
            if let Some(cached) = cached {
                show_avatar(&this, cx, &login, cached.image);
            }
            if is_stale {
                let name = login.clone();
                match in_background(move || avatar::fetch(&name)).recv().await {
                    Ok(Ok(image)) => show_avatar(&this, cx, &login, image),
                    Ok(Err(e)) => tracing::debug!(?e, "could not fetch the avatar"),
                    Err(_) => {}
                }
            }
            let _ = this.update(cx, |this, _| this.is_avatar_loading = false);
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.retry_after.is_some_and(|at| Instant::now() < at) {
            return;
        }
        if self.is_settling {
            // Nothing to wait for when the vault got locked or signed out.
            let can_check = self
                .vault_state
                .read(cx)
                .manager()
                .is_some_and(|v| v.team_context().is_some());
            if !can_check {
                self.settle(cx);
                return;
            }
            self.rounds_left = MAX_ROUNDS_IN_A_ROW;
            self.run_round(cx);
            return;
        }
        let is_pull_due = self
            .last_synced
            .is_none_or(|at| at.elapsed() >= PULL_INTERVAL);
        let has_edits = self
            .vault_state
            .read(cx)
            .manager()
            .is_some_and(VaultManager::has_unsynced_changes);
        // A refresh asked for while a round was running is picked up here.
        let is_refresh_owed = self.teams_checked.is_none();
        if is_pull_due || has_edits || is_refresh_owed {
            self.rounds_left = MAX_ROUNDS_IN_A_ROW;
            self.run_round(cx);
        }
    }

    pub fn sync_now(&mut self, cx: &mut Context<Self>) {
        self.rounds_left = MAX_ROUNDS_IN_A_ROW;
        self.run_round(cx);
    }

    /// Fetch the teams as well as the items. A plain round checks the teams
    /// only every couple of minutes, so a host shared a moment ago would not
    /// show up yet.
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        self.teams_checked = None;
        self.sync_now(cx);
    }

    /// `refresh_all` on the next tick. Right after a wake the network may
    /// not be back yet.
    pub fn refresh_soon(&mut self) {
        self.teams_checked = None;
    }

    /// `refresh_all` for things that happen on their own, such as the window
    /// coming to the front.
    pub fn refresh_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.retry_after.is_some_and(|at| Instant::now() < at) {
            return;
        }
        if self
            .teams_checked
            .is_some_and(|at| at.elapsed() < REFRESH_AFTER)
        {
            return;
        }
        self.refresh_all(cx);
    }

    fn run_round(&mut self, cx: &mut Context<Self>) {
        if self.is_syncing || self.rounds_left == 0 {
            return;
        }
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        let is_teams_due = self
            .teams_checked
            .is_none_or(|at| at.elapsed() >= PULL_INTERVAL);
        let Some(work) = RoundWork::plan(vault, is_teams_due, self.last_synced.is_some()) else {
            return;
        };
        if work.is_team_check() {
            self.teams_checked = Some(Instant::now());
        }

        self.rounds_left -= 1;
        self.is_syncing = true;
        cx.notify();

        let round = in_background(move || work.run(&Api::shared()));
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let Ok(round) = round.recv().await else {
                // Without this the round would look like it runs forever.
                tracing::error!("sync round stopped without an answer");
                this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.is_syncing = false;
                        this.is_first_series = false;
                        this.sync_error = Some(tr("Sync stopped unexpectedly.").into());
                        this.retry_after = Some(Instant::now() + RETRY_DELAY);
                        if this.is_settling {
                            this.settle(cx);
                        }
                        cx.notify();
                    }
                })
                .ok();
                return;
            };
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.finish_round(round, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn settle(&mut self, cx: &mut Context<Self>) {
        self.is_settling = false;
        self.is_team_busy = false;
        cx.notify();
    }

    fn finish_round(&mut self, round: Round, cx: &mut Context<Self>) {
        self.is_syncing = false;
        let was_team_check = matches!(round, Round::Teams(..));
        let was_team_check_ok = matches!(round, Round::Teams(_, Ok(Some(_))));
        let outcome: Result<bool, String> = self.vault_state.update(cx, |vault_state, cx| {
            // Locked while the round ran. Nothing is lost: the next round
            // after unlock fetches the same changes again.
            let Some(vault) = vault_state.manager_mut() else {
                return Ok(false);
            };
            if let Round::Teams(_, Ok(Some(checked))) = &round {
                self.join_requests = checked.join_requests.clone();
            }
            let (has_more, changed) = take_in(vault, round)?;
            if changed {
                cx.notify();
            }
            Ok(has_more)
        });

        match outcome {
            Ok(has_more) => {
                self.sync_error = None;
                self.retry_after = None;
                self.last_synced = Some(Instant::now());
                self.retry_avatar(cx);
                if was_team_check && self.is_settling {
                    self.settle(cx);
                }
                let (rounds_left, is_chained) = next_round(
                    self.rounds_left,
                    self.is_settling,
                    was_team_check_ok,
                    has_more,
                    self.teams_checked.is_none(),
                );
                self.rounds_left = rounds_left;
                if is_chained {
                    self.run_round(cx);
                }
            }
            Err(message) => {
                tracing::warn!(error = %message, "sync round failed");
                self.sync_error = Some(tr_error(&message));
                self.retry_after = Some(Instant::now() + RETRY_DELAY);
                if self.is_settling {
                    self.settle(cx);
                }
            }
        }
        // No round chained: the series is over.
        if !self.is_syncing {
            self.is_first_series = false;
        }
        cx.notify();
    }

    pub fn start_sign_in(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.sign_in, SignIn::Idle) {
            return;
        }
        self.sign_in = SignIn::Browser;
        self.sign_in_error = None;
        self.is_cancelled = Arc::new(AtomicBool::new(false));
        self.attempt += 1;
        let attempt = self.attempt;
        cx.notify();

        let (tx, rx) = async_channel::unbounded();
        let is_cancelled = self.is_cancelled.clone();
        std::thread::spawn(move || {
            let open_browser = |url| {
                let _ = tx.try_send(SignInEvent::OpenBrowser(url));
            };
            let step = account::github_sign_in(
                &Api::shared(),
                open_browser,
                &is_cancelled,
                account::Landing::Page,
            );
            let _ = tx.try_send(SignInEvent::Done(step));
        });

        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let handled = this.update(cx, |this, cx| {
                    // Cancelled since: this belongs to an attempt nobody waits for.
                    if this.attempt != attempt {
                        return;
                    }
                    match event {
                        SignInEvent::OpenBrowser(url) => cx.open_url(&url),
                        SignInEvent::Done(step) => this.finish_github(step, cx),
                    }
                });
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn finish_github(&mut self, step: Result<GitHubStep, AccountError>, cx: &mut Context<Self>) {
        match step {
            Ok(step) => self.sign_in = SignIn::Password(Arc::new(step)),
            Err(AccountError::OAuth(OAuthError::Cancelled)) => self.sign_in = SignIn::Idle,
            Err(e) => {
                tracing::warn!(error = %e, "GitHub sign-in failed");
                self.sign_in = SignIn::Idle;
                self.sign_in_error = Some(tr_error(&e));
            }
        }
        cx.notify();
    }

    pub fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some((_, unsaved)) = self.unsaved_vault.take() {
            tracing::warn!("dropping a new sync account whose vault was never saved");
            log_out_quietly(unsaved.state.session_token.clone());
        }
        self.is_cancelled.store(true, Ordering::Relaxed);
        self.attempt += 1;
        self.sign_in = SignIn::Idle;
        self.sign_in_error = None;
        cx.notify();
    }

    /// Open the account with `password`, or create it when GitHub said the
    /// user has none.
    pub fn submit_password(&mut self, password: SecretString, cx: &mut Context<Self>) {
        let SignIn::Password(step) = &self.sign_in else {
            return;
        };
        let step = step.clone();
        let Some(slot) = self
            .vault_state
            .read(cx)
            .manager()
            .map(VaultManager::password_slot)
        else {
            return;
        };

        self.sign_in = SignIn::Working(step.clone());
        self.sign_in_error = None;
        cx.notify();

        // Argon2id and two requests: a second or two.
        let opened = in_background({
            let step = step.clone();
            move || {
                let api = Api::shared();
                if step.is_new {
                    account::register(&api, &step, &slot, &password)
                        .map(|(registration, phrase)| Opened::Registered(registration, phrase))
                } else {
                    account::sign_in(&api, &step, &password).map(Opened::Adopted)
                }
            }
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let Ok(opened) = opened.recv().await else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.finish_password(step, opened, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn finish_password(
        &mut self,
        step: Arc<GitHubStep>,
        opened: Result<Opened, AccountError>,
        cx: &mut Context<Self>,
    ) {
        let is_locked = self.vault_state.read(cx).manager().is_none();
        let opened = match opened {
            Ok(Opened::Registered(registration, phrase)) if is_locked => {
                self.owed_registration = Some((registration, phrase));
                self.sign_in = SignIn::Idle;
                cx.notify();
                return;
            }
            other => other,
        };
        let installed = opened.and_then(|opened| {
            self.vault_state.update(cx, |vault_state, cx| {
                cx.notify();
                install(vault_state, opened).map_err(AccountError::Vault)
            })
        });

        match installed {
            Ok(()) => {
                tracing::info!(login = %step.github_login, is_new = step.is_new, "signed in to sync");
                crate::touch_id::save_key_again(&self.vault_state, cx);
                self.sign_in = SignIn::Idle;
                self.sync_error = None;
                self.retry_after = None;
                self.sync_now(cx);
            }
            Err(e) => {
                tracing::warn!(error = %e, "sync sign-in failed");
                self.show_sign_in_error(&step, &e);
            }
        }
        cx.notify();
    }

    fn show_sign_in_error(&mut self, step: &Arc<GitHubStep>, error: &AccountError) {
        // Another password will not help these: GitHub has to be asked again.
        let is_stale = matches!(
            error,
            AccountError::Api(api)
                if matches!(api.code(), Some("ticket_invalid" | "account_exists"))
        );
        self.sign_in = if is_stale {
            SignIn::Idle
        } else {
            SignIn::Password(step.clone())
        };
        self.sign_in_error = Some(tr_error(sign_in_problem(error, step.is_new)));
    }

    /// Only before a vault exists; `submit_password` is for an open vault.
    pub fn create_vault_with_account(&mut self, password: SecretString, cx: &mut Context<Self>) {
        let SignIn::Password(step) = &self.sign_in else {
            return;
        };
        let step = step.clone();
        if !matches!(self.vault_state.read(cx), VaultState::Locked) {
            return;
        }

        self.sign_in = SignIn::Working(step.clone());
        self.sign_in_error = None;
        cx.notify();

        let created = in_background({
            let step = step.clone();
            move || {
                let path = crate::vault::default_vault_path().map_err(AccountError::Vault)?;
                create_vault_for(&path, &step, &password)
            }
        });
        self.await_created_vault(step, created, cx);
    }

    pub fn has_unsaved_vault(&self) -> bool {
        self.unsaved_vault.is_some()
    }

    pub fn save_unsaved_vault(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.sign_in, SignIn::Idle)
            || !matches!(self.vault_state.read(cx), VaultState::Locked)
        {
            return;
        }
        let Some((step, unsaved)) = self.unsaved_vault.take() else {
            return;
        };

        self.sign_in = SignIn::Working(step.clone());
        self.sign_in_error = None;
        cx.notify();

        let created = in_background(move || retry_registered(*unsaved));
        self.await_created_vault(step, created, cx);
    }

    fn await_created_vault(
        &self,
        step: Arc<GitHubStep>,
        created: async_channel::Receiver<Result<Created, PreVaultError>>,
        cx: &mut Context<Self>,
    ) {
        // No attempt check: a vault that comes back is already on disk and
        // must be shown.
        cx.spawn(async move |this, cx| {
            let Ok(created) = created.recv().await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.finish_vault_with_account(step, created, cx);
            })
            .ok();
        })
        .detach();
    }

    fn finish_vault_with_account(
        &mut self,
        step: Arc<GitHubStep>,
        created: Result<Created, PreVaultError>,
        cx: &mut Context<Self>,
    ) {
        match created {
            Ok(created) => self.show_created_vault(&step, created, cx),
            Err(PreVaultError::Account(e)) => {
                tracing::warn!(error = %e, "sign-in before a vault failed");
                self.show_sign_in_error(&step, &e);
            }
            Err(PreVaultError::VaultExists) => {
                tracing::warn!("a vault appeared before the sign-in could make one");
                // No error: the unlock screen shows the vault that is there.
                self.sign_in = SignIn::Idle;
                self.sign_in_error = None;
                // RootView checks the disk again.
                self.vault_state.update(cx, |_, cx| cx.notify());
            }
            Err(PreVaultError::NotSaved(e)) => {
                tracing::error!(?e, "signed in, but the vault was not saved");
                self.sign_in = SignIn::Idle;
                self.sign_in_error = Some(trf!(
                    "Signed in, but the vault could not be saved: {e}.",
                    e = tr_error(&e)
                ));
                // A failed write may leave a file. RootView shows it, so nothing overwrites it.
                self.vault_state.update(cx, |_, cx| cx.notify());
            }
            Err(PreVaultError::RegisteredNotSaved(e, unsaved)) => {
                tracing::error!(?e, "account created, but the vault was not saved");
                self.unsaved_vault = Some((step, unsaved));
                self.sign_in = SignIn::Idle;
                self.sign_in_error = Some(trf!(
                    "Your flint account was created, but the vault could not be saved: {e}. \
                     Fix the problem, then try again.",
                    e = tr_error(&e)
                ));
                self.vault_state.update(cx, |_, cx| cx.notify());
            }
        }
        cx.notify();
    }

    fn show_created_vault(&mut self, step: &GitHubStep, created: Created, cx: &mut Context<Self>) {
        self.sign_in = SignIn::Idle;
        if !matches!(self.vault_state.read(cx), VaultState::Locked) {
            // RootView finds the file on disk.
            tracing::error!("a vault was made from the account, but another one is open");
            return;
        }
        tracing::info!(login = %step.github_login, is_new = step.is_new, "vault made from the sync account");
        self.sync_error = None;
        self.retry_after = None;
        // The vault state observer runs the first round.
        self.vault_state.update(cx, |vault_state, cx| {
            *vault_state = match created {
                Created::Opened(manager) => VaultState::Unlocked { manager },
                Created::WithPhrase(manager, phrase) => VaultState::AwaitingPhraseConfirmation {
                    manager,
                    phrase,
                    is_rotation: false,
                },
            };
            cx.notify();
        });
    }

    /// Do something with a team. `password` is the master password: needed
    /// the first time the account uses teams, and to leave or delete one.
    pub fn team_action(
        &mut self,
        action: TeamAction,
        password: Option<SecretString>,
        cx: &mut Context<Self>,
    ) {
        if self.is_team_busy {
            return;
        }
        let Some(vault) = self.vault_state.read(cx).manager() else {
            return;
        };
        let Some(context) = vault.team_context() else {
            return;
        };
        let slot = vault.password_slot();
        self.is_team_busy = true;
        self.team_error = None;
        self.team_notice = None;
        cx.notify();

        let done = in_background(move || {
            let auth_key = match password.map(|password| slot.open(&password)) {
                Some(Ok(opened)) => Some(opened.auth_key),
                Some(Err(_)) => return Err(tr("Wrong master password.").to_string()),
                None => None,
            };
            run_team_action(&Api::shared(), &context, auth_key, action).map_err(|e| {
                tracing::warn!(error = %e, "a team action failed");
                team_problem(&e)
            })
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let Ok(done) = done.recv().await else { return };
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.finish_team_action(done, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn finish_team_action(
        &mut self,
        done: Result<(TeamKeys, TeamDone), String>,
        cx: &mut Context<Self>,
    ) {
        let stored = done.and_then(|(keys, done)| {
            self.vault_state.update(cx, |vault_state, cx| {
                cx.notify();
                let Some(vault) = vault_state.manager_mut() else {
                    return Err(tr("The vault was locked first.").to_string());
                };
                let mut notice = None;
                let saved = vault.set_key_seed(keys.seed()).and_then(|()| match done {
                    TeamDone::Created(team) => vault.add_team(team),
                    TeamDone::Invited(id, invite) => vault.add_invite(id, invite),
                    TeamDone::Joined(name, join) => {
                        notice = Some(trf!(
                            "Asked to join {name}. You are in once the person who sent the \
                             link opens flint and accepts.",
                            name = name
                        ));
                        vault.add_join(join)
                    }
                    TeamDone::Changed => Ok(()),
                });
                saved
                    .map(|()| notice)
                    .map_err(|e| trf!("Could not save the vault: {reason}", reason = tr_error(&e)))
            })
        });
        match stored {
            Ok(notice) => {
                self.team_notice = notice;
                // Stay busy until the teams were fetched again: only then
                // does the pane show what the action changed.
                self.is_settling = true;
            }
            Err(message) => {
                self.team_error = Some(message);
                self.is_team_busy = false;
            }
        }
        self.teams_checked = None;
        self.sync_now(cx);
        cx.notify();
    }

    /// Forget the account on this device. Records stay in the vault and on
    /// the server.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        let signed_out = self.vault_state.update(cx, |vault_state, cx| {
            let vault = vault_state.manager_mut()?;
            let token = vault.sync_state()?.session_token.clone();
            if let Err(e) = vault.sign_out() {
                tracing::error!(?e, "failed to save the vault after signing out of sync");
            }
            cx.notify();
            Some(token)
        });
        // No account here (or a locked vault): a sign-in that is under way
        // is not this account's, and its answer must still land.
        let Some(token) = signed_out else { return };
        log_out_quietly(token);
        self.forget_account(cx);
    }

    /// The vault was deleted. Whatever was going on belonged to it: a
    /// sign-in half done, an account owed to it, a team action, its errors.
    /// The next vault starts with none of that.
    pub fn forget_vault(&mut self, cx: &mut Context<Self>) {
        self.cancel_sign_in(cx);
        self.owed_registration = None;
        self.forget_account(cx);
    }

    /// Drop what belonged to the account: a round or a team action still
    /// running, the teams, the errors. Their answers are ignored from here on.
    fn forget_account(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        // The answer to a password that is being checked is ignored as well.
        if matches!(self.sign_in, SignIn::Working(_)) {
            self.sign_in = SignIn::Idle;
        }
        self.is_syncing = false;
        self.last_synced = None;
        self.is_first_series = true;
        self.sync_error = None;
        self.retry_after = None;
        self.rounds_left = 0;
        self.teams_checked = None;
        self.is_team_busy = false;
        self.is_settling = false;
        self.team_error = None;
        self.team_notice = None;
        self.join_requests.clear();
        cx.notify();
    }
}

fn run_team_action(
    api: &Api,
    context: &TeamContext,
    auth_key: Option<[u8; 32]>,
    action: TeamAction,
) -> Result<(TeamKeys, TeamDone), TeamError> {
    let keys = team::ensure_keys(api, context, auth_key.as_ref())?;
    let needs_password = || auth_key.ok_or(TeamError::PasswordNeeded);
    let done = match action {
        TeamAction::Create { name } => TeamDone::Created(team::create(api, context, &keys, &name)?),
        TeamAction::Invite { team_id } => {
            let (id, invite) = team::invite(api, context, &keys, team_id)?;
            TeamDone::Invited(id, invite)
        }
        TeamAction::Revoke { team_id, invite_id } => {
            team::revoke(api, context, team_id, invite_id)?;
            TeamDone::Changed
        }
        TeamAction::Join { link } => {
            let (name, join) = team::join(api, context, &keys, &link)?;
            TeamDone::Joined(name, join)
        }
        TeamAction::Accept {
            team_id,
            invite_id,
            request,
        } => {
            team::accept(api, context, &keys, team_id, invite_id, &request)?;
            TeamDone::Changed
        }
        TeamAction::Remove { team_id, user_ids } => {
            team::remove(api, context, &keys, team_id, &user_ids)?;
            TeamDone::Changed
        }
        TeamAction::SetRole {
            team_id,
            user_id,
            role,
        } => {
            team::set_role(api, context, &keys, team_id, user_id, role)?;
            TeamDone::Changed
        }
        TeamAction::HandOver { team_id, user_id } => {
            team::hand_over(api, context, &keys, team_id, user_id)?;
            TeamDone::Changed
        }
        TeamAction::Leave { team_id } => {
            team::leave(api, context, team_id, &needs_password()?)?;
            TeamDone::Changed
        }
        TeamAction::Delete { team_id } => {
            team::delete(api, context, team_id, &needs_password()?)?;
            TeamDone::Changed
        }
        TeamAction::AddVault { team_id, name } => {
            team::add_vault(api, context, &keys, team_id, &name)?;
            TeamDone::Changed
        }
        TeamAction::RenameVault {
            team_id,
            vault_id,
            name,
        } => {
            team::rename_vault(api, context, &keys, team_id, vault_id, &name)?;
            TeamDone::Changed
        }
        TeamAction::DeleteVault { team_id, vault_id } => {
            // The server asks for no password here. It was checked on this
            // device before the action started; this only insists it was given.
            needs_password()?;
            team::delete_vault(api, context, &keys, team_id, vault_id)?;
            TeamDone::Changed
        }
        TeamAction::SetAccess {
            team_id,
            vault_id,
            user_ids,
        } => {
            team::set_access(api, context, &keys, team_id, vault_id, &user_ids)?;
            TeamDone::Changed
        }
    };
    Ok((keys, done))
}

fn preferred_settings_json(cx: &App) -> String {
    cx.try_global::<Preferences>().map_or_else(
        || settings_sync::portable_json(&Preferences::default()),
        settings_sync::portable_json,
    )
}

fn preferred_sidebar_layout(cx: &App) -> SidebarLayout {
    cx.try_global::<Preferences>().map_or_else(
        || Preferences::default().sidebar_layout(),
        Preferences::sidebar_layout,
    )
}

/// The rounds left after a round that worked, and whether another runs now.
fn next_round(
    rounds_left: u8,
    is_settling: bool,
    was_team_check_ok: bool,
    has_more: bool,
    is_refresh_owed: bool,
) -> (u8, bool) {
    let mut rounds_left = rounds_left;
    // A round that was already running when a team action ended did not look
    // at the teams. Do that now, even with no rounds left. Work left behind
    // gets only the rounds that are left: a vault that stays behind must not
    // be asked in a tight loop.
    if is_settling {
        rounds_left = rounds_left.max(1);
    }
    // A team pin from the last pull may bring a team vault to pull.
    // Only a check that worked chains a round, so this cannot loop.
    if was_team_check_ok {
        rounds_left = rounds_left.max(1);
    }
    // A refresh asked for while this round ran comes right after it.
    let is_wanted = has_more || is_settling || is_refresh_owed;
    (rounds_left, is_wanted && rounds_left > 0)
}

fn team_problem(error: &TeamError) -> String {
    match error {
        TeamError::Api(api) => match api.code() {
            Some("wrong_password") => tr("Wrong master password.").into(),
            Some("invite_not_found") => tr("This invite does not exist or has expired.").into(),
            Some("invite_used") => tr("This invite was already used.").into(),
            Some("already_a_member") => tr("You are already in this team.").into(),
            Some("too_many_teams") => tr("One account can own three teams.").into(),
            Some("owner_cannot_leave") => {
                tr("The owner cannot leave. Delete the team instead.").into()
            }
            Some("roster_out_of_date" | "vault_changed") => {
                tr("The team changed in the meantime. Try again in a moment.").into()
            }
            _ => tr_error(api),
        },
        TeamError::Refused(reason) => sentence(&tr_error(reason)),
        other => tr_error(other),
    }
}

/// "a team keeps at least one vault" as a line of the pane.
fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).chain(['.']).collect()
}

fn show_avatar(
    this: &gpui::WeakEntity<SyncService>,
    cx: &mut gpui::AsyncApp,
    login: &str,
    image: Arc<gpui::Image>,
) {
    let _ = this.update(cx, |this, cx| {
        if this.avatar_login.as_deref() == Some(login) {
            this.avatar = Some(image);
            cx.notify();
        }
    });
}

fn install(vault_state: &mut VaultState, opened: Opened) -> Result<(), VaultError> {
    let Some(vault) = vault_state.manager_mut() else {
        return Err(VaultError::Io(std::io::Error::other(key!(
            "the vault was locked first"
        ))));
    };
    match opened {
        Opened::Adopted(account) => vault.adopt_account(account),
        Opened::Registered(registration, phrase) => {
            // The account already takes this phrase, so it is shown even if saving here fails.
            let saved = vault.install_registration(registration);
            // The new phrase takes over the window until the user confirms
            // they saved it, exactly like after a recovery.
            if let VaultState::Unlocked { manager } =
                std::mem::replace(vault_state, VaultState::Locked)
            {
                *vault_state = VaultState::AwaitingPhraseConfirmation {
                    manager,
                    phrase,
                    is_rotation: true,
                };
            }
            saved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chained_rounds_stop_when_none_are_left() {
        let mut rounds_left = MAX_ROUNDS_IN_A_ROW;
        let mut rounds_run = 0;
        loop {
            // As `run_round` does before each round.
            rounds_left -= 1;
            rounds_run += 1;
            let (left, is_chained) = next_round(rounds_left, false, false, true, false);
            rounds_left = left;
            if !is_chained {
                break;
            }
        }
        assert_eq!(rounds_run, MAX_ROUNDS_IN_A_ROW);
        assert_eq!(next_round(0, false, true, false, false), (1, false));
        assert_eq!(next_round(0, true, false, false, false), (1, true));
    }
}

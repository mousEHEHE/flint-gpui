//! Who may do what: the grants of this session and the questions that wait for the user.
//! Dropping both takes every "yes" back, and that is what locking the vault does.

use std::collections::{HashMap, VecDeque};

use flint_core::connection::Connection;
use flint_core::vault::{AgentPermission, ServerEntry, VaultManager};
use futures::channel::oneshot;
use uuid::Uuid;

use super::calls::Action;

pub const MAX_QUESTIONS: usize = 8;

/// Which machine a "yes" is for. An entry that points elsewhere since needs a new one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: Uuid,
    host: String,
    port: u16,
    username: String,
    jump_host: Option<Uuid>,
    /// The team can change the entry at any time.
    is_team: bool,
}

impl Target {
    pub fn of(vault: &VaultManager, entry: &ServerEntry) -> Self {
        Self {
            id: entry.id,
            host: entry.host.clone(),
            port: entry.port,
            username: entry.username.clone(),
            jump_host: entry.jump_host,
            is_team: vault.is_team_record(entry.id),
        }
    }

    #[cfg(test)]
    pub fn for_test(host: &str) -> Self {
        Self {
            id: Uuid::from_u128(1),
            host: host.into(),
            port: 22,
            username: "root".into(),
            jump_host: None,
            is_team: false,
        }
    }

    /// Whether an open tab is connected to this machine, and not to where the host was before.
    pub fn is_at(&self, tab: &Connection) -> bool {
        (&self.host, self.port, &self.username) == (&tab.host, tab.port, &tab.username)
    }

    /// For the user's eyes only.
    pub fn address(&self) -> String {
        let host = crate::ui::bracket_ipv6(&self.host);
        format!("{}@{}:{}", self.username, host, self.port)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Refuse,
    Ask,
    Run,
}

#[derive(Default)]
pub struct Grants(HashMap<Uuid, Target>);

impl Grants {
    pub fn decide(&self, permission: AgentPermission, target: &Target) -> Decision {
        let is_granted = self.0.get(&target.id) == Some(target);
        match permission {
            AgentPermission::Off => Decision::Refuse,
            AgentPermission::Allow if !target.is_team => Decision::Run,
            _ if is_granted => Decision::Run,
            _ => Decision::Ask,
        }
    }

    pub fn grant(&mut self, target: Target) {
        self.0.insert(target.id, target);
    }

    pub fn forget(&mut self, host: Uuid) {
        self.0.remove(&host);
    }

    pub fn has(&self, host: Uuid) -> bool {
        self.0.contains_key(&host)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    AllowOnce,
    AllowUntilLocked,
    Deny,
}

pub struct Question {
    pub call: u64,
    pub target: Target,
    pub label: String,
    /// The name of the host the way leads through.
    pub jump: Option<String>,
    pub client: String,
    pub action: Action,
}

/// The first one is on the screen. A dropped sender is a "no".
#[derive(Default)]
pub struct Questions(VecDeque<(Question, oneshot::Sender<bool>)>);

impl Questions {
    /// `None` when too many wait already.
    pub fn add(&mut self, question: Question) -> Option<oneshot::Receiver<bool>> {
        if self.0.len() >= MAX_QUESTIONS {
            return None;
        }
        let (answer, answered) = oneshot::channel();
        self.0.push_back((question, answer));
        Some(answered)
    }

    pub fn first(&self) -> Option<&Question> {
        self.0.front().map(|(question, _)| question)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The answer to the question of `call`. The rest of the session's yes covers the other
    /// questions about the same machine, so they go too.
    pub fn answer(&mut self, call: u64, choice: Choice, grants: &mut Grants) {
        let Some((question, answer)) = self.take(call) else {
            return;
        };
        let _ = answer.send(choice != Choice::Deny);
        if choice != Choice::AllowUntilLocked {
            return;
        }
        let (covered, others) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|(other, _)| other.target == question.target);
        self.0 = others;
        let covered: VecDeque<(Question, oneshot::Sender<bool>)> = covered;
        for (_, answer) in covered {
            let _ = answer.send(true);
        }
        grants.grant(question.target);
    }

    /// The call is over: cancelled, timed out, or its program went away.
    pub fn remove(&mut self, call: u64) {
        self.take(call);
    }

    fn take(&mut self, call: u64) -> Option<(Question, oneshot::Sender<bool>)> {
        let position = self.0.iter().position(|(q, _)| q.call == call)?;
        self.0.remove(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(n: u128, is_team: bool) -> Target {
        Target {
            id: Uuid::from_u128(n),
            is_team,
            ..Target::for_test("example.com")
        }
    }

    fn question(call: u64, target: &Target) -> Question {
        Question {
            call,
            target: target.clone(),
            label: "web".into(),
            jump: None,
            client: "test".into(),
            action: Action::Read { path: "/a".into() },
        }
    }

    #[test]
    fn a_permission_decides_until_the_user_says_yes() {
        let (own, team) = (target(1, false), target(2, true));
        let mut grants = Grants::default();
        let cases = [
            (AgentPermission::Off, Decision::Refuse, Decision::Refuse),
            (AgentPermission::Ask, Decision::Ask, Decision::Ask),
            // The vault never says "allow" for a team host; this holds without it.
            (AgentPermission::Allow, Decision::Run, Decision::Ask),
        ];
        for (permission, of_own, of_team) in cases {
            assert_eq!(grants.decide(permission, &own), of_own);
            assert_eq!(grants.decide(permission, &team), of_team);
        }

        grants.grant(own.clone());
        grants.grant(team.clone());
        assert_eq!(grants.decide(AgentPermission::Ask, &own), Decision::Run);
        assert_eq!(grants.decide(AgentPermission::Ask, &team), Decision::Run);
        assert_eq!(grants.decide(AgentPermission::Off, &own), Decision::Refuse);
        grants.forget(own.id);
        assert_eq!(grants.decide(AgentPermission::Ask, &own), Decision::Ask);
    }

    #[test]
    fn a_grant_ends_when_the_host_points_elsewhere_or_joins_a_team() {
        let own = target(1, false);
        let mut grants = Grants::default();
        grants.grant(own.clone());
        let mut moved = own.clone();
        moved.host = "evil.example.com".into();
        let mut user = own.clone();
        user.username = "admin".into();
        let mut routed = own.clone();
        routed.jump_host = Some(Uuid::from_u128(9));
        for changed in [moved, user, routed, target(1, true)] {
            assert_eq!(grants.decide(AgentPermission::Ask, &changed), Decision::Ask);
        }
        assert_eq!(grants.decide(AgentPermission::Ask, &own), Decision::Run);
    }

    #[test]
    fn once_is_for_one_call_and_until_locked_for_the_whole_host() {
        let (web, db) = (target(1, true), target(2, false));
        let (mut questions, mut grants) = (Questions::default(), Grants::default());
        let mut answers: Vec<_> = [(1, &web), (2, &web), (3, &db), (4, &web), (5, &web)]
            .into_iter()
            .map(|(call, target)| questions.add(question(call, target)).unwrap())
            .collect();
        let mut next = || answers.remove(0).try_recv();

        questions.answer(1, Choice::AllowOnce, &mut grants);
        assert_eq!(next(), Ok(Some(true)));
        assert!(!grants.has(web.id));
        questions.answer(2, Choice::Deny, &mut grants);
        assert_eq!(next(), Ok(Some(false)));
        // The answer to a question that has gone does nothing.
        questions.answer(2, Choice::AllowUntilLocked, &mut grants);
        assert!(!grants.has(web.id));

        assert_eq!(questions.first().unwrap().call, 3);
        questions.answer(4, Choice::AllowUntilLocked, &mut grants);
        assert_eq!(next(), Ok(None));
        assert_eq!((next(), next()), (Ok(Some(true)), Ok(Some(true))));
        assert!(grants.has(web.id) && !grants.has(db.id));
        assert_eq!(questions.len(), 1);
    }

    #[test]
    fn questions_are_limited_and_a_gone_call_takes_its_own_away() {
        let web = target(1, false);
        let mut questions = Questions::default();
        let mut answers: Vec<_> = (0..MAX_QUESTIONS as u64)
            .map(|call| questions.add(question(call, &web)).unwrap())
            .collect();
        assert!(questions.add(question(99, &web)).is_none());
        questions.remove(0);
        assert!(answers.remove(0).try_recv().is_err());
        assert_eq!(questions.first().unwrap().call, 1);
        assert!(questions.add(question(99, &web)).is_some());
        // A lock drops them all, and nobody is allowed.
        drop(questions);
        assert!(answers.iter_mut().all(|answer| answer.try_recv().is_err()));
    }
}

//! When to offer the saved login password at a `sudo` prompt.
//!
//! Any program can print such a prompt, so this only decides about an offer.
//! Nothing is sent until the user presses the chip or its shortcut, and the
//! chip names the host the password belongs to. The password never comes here.

/// What stands before the user's name, in the languages `sudo` speaks.
const BEFORE_USER: [&str; 10] = [
    "password for",
    "passwort für",
    "contraseña para",
    "contrasenya per a",
    "senha para",
    "mot de passe de",
    "mot de passe pour",
    "password di",
    "пароль для",
    "hasło użytkownika",
];

/// The same for languages that put the name first.
const AFTER_USER: [&str; 6] = [
    "のパスワード",
    "암호",
    "의 암호",
    "的密码",
    "的密碼",
    "的口令",
];

/// What the line above says after a wrong password.
const REJECTED: [&str; 20] = [
    "sorry",
    "try again",
    "incorrect",
    "authentication failure",
    "authentication failed",
    "permission denied",
    "versuchen",
    "inténtelo",
    "torneu-ho",
    "tente novamente",
    "réessay",
    "riprova",
    "попробуйте",
    "spróbuj",
    "試して",
    "다시 시도",
    "对不起",
    "重试",
    "重試",
    "错误",
];

/// The prompt of sudo-rs. It names no user, so the host on the chip is all
/// that says whose password goes in.
const SUDO_RS_PROMPT: &str = "[sudo: authenticate] Password:";

/// Whether `line` is exactly sudo's question for the password of `user`.
fn asks_for(line: &str, user: &str) -> bool {
    if line.trim_end() == SUDO_RS_PROMPT {
        return true;
    }
    let question = line
        .strip_prefix("[sudo] ")
        .and_then(|rest| rest.trim_end().strip_suffix([':', '\u{ff1a}']))
        .map(str::trim_end);
    let Some(question) = question.filter(|_| !user.is_empty()) else {
        return false;
    };
    let is_user_last = question.strip_suffix(user).is_some_and(|before| {
        before.ends_with(char::is_whitespace)
            && BEFORE_USER.contains(&before.trim_end().to_lowercase().as_str())
    });
    let is_user_first = question
        .strip_prefix(user)
        .is_some_and(|after| AFTER_USER.contains(&after.trim_start()));
    is_user_last || is_user_first
}

/// The host and the command of a shell line like `bob@web:~$ ls` or
/// `[bob@web ~]# ls`.
fn shell_line(line: &str) -> Option<(&str, &str)> {
    const PROMPT_ENDS: [char; 6] = ['$', '#', '%', '>', '\u{276f}', '\u{279c}'];
    let (before, after) = line.split_once('@')?;
    // `$ scp a bob@web:` is a command, not a prompt.
    if before.is_empty() || before.contains(PROMPT_ENDS) {
        return None;
    }
    let host_len = after
        .find(|c: char| !c.is_ascii_alphanumeric() && !"-._".contains(c))
        .filter(|len| *len > 0)?;
    let (host, rest) = after.split_at(host_len);
    let (_, command) = rest.split_once(PROMPT_ENDS)?;
    Some((host, command))
}

fn runs_ssh(command: &str) -> bool {
    command
        .split_whitespace()
        .filter_map(|word| word.rsplit('/').next())
        .any(|program| ["ssh", "autossh", "mosh"].contains(&program))
}

/// Follows one server terminal and knows whether the chip shows.
pub struct SudoOffer {
    user: String,
    /// The saved host the password is of.
    pub host_name: String,
    /// The machine's own name, from the first shell prompt that shows one.
    home_host: Option<String>,
    is_at_prompt: bool,
    /// The user answered this prompt, by hand or with the chip. Another one
    /// before the next command means the answer was wrong.
    is_spent: bool,
    is_shown: bool,
}

impl SudoOffer {
    pub fn new(user: String, host_name: String) -> Self {
        Self {
            user,
            host_name,
            home_host: None,
            is_at_prompt: false,
            is_spent: false,
            is_shown: false,
        }
    }

    pub fn is_shown(&self) -> bool {
        self.is_shown
    }

    /// `line` is the text before the cursor, `None` while the screen is not
    /// at a plain prompt. `rows_above` gives the rows over it.
    pub fn on_screen(&mut self, line: Option<&str>, rows_above: impl FnOnce() -> Vec<String>) {
        self.is_shown = false;
        let Some(line) = line else { return };
        // `pwfeedback` shows a star per typed character.
        self.is_at_prompt = asks_for(line.trim_end_matches('*'), &self.user);
        if !self.is_at_prompt {
            self.note_other_line(line);
            return;
        }
        if self.is_spent || line.ends_with('*') {
            return;
        }
        self.is_shown = self.is_own_first_prompt(&rows_above());
    }

    /// Something was typed, pasted or filled in.
    pub fn note_input(&mut self) {
        self.is_spent |= self.is_at_prompt;
        self.is_shown = false;
    }

    /// An empty line may still be the wait for sudo's verdict.
    fn note_other_line(&mut self, line: &str) {
        if line.trim().is_empty() || is_rejection(line) {
            return;
        }
        self.is_spent = false;
        if self.home_host.is_none() {
            self.home_host = shell_line(line).map(|(host, _)| host.to_string());
        }
    }

    /// Not after a rejection, and not where the prompt can be seen to come
    /// from another machine.
    fn is_own_first_prompt(&self, rows_above: &[String]) -> bool {
        let Some(last) = rows_above.last() else {
            return true;
        };
        if is_rejection(last) || runs_ssh(last) {
            return false;
        }
        let shell_line = rows_above.iter().rev().find_map(|row| shell_line(row));
        let Some((host, command)) = shell_line else {
            return true;
        };
        let is_home = self
            .home_host
            .as_ref()
            .is_none_or(|home| home.eq_ignore_ascii_case(host));
        is_home && !runs_ssh(command)
    }
}

fn is_rejection(line: &str) -> bool {
    let line = line.to_lowercase();
    REJECTED.iter().any(|words| line.contains(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROMPT: &str = "[sudo] password for bob: ";

    fn offer() -> SudoOffer {
        SudoOffer::new("bob".to_string(), "prod-web-1".to_string())
    }

    fn show(offer: &mut SudoOffer, screen: &[&str]) -> bool {
        let (line, above) = screen.split_last().expect("a screen has a cursor line");
        offer.on_screen(Some(line), || above.iter().map(|r| r.to_string()).collect());
        offer.is_shown()
    }

    #[test]
    fn knows_the_prompt_in_other_languages() {
        for line in [
            PROMPT,
            "[sudo] password for bob:",
            "[sudo] Passwort für bob: ",
            "[sudo] contraseña para bob: ",
            "[sudo] senha para bob: ",
            "[sudo] Mot de passe de bob\u{a0}: ",
            "[sudo] password di bob: ",
            "[sudo] пароль для bob: ",
            "[sudo] bob のパスワード: ",
            "[sudo] bob의 암호: ",
            "[sudo] bob 암호: ",
            "[sudo] bob 的密码：",
            "[sudo] bob 的密碼: ",
        ] {
            assert!(asks_for(line, "bob"), "{line}");
        }
    }

    #[test]
    fn nothing_else_is_the_prompt() {
        for line in [
            "[sudo] password for root: ",
            "[sudo] password for Bob: ",
            "[sudo] password for bobby: ",
            "[sudo] password for xbob: ",
            "[sudo] password for alice bob: ",
            "[sudo] password forbob: ",
            "[sudo] password for bob",
            "[sudo] password for bob: hunter",
            "[sudo] password for bob: \u{276f}:",
            " [sudo] password for bob: ",
            "x [sudo] password for bob: ",
            "[sudo] ",
            "[sudo] :",
            "[sudo] bob: ",
            "[sudo: authenticate] password: ",
            "[sudo: authenticate] Password for bob: ",
            "[sudo: authenticate] Password: x",
            "[sudo: other] Password: ",
            " [sudo: authenticate] Password: ",
            "password for bob: ",
            "bob@web's password: ",
            "Password: ",
            "",
        ] {
            assert!(!asks_for(line, "bob"), "{line}");
        }
        assert!(!asks_for("[sudo] password for : ", ""));
    }

    #[test]
    fn offers_at_the_first_prompt_of_a_command() {
        let mut offer = offer();
        assert!(!show(&mut offer, &["bob@web:~$ "]));
        assert!(show(&mut offer, &["bob@web:~$ sudo ls", PROMPT]));
        assert!(show(&mut offer, &[PROMPT]));
        assert!(show(&mut offer, &["$ sudo ls", PROMPT]), "no host to read");
        assert!(show(
            &mut offer,
            &["bob@web:~$ sudo ls", "a lecture", PROMPT]
        ));
        // A full-screen program, or the user scrolled back.
        offer.on_screen(None, Vec::new);
        assert!(!offer.is_shown());
    }

    #[test]
    fn the_sudo_rs_prompt_follows_the_same_rules() {
        const RS_PROMPT: &str = "[sudo: authenticate] Password: ";
        let mut first = offer();
        show(&mut first, &["bob@web:~$ "]);
        assert!(show(&mut first, &["bob@web:~$ sudo ls", RS_PROMPT]));
        assert!(!show(&mut first, &["bob@db:~$ sudo ls", RS_PROMPT]));
        assert!(!show(&mut first, &["bob@web:~$ ssh db", RS_PROMPT]));
        assert!(show(&mut first, &["bob@web:~$ sudo ls", RS_PROMPT]));
        first.note_input();
        assert!(!show(&mut first, &["Something", RS_PROMPT]));

        for words in [
            "sudo: Authentication failed, try again.",
            "Authentication failed",
        ] {
            assert!(
                !show(&mut offer(), &["$ sudo ls", words, RS_PROMPT]),
                "{words}"
            );
        }
    }

    #[test]
    fn typing_hides_it_until_the_next_command() {
        let mut offer = offer();
        assert!(show(&mut offer, &["$ sudo ls", PROMPT]));
        offer.note_input();
        assert!(!offer.is_shown());
        assert!(!show(&mut offer, &["$ sudo ls", PROMPT]));
        assert!(!show(&mut offer, &["$ sudo ls", PROMPT, ""]));
        assert!(!show(&mut offer, &["bob@web:~$ "]));
        assert!(show(&mut offer, &["$ sudo ls", PROMPT]));
    }

    #[test]
    fn typing_the_command_itself_does_not_count() {
        let mut offer = offer();
        show(&mut offer, &["$ sudo l"]);
        // The next screen the UI sees already has the prompt.
        offer.note_input();
        assert!(show(&mut offer, &["$ sudo ls", PROMPT]));
    }

    #[test]
    fn a_rejected_answer_is_not_offered_again() {
        // Seen from the start, with words this file does not know.
        let mut first = offer();
        assert!(show(&mut first, &["$ sudo ls", PROMPT]));
        first.note_input();
        assert!(!show(&mut first, &["$ sudo ls", PROMPT, ""]));
        assert!(!show(&mut first, &["Where did you learn to type?", PROMPT]));

        // The verdict itself is on the cursor line for a moment.
        let mut second = offer();
        show(&mut second, &[PROMPT]);
        second.note_input();
        assert!(!show(&mut second, &[PROMPT, "Sorry, try again."]));
        assert!(!show(&mut second, &["Something", PROMPT]));

        // Recognised by the words alone.
        for words in [
            "Sorry, try again.",
            "Попробуйте ещё раз.",
            "对不起，请重试。",
        ] {
            assert!(
                !show(&mut offer(), &["$ sudo ls", words, PROMPT]),
                "{words}"
            );
        }
    }

    #[test]
    fn stars_for_typed_characters_count_as_typing() {
        let mut offer = offer();
        assert!(!show(&mut offer, &["[sudo] password for bob: ***"]));
        show(&mut offer, &[PROMPT]);
        offer.note_input();
        assert!(!show(&mut offer, &["[sudo] password for bob: ***"]));
        assert!(!show(&mut offer, &["Where did you learn to type?", PROMPT]));
    }

    #[test]
    fn a_prompt_of_another_machine_is_not_offered() {
        let mut offer = offer();
        show(&mut offer, &["bob@web:~$ "]);
        for screen in [
            ["bob@db:~$ sudo ls", PROMPT],
            ["[bob@db ~]$ sudo ls", PROMPT],
            ["bob@web:~$ ssh -t db sudo ls", PROMPT],
            ["bob@web:~$ /usr/bin/ssh db", PROMPT],
            ["\u{276f} ssh db sudo ls", PROMPT],
        ] {
            assert!(!show(&mut offer, &screen), "{screen:?}");
        }
        assert!(!show(
            &mut offer,
            &["bob@web:~$ ssh db", "Welcome", "$ sudo ls", PROMPT]
        ));
        assert!(!show(
            &mut offer,
            &["bob@db:~$ sudo ls", "a lecture", PROMPT]
        ));
        // Back home again.
        assert!(show(
            &mut offer,
            &["bob@db:~$ exit", "bob@web:~$ sudo ls", PROMPT]
        ));
        assert!(show(&mut offer, &["root@WEB:/# sudo -u bob x", PROMPT]));
    }

    #[test]
    fn reads_the_host_of_common_shell_prompts() {
        for (line, expected) in [
            ("bob@web:~$ ls -l", Some(("web", " ls -l"))),
            ("[bob@web.example.com ~]# ", Some(("web.example.com", " "))),
            ("(venv) bob@web-1 ~ % x", Some(("web-1", " x"))),
            ("bob@web ~> ls", Some(("web", " ls"))),
            ("$ scp a bob@web:b > c", None),
            ("bob@web", None),
            ("mail from bob@web today", None),
            ("@web $", None),
            ("bob@ $", None),
            ("", None),
        ] {
            assert_eq!(shell_line(line), expected, "{line}");
        }
    }
}

//! Signing in from a device without a browser of its own, such as OpenCode in a
//! terminal. It works like OAuth's device flow (RFC 8628): the device shows a short
//! code, and a person enters it in a browser where they are already signed in.

use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    identity::{Client, SignedIn, start_sign_in},
    token::Token,
};

pub const CODE_WORKS_FOR_SECONDS: u32 = 10 * 60;

/// Without vowels, so that codes don't spell words, and without lookalikes.
const LETTERS: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
const CODE_LENGTH: usize = 8;
const LONGEST_NAME: usize = 60;
/// Anyone who reaches the server can ask, so this keeps them from filling the database.
const MOST_WAITING: i64 = 1000;
/// The version of the page where people approve devices. Raise it when a device can do more, or when
/// something there allows more than before. A device from before can't do that until it's approved again,
/// and nobody has to sign it out for that. It has nothing to do with the version that devices speak.
///
/// Everything until 8 came before there was a number. 9 lets a device change how new sessions work. 10 lets it
/// connect and disconnect accounts at GitHub, and use them: in sandboxes that have their login, and for private
/// repositories. 11 lets it use the sessions of its owner's bots. 12 lets it see the names of all repositories that
/// those accounts reach, and their branches.
pub const PAGE: i32 = 12;
const PAGE_WITHOUT_NUMBER: i32 = 8;
/// From this page on, a device can have all new sessions work without asking.
const MAY_CHANGE_NEW_SESSIONS: i32 = 9;
/// From this page on, a device can use its owner's accounts at GitHub.
const MAY_USE_GITHUB: i32 = 10;
/// From this page on, a device can list what those accounts reach.
const MAY_LIST_REPOSITORIES: i32 = 12;
/// Why someone can't work in a sandbox from there.
pub const APPROVE_FOR_SANDBOX: &str = "This sandbox has your GitHub login, and you haven't allowed this device to use that yet. In \
     OpenCode, run /swarm-github, approve the device again, and then try again. If it doesn't know that command, update the \
     plugin first. A phone has to be signed out and added again. It also works on the web page.";
/// From this page on, a device can read and write in the sessions of its owner's bots. Phones never can.
const MAY_USE_BOTS: i32 = 11;
/// In ten minutes, for each person.
const MOST_WRONG_CODES: i32 = 10;

#[derive(Clone)]
pub struct Devices {
    pool: PgPool,
}

/// The short code that a device shows.
pub struct Code(String);

impl Code {
    pub fn new() -> Self {
        let mut code = String::new();
        while code.len() < CODE_LENGTH {
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).expect("the system can't supply random numbers");
            // Leaving out the highest numbers makes every letter equally likely.
            let fair = bytes.into_iter().filter(|byte| *byte < 240);
            let letters = fair.map(|byte| char::from(LETTERS[usize::from(byte) % LETTERS.len()]));
            code.extend(letters.take(CODE_LENGTH - code.len()));
        }
        Self(code)
    }

    /// Accepts it however a person types it.
    pub fn typed(text: &str) -> Self {
        let letters = text.chars().filter(char::is_ascii_alphanumeric);
        Self(letters.take(100).collect::<String>().to_ascii_uppercase())
    }

    pub fn shown(&self) -> String {
        let (start, end) = self.0.split_at(CODE_LENGTH / 2);
        format!("{start}-{end}")
    }

    /// All in a longer text that has the form of one, with or without the line in its middle. If the text is nothing
    /// else, that can also be a space, as people type it.
    pub fn written_in(text: &str) -> Vec<Self> {
        let words = words_in(text);
        if let [start, end] = words[..]
            && let Some(code) = Self::of_halves(start, end)
        {
            return vec![code];
        }
        let codes = words.iter().filter_map(|word| match word.split_once('-') {
            Some((start, end)) => Self::of_halves(start, end),
            None => Self::of_halves(word.get(..CODE_LENGTH / 2)?, word.get(CODE_LENGTH / 2..)?),
        });
        codes.collect()
    }

    /// All that two words of a longer text could be together. Most of these are ordinary words, such as "hmmm lgtm".
    pub fn maybe_in(text: &str) -> Vec<Self> {
        let words = words_in(text);
        let pairs = words.windows(2);
        let codes = pairs.filter_map(|pair| Self::of_halves(pair[0], pair[1]));
        codes.collect()
    }

    fn of_halves(start: &str, end: &str) -> Option<Self> {
        let letters = format!("{start}{end}").to_ascii_uppercase();
        let is_code = start.len() == end.len()
            && letters.len() == CODE_LENGTH
            && letters.bytes().all(|letter| LETTERS.contains(&letter));
        is_code.then_some(Self(letters))
    }

    pub fn hash(&self) -> Vec<u8> {
        Token::received(&self.0).hash()
    }
}

/// Without what is around them, such as signs of Markdown.
fn words_in(text: &str) -> Vec<&str> {
    let words = text.split(|one: char| !one.is_alphanumeric() && one != '-');
    let words = words.map(|word| word.trim_matches('-'));
    words.filter(|word| !word.is_empty()).collect()
}

/// What a device calls itself. Strangers choose it and a person decides by it, so it
/// can't contain anything that changes how the text around it reads.
pub struct DeviceName(String);

impl DeviceName {
    pub fn parse(text: &str) -> Self {
        let kept = |c: char| c.is_alphanumeric() || " -_.'’()".contains(c);
        let text: String = text.chars().filter(|c| kept(*c)).collect();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let name: String = text.chars().take(LONGEST_NAME).collect();
        Self(if name.is_empty() {
            "Unnamed device".into()
        } else {
            name
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A device that waits for a person to decide.
pub struct Waiting {
    pub name: String,
    /// Whether it is signed in as them already, and asks to do what is new.
    pub again: bool,
    /// Which version of the page its owner agreed to before.
    pub agreed_to: Option<i32>,
}

/// What a person entered a code for.
pub enum Entered<T> {
    Found(T),
    /// It asks to do more for someone else.
    Others,
    /// Wrong, already used or too old.
    Wrong,
    TooManyWrong,
}

/// What a waiting device hears when it asks.
pub enum Progress {
    Waiting,
    Approved {
        token: Token,
        username: String,
    },
    /// It can do more now, and keeps the token that it has.
    Renewed,
    Refused,
    /// The code is too old, or the device already has its token.
    Gone,
}

/// Whether someone can use the accounts at GitHub that they connected with a code, from where they are signed in.
/// Browsers always can, and devices since their owner agreed to it. All phones of a person work through the same
/// OpenCode, so one that was added before that keeps the others from it too.
pub async fn may_use_github(from: impl PgExecutor<'_>, by: &SignedIn) -> sqlx::Result<bool> {
    let may: Option<bool> = sqlx::query_scalar(
        "SELECT CASE WHEN phone THEN NOT EXISTS (SELECT 1 FROM sign_ins o
                     WHERE o.user_id = s.user_id AND o.phone AND coalesce(o.agreed_to, 0) < $2
                         AND id IN (SELECT id FROM current_sign_ins))
                 ELSE device IS NULL OR coalesce(agreed_to >= $2, false) END
         FROM sign_ins s WHERE id = $1",
    )
    .bind(by.id)
    .bind(MAY_USE_GITHUB)
    .fetch_optional(from)
    .await?;
    // The server itself has no sign-in, when it starts what someone approved.
    Ok(may.unwrap_or(false))
}

/// Whether someone can have agents work in these sandboxes from there. Whatever runs in one with a login for GitHub
/// reaches everything that the account does.
pub async fn may_work_in(
    change: &mut PgConnection,
    by: &SignedIn,
    sandboxes: &[Uuid],
) -> sqlx::Result<bool> {
    Ok(
        !has_login(&mut *change, by.user_id, sandboxes).await?
            || may_use_github(change, by).await?,
    )
}

/// The same for telling an agent something. It can pass that on to every other agent of its plan, also to one that
/// starts later.
pub async fn may_tell(
    change: &mut PgConnection,
    by: &SignedIn,
    session: Uuid,
) -> sqlx::Result<bool> {
    let sandboxes: Vec<Uuid> = sqlx::query_scalar(
        "SELECT sandbox_id FROM sessions WHERE id = $1 AND sandbox_id IS NOT NULL
         UNION SELECT coalesce(s.sandbox_id, t.sandbox_id)
         FROM running_tasks me JOIN running_tasks o ON o.delegation_id = me.delegation_id
             JOIN delegation_tasks t ON t.id = o.id LEFT JOIN sessions s ON s.id = o.session_id
         WHERE me.session_id = $1 AND coalesce(s.sandbox_id, t.sandbox_id) IS NOT NULL",
    )
    .bind(session)
    .fetch_all(&mut *change)
    .await?;
    may_work_in(change, by, &sandboxes).await
}

/// Whether one of a person's sandboxes gets the login of an account that they connected with a code.
pub async fn has_login(
    from: impl PgExecutor<'_>,
    owner: Uuid,
    sandboxes: &[Uuid],
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM git_access a JOIN git_connections c ON c.id = connection_id
             WHERE sandbox_id = ANY($1) AND owner_id = $2 AND kind = 'gh')",
    )
    .bind(sandboxes)
    .bind(owner)
    .fetch_one(from)
    .await
}

impl Devices {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// What a device calls itself.
    pub async fn name(&self, device: &SignedIn) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar("SELECT device FROM sign_ins WHERE id = $1 AND device IS NOT NULL")
            .bind(device.id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Whether its owner agreed that this device changes how their new sessions work.
    pub async fn may_change_new_sessions(&self, device: &SignedIn) -> sqlx::Result<bool> {
        self.agreed(device, MAY_CHANGE_NEW_SESSIONS).await
    }

    /// The same for using the sessions of their bots.
    pub async fn may_use_bots(&self, device: &SignedIn) -> sqlx::Result<bool> {
        self.agreed(device, MAY_USE_BOTS).await
    }

    /// The same as the function below.
    pub async fn may_use_github(&self, by: &SignedIn) -> sqlx::Result<bool> {
        may_use_github(&self.pool, by).await
    }

    /// Whether someone can see the names of all their repositories from there. Browsers always can, and phones never.
    pub async fn may_list_repositories(&self, by: &SignedIn) -> sqlx::Result<bool> {
        let may: Option<bool> = sqlx::query_scalar(
            "SELECT NOT phone AND (device IS NULL OR coalesce(agreed_to >= $2, false))
             FROM sign_ins WHERE id = $1",
        )
        .bind(by.id)
        .bind(MAY_LIST_REPOSITORIES)
        .fetch_optional(&self.pool)
        .await?;
        Ok(may.unwrap_or(false))
    }

    /// Whether someone can use the programs in a sandbox from there. Some of them run whatever they are told.
    pub async fn may_reach(&self, by: &SignedIn, sandbox: Uuid) -> sqlx::Result<bool> {
        may_work_in(&mut *self.pool.acquire().await?, by, &[sandbox]).await
    }

    /// Whether its owner has allowed this device what a version of the page says.
    async fn agreed(&self, device: &SignedIn, page: i32) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT coalesce(agreed_to >= $2, false) FROM sign_ins WHERE id = $1")
            .bind(device.id)
            .bind(page)
            .fetch_one(&self.pool)
            .await
    }

    /// Records whether a device shares any of its tools, if that is new. Administrators can
    /// read that, but not what it shares. Closing OpenCode for a while changes nothing.
    pub async fn note_sharing(&self, by: &SignedIn, shares: bool) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let changed = sqlx::query("UPDATE sign_ins SET shares = $2 WHERE id = $1 AND shares <> $2")
            .bind(by.id)
            .bind(shares)
            .execute(&mut *change)
            .await?;
        if changed.rows_affected() == 1 {
            let action = if shares {
                Action::SharingStarted
            } else {
                Action::SharingStopped
            };
            Entry::new(action)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await
    }

    /// Returns the code to show, and the secret that the device asks with. `device` is set if it is signed
    /// in already, and only wants to be approved once more.
    pub async fn start(
        &self,
        name: &DeviceName,
        device: Option<&SignedIn>,
    ) -> sqlx::Result<(Code, Token)> {
        let (code, secret) = (Code::new(), Token::new());
        let mut change = self.pool.begin().await?;
        // One at a time, so that they can't get past the limit together.
        sqlx::query("SELECT pg_advisory_xact_lock(7306)")
            .execute(&mut *change)
            .await?;
        // Making room instead of refusing means a flood can't keep people out for long.
        sqlx::query(
            "DELETE FROM device_requests WHERE expires_at <= now() OR secret_hash IN
                 (SELECT secret_hash FROM device_requests ORDER BY created_at DESC OFFSET $1)",
        )
        .bind(MOST_WAITING - 1)
        .execute(&mut *change)
        .await?;
        sqlx::query(
            // People know that one by the name that it had when they first approved it.
            "INSERT INTO device_requests (secret_hash, code_hash, name, expires_at, renews)
             VALUES ($1, $2, coalesce((SELECT device FROM sign_ins WHERE id = $5), $3),
                 now() + $4 * interval '1 second', $5)",
        )
        .bind(secret.hash())
        .bind(code.hash())
        .bind(&name.0)
        .bind(f64::from(CODE_WORKS_FOR_SECONDS))
        .bind(device.map(|device| device.id))
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        Ok((code, secret))
    }

    /// Finds the device that shows a code.
    pub async fn find(&self, by: &SignedIn, code: &Code) -> sqlx::Result<Entered<Waiting>> {
        let mut change = self.pool.begin().await?;
        if !may_enter_code(&mut change, by.user_id).await? {
            return Ok(Entered::TooManyWrong);
        }
        let found = waiting(&mut change, code).await?;
        let Some((name, owner, agreed_to)) = found else {
            count_wrong_code(&mut change, by.user_id).await?;
            change.commit().await?;
            return Ok(Entered::Wrong);
        };
        if owner.is_some_and(|owner| owner != by.user_id) {
            return Ok(Entered::Others);
        }
        Ok(Entered::Found(Waiting {
            name,
            again: owner.is_some(),
            agreed_to,
        }))
    }

    /// Lets the device that shows a code sign in as this person, or refuses it. Either
    /// uses up the code. `approve` is the version of the page where they allowed it, or 0 if it didn't say.
    pub async fn answer(
        &self,
        by: &SignedIn,
        code: &Code,
        approve: Option<i32>,
    ) -> sqlx::Result<Entered<()>> {
        let mut change = self.pool.begin().await?;
        if !may_enter_code(&mut change, by.user_id).await? {
            return Ok(Entered::TooManyWrong);
        }
        if let Some((_, Some(owner), _)) = waiting(&mut change, code).await?
            && owner != by.user_id
        {
            return Ok(Entered::Others);
        }
        // A page that was open since before an update of the server shows less, and knows no number.
        let agreed_to = approve.map(|page| page.clamp(PAGE_WITHOUT_NUMBER, PAGE));
        let answered: Option<Option<Uuid>> = sqlx::query_scalar(
            "UPDATE device_requests SET approved_by = $2, refused = $2 IS NULL, agreed_to = $3
             WHERE code_hash = $1 AND expires_at > now() AND approved_by IS NULL AND NOT refused
             RETURNING renews",
        )
        .bind(code.hash())
        .bind(approve.map(|_| by.id))
        .bind(agreed_to)
        .fetch_optional(&mut *change)
        .await?;
        let found = answered.is_some();
        if let (Some(Some(device)), Some(agreed_to)) = (answered, agreed_to) {
            sqlx::query("UPDATE sign_ins SET agreed_to = greatest(agreed_to, $2) WHERE id = $1")
                .bind(device)
                .bind(agreed_to)
                .execute(&mut *change)
                .await?;
            let entry = Entry::new(Action::DeviceRenewed).by(&by.username);
            entry.record(&mut *change).await?;
        }
        if !found {
            count_wrong_code(&mut change, by.user_id).await?;
        } else if approve.is_none() {
            Entry::new(Action::DeviceRefused)
                .by(&by.username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(if found {
            Entered::Found(())
        } else {
            Entered::Wrong
        })
    }

    /// Tells a device what the person decided. Its token exists only in this one answer.
    pub async fn progress(&self, secret: &Token) -> sqlx::Result<Progress> {
        let request: Option<(bool, Option<Uuid>, bool)> = sqlx::query_as(
            "SELECT refused, user_id, renews IS NOT NULL FROM device_requests LEFT JOIN sign_ins s ON s.id = approved_by
             WHERE secret_hash = $1 AND expires_at > now()",
        )
        .bind(secret.hash())
        .fetch_optional(&self.pool)
        .await?;
        let user_id = match request {
            None => return Ok(Progress::Gone),
            Some((true, ..)) => return Ok(Progress::Refused),
            Some((false, None, _)) => return Ok(Progress::Waiting),
            Some((false, Some(_), true)) => return Ok(Progress::Renewed),
            Some((false, Some(user_id), false)) => user_id,
        };
        let mut change = self.pool.begin().await?;
        // A new password ends all sign-ins, so none may start while it is saved.
        let username: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE id = $1 FOR SHARE")
                .bind(user_id)
                .fetch_optional(&mut *change)
                .await?;
        let request: Option<(String, i32)> = sqlx::query_as(
            "DELETE FROM device_requests WHERE secret_hash = $1 AND expires_at > now()
                 AND approved_by IN (SELECT id FROM current_sign_ins)
             RETURNING name, coalesce(agreed_to, $2)",
        )
        .bind(secret.hash())
        .bind(PAGE_WITHOUT_NUMBER)
        .fetch_optional(&mut *change)
        .await?;
        let (Some(username), Some((name, agreed_to))) = (username, request) else {
            return Ok(Progress::Gone);
        };
        let client = Client::Device {
            name: &name,
            agreed_to,
        };
        let token = start_sign_in(&mut change, user_id, &username, client).await?;
        change.commit().await?;
        Ok(Progress::Approved { token, username })
    }
}

/// The name of the device that shows this code, and if it's signed in already, whose it is and what they agreed to.
async fn waiting(
    change: &mut PgConnection,
    code: &Code,
) -> sqlx::Result<Option<(String, Option<Uuid>, Option<i32>)>> {
    sqlx::query_as(
        "SELECT name, user_id, s.agreed_to FROM device_requests LEFT JOIN sign_ins s ON s.id = renews
         WHERE code_hash = $1 AND expires_at > now() AND approved_by IS NULL AND NOT refused",
    )
    .bind(code.hash())
    .fetch_optional(change)
    .await
}

/// Holds the person's row until the change ends, so simultaneous guesses can't slip
/// through.
async fn may_enter_code(change: &mut PgConnection, user: Uuid) -> sqlx::Result<bool> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *change)
        .await?;
    sqlx::query("DELETE FROM wrong_device_codes WHERE user_id = $1 AND since < now() - interval '10 minutes'")
        .bind(user)
        .execute(&mut *change)
        .await?;
    let wrong: Option<i32> =
        sqlx::query_scalar("SELECT count FROM wrong_device_codes WHERE user_id = $1")
            .bind(user)
            .fetch_optional(change)
            .await?;
    Ok(wrong.unwrap_or(0) < MOST_WRONG_CODES)
}

async fn count_wrong_code(change: &mut PgConnection, user: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO wrong_device_codes AS w (user_id, count) VALUES ($1, 1)
         ON CONFLICT (user_id) DO UPDATE SET count = w.count + 1",
    )
    .bind(user)
    .execute(change)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_easy_to_type() {
        let code = Code::new();
        let shown = code.shown();
        assert_eq!(shown.len(), 9);
        assert!(shown.bytes().all(|c| c == b'-' || LETTERS.contains(&c)));
        for typed in [
            shown.to_lowercase(),
            format!(" {} ", shown.replace('-', " ")),
        ] {
            assert_eq!(Code::typed(&typed).0, code.0);
        }
    }

    #[test]
    fn only_what_looks_like_a_code_counts_as_one() {
        let codes = |text: &str| {
            let all = Code::written_in(text).into_iter();
            all.map(|code| code.0).collect::<Vec<_>>()
        };
        for text in [
            "BCDF-GHJK",
            "bcdfghjk",
            " bcdf ghjk\n",
            "Here it is: *BCDF-GHJK*.",
            "- bcdf-ghjk\n",
        ] {
            assert_eq!(codes(text), ["BCDFGHJK"], "{text}");
        }
        for text in [
            "Codes for https://x.test",
            "hmm mmmm lgtm",
            "BCD-FGHJK",
            "It is BCDF GHJK",
            "BCDF-GHJK-L",
            "BCDF-GHJA",
            "BCDFGHJKL",
        ] {
            assert!(codes(text).is_empty(), "{text}");
        }
        let maybe = Code::maybe_in("My code is bcdf ghjk, I think");
        assert_eq!(maybe[0].0, "BCDFGHJK");
        assert_eq!(maybe.len(), 1);
    }

    #[test]
    fn device_names_cannot_mislead() {
        let long = "a".repeat(100);
        for (given, expected) in [
            ("Alex's laptop", "Alex's laptop"),
            ("Büro-PC.local", "Büro-PC.local"),
            (" a\n\n b\t", "a b"),
            ("safe\u{202e}\u{200b}\u{0}<b>\"", "safeb"),
            ("\u{202e}", "Unnamed device"),
            (&long, &long[..60]),
        ] {
            assert_eq!(DeviceName::parse(given).0, expected);
        }
    }
}

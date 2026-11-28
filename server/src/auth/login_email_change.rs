//! `change-login-email --user <id> --email <address> [--revoke-sessions] [--remove-passkeys]`:
//! the owner gives an account another login email ([`DB::change_login_email`]), in the database
//! of `DATABASE_URL`. The old address is told by the server's next minute of housekeeping. Prints
//! the outcome and counts, never an id or an address, and exits 0 only after a line that starts
//! with `LOGIN EMAIL CHANGED` or `LOGIN EMAIL UNCHANGED`.

use super::email::parse_login_email;
use super::now_ms;
use super::store::{LoginEmailChange, LoginEmailChanged};
use crate::db::DB;

pub const USAGE: &str = "usage: change-login-email --user <id> --email <address> \
                         [--revoke-sessions] [--remove-passkeys]   (DATABASE_URL set)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub user_id: String,
    /// Checked by `parse_login_email`.
    pub email: String,
    pub change: LoginEmailChange,
}

/// The options of the command line (without the program's name). An address that cannot
/// receive our mail is refused here, before anything connects.
pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut user_id = None;
    let mut email = None;
    let mut change = LoginEmailChange::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--user" if user_id.is_none() => user_id = Some(rest.next().ok_or(USAGE)?.clone()),
            "--email" if email.is_none() => email = Some(rest.next().ok_or(USAGE)?.clone()),
            "--revoke-sessions" if !change.revoke_sessions => change.revoke_sessions = true,
            "--remove-passkeys" if !change.remove_passkeys => change.remove_passkeys = true,
            _ => return Err(USAGE.to_string()),
        }
    }
    let (Some(user_id), Some(email)) = (user_id, email) else {
        return Err(USAGE.to_string());
    };
    if user_id.is_empty() || user_id.contains('\0') {
        return Err("the user id is empty or has a U+0000".to_string());
    }
    let email = parse_login_email(&email)
        .ok_or_else(|| "the new address cannot receive our mail".to_string())?;
    Ok(Options {
        user_id,
        email,
        change,
    })
}

/// Changes the login email; `Ok` with the report for a change or for nothing to change, `Err`
/// with the reason otherwise.
pub async fn run(options: &Options, db: &DB) -> Result<String, String> {
    let changed = db
        .change_login_email(&options.user_id, &options.email, options.change, now_ms())
        .await
        .map_err(|e| format!("database: {e:#}"))?;
    match changed {
        LoginEmailChanged::Changed {
            old_email,
            sessions_revoked,
            passkeys_removed,
            ..
        } => Ok(format!(
            "LOGIN EMAIL CHANGED sessions_revoked={sessions_revoked} \
             passkeys_removed={passkeys_removed} old_address_told={}\n",
            if old_email.is_some() {
                "yes"
            } else {
                "no (it had none)"
            }
        )),
        LoginEmailChanged::Unchanged => {
            Ok("LOGIN EMAIL UNCHANGED (the account has this address already)\n".to_string())
        }
        LoginEmailChanged::NoSuchUser => Err("no user with this id: nothing changed".to_string()),
        LoginEmailChanged::Taken => {
            Err("another account has this login email: nothing changed".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn the_command_line_names_user_address_and_what_else_changes() {
        assert_eq!(
            parse_args(&args(&["--user", "u1", "--email", " Neu@Example.org "])).unwrap(),
            Options {
                user_id: "u1".to_string(),
                email: "Neu@Example.org".to_string(),
                change: LoginEmailChange::default(),
            }
        );
        let both = parse_args(&args(&[
            "--remove-passkeys",
            "--email",
            "a@b.de",
            "--revoke-sessions",
            "--user",
            "u1",
        ]))
        .unwrap();
        assert_eq!(
            both.change,
            LoginEmailChange {
                revoke_sessions: true,
                remove_passkeys: true
            }
        );
        for bad in [
            args(&[]),
            args(&["--user", "u1"]),
            args(&["--email", "a@b.de"]),
            args(&["--user", "u1", "--email"]),
            args(&["--user", "u1", "--email", "a@b.de", "--user", "u2"]),
            args(&[
                "--user",
                "u1",
                "--email",
                "a@b.de",
                "--revoke-sessions",
                "--revoke-sessions",
            ]),
            args(&["--user", "u1", "--email", "a@b.de", "extra"]),
        ] {
            assert_eq!(parse_args(&bad), Err(USAGE.to_string()), "{bad:?}");
        }
        assert!(parse_args(&args(&["--user", "u1", "--email", "nonsense"])).is_err());
        assert!(parse_args(&args(&["--user", "", "--email", "a@b.de"])).is_err());
        // The messages name no address.
        let error = parse_args(&args(&["--user", "u1", "--email", "x@@y.de"])).unwrap_err();
        assert!(!error.contains('@'), "{error}");
    }
}

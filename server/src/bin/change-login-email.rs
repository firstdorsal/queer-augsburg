//! `change-login-email --user <id> --email <address> [--revoke-sessions]
//! [--remove-second-factors]`: the owner gives an account another login email
//! (`auth::login_email_change`), in the database of `DATABASE_URL`. Prints the outcome and
//! counts, never an id, an address or a secret.

#![forbid(unsafe_code)]

use backend::auth::login_email_change::{parse_args, run};
use backend::db::DB;
use std::process::ExitCode;

fn main() -> ExitCode {
    // A panic message can quote data; only where it happened is printed.
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map_or_else(|| "unknown location".to_string(), |l| l.to_string());
        eprintln!("change-login-email: panicked at {location}");
    }));

    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_args(&args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL is not set");
        return ExitCode::from(2);
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            eprintln!("cannot start the runtime");
            return ExitCode::from(1);
        }
    };
    let outcome = runtime.block_on(async {
        let db = DB::connect(&database_url)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let outcome = run(&options, &db).await;
        db.pool.close().await;
        outcome
    });
    match outcome {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("{failure}");
            println!("LOGIN EMAIL NOT CHANGED");
            ExitCode::from(1)
        }
    }
}

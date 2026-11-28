//! `import-login-emails <check|import> --dump <dir> --expect-interossea-users <n>`: the login
//! emails of the existing users from Interossea's dump, into the database of `DATABASE_URL`. `n` is the owner's count of Interossea's `users` on the live
//! database. Prints names and counts, never an id or an address, and exits 0 only after the
//! line `LOGIN EMAILS VERIFIED …` (import) or `LOGIN EMAILS CHECKED …` (check).

#![forbid(unsafe_code)]

use backend::migrate::login_emails::{run, Mode, Options};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: import-login-emails <check|import> --dump <dir> \
                     --expect-interossea-users <n>   (DATABASE_URL set)";

fn parse_args() -> Result<Options, &'static str> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = None;
    let mut dump_dir = None;
    let mut expected = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "check" if mode.is_none() => mode = Some(Mode::Check),
            "import" if mode.is_none() => mode = Some(Mode::Import),
            "--dump" => {
                i += 1;
                dump_dir = Some(PathBuf::from(args.get(i).ok_or(USAGE)?));
            }
            "--expect-interossea-users" => {
                i += 1;
                expected = Some(args.get(i).ok_or(USAGE)?.parse().map_err(|_| USAGE)?);
            }
            _ => return Err(USAGE),
        }
        i += 1;
    }
    match (mode, dump_dir, expected) {
        (Some(mode), Some(dump_dir), Some(expected_interossea_users)) => Ok(Options {
            mode,
            dump_dir,
            expected_interossea_users,
        }),
        _ => Err(USAGE),
    }
}

fn main() -> ExitCode {
    // A panic message can quote data; only where it happened is printed.
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map_or_else(|| "unknown location".to_string(), |l| l.to_string());
        eprintln!("import-login-emails: panicked at {location}");
    }));

    let options = match parse_args() {
        Ok(options) => options,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL is not set");
        return ExitCode::from(2);
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            eprintln!("cannot start the runtime");
            return ExitCode::from(1);
        }
    };
    match runtime.block_on(run(&options, &database_url)) {
        Ok(report) => {
            print!("{}", report.render());
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("{failure}");
            println!("LOGIN EMAILS FAILED");
            ExitCode::from(1)
        }
    }
}

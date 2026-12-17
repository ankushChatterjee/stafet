//! `stafet`, the one program: the server, the runner, and every command.
//! Each command is a client of the protocol through `stafet-client`,
//! except `serve` and the few local admin commands that need the database
//! or the key file. See `docs/15_cli.md`.

mod cmd;
mod ctx;
mod fail;
mod input;
mod out;
mod render;
mod state;

use std::process::ExitCode;

use clap::{
    Parser,
    error::{ContextKind, ContextValue, ErrorKind},
};

fn main() -> ExitCode {
    let cli = match cmd::Cli::try_parse() {
        Ok(c) => c,
        Err(e) => return usage(e),
    };
    let ctx = ctx::Ctx::new(cli.json, cli.profile, cli.url);
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: cannot start: {e}");
            return ExitCode::from(1);
        }
    };
    match rt.block_on(cmd::run(&ctx, cli.cmd)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            f.print(ctx.out.json);
            ExitCode::from(f.exit.code())
        }
    }
}

/// Clap's own message, except that a stray word is not echoed: it may be a
/// secret someone tried to pass as an argument.
fn usage(e: clap::Error) -> ExitCode {
    let stray = matches!(
        e.get(ContextKind::InvalidArg),
        Some(ContextValue::String(a)) if !a.starts_with('-')
    );
    if e.kind() != ErrorKind::UnknownArgument || !stray {
        e.exit();
    }
    eprintln!("error: unexpected argument (not shown: values such as secrets are never arguments)");
    if let Some(ContextValue::StyledStr(u)) = e.get(ContextKind::Usage) {
        eprintln!("\n{u}");
    }
    ExitCode::from(2)
}

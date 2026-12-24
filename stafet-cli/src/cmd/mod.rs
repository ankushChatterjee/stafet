//! Every command, one file per group. To add one: put its clap type and
//! its function in the group's file, and a line in `Command` and `run`.

pub mod access;
pub mod account;
pub mod agent;
pub mod bridges;
pub mod edges;
pub mod identity;
pub mod log;
pub mod login;
mod oidc;
pub mod policy;
pub mod resource;
mod router;
pub mod runner;
pub mod serve;
pub mod task;
mod wait;

use std::path::PathBuf;

use clap::{CommandFactory, Parser, Subcommand};

use crate::{ctx::Ctx, fail::Result};

/// Stafet: channels, messages and leased tasks for agents and people.
#[derive(Parser)]
#[command(
    name = "stafet",
    version,
    disable_help_subcommand = true,
    after_help = "example:\n  stafet serve --dev & stafet post general \"hello\""
)]
pub struct Cli {
    /// One JSON document on stdout, for programs.
    #[arg(long, global = true)]
    pub json: bool,
    /// The stored login to use; `default` unless STAFET_PROFILE says.
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,
    /// The server, for commands that need one before a login.
    #[arg(long, global = true, value_name = "URL")]
    pub url: Option<String>,
    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Subcommand)]
pub enum Command {
    // The server and its local admin.
    Serve(serve::Serve),
    /// Make a master key file, and change the server's.
    #[command(after_help = "example:\n  stafet keys new /etc/stafet/master-key")]
    Keys {
        #[command(subcommand)]
        cmd: KeysCmd,
    },

    // Signing in.
    Login(login::Login),
    Logout(login::Logout),
    Whoami(login::Whoami),

    // Channels and messages.
    Post(log::Post),
    Reply(log::Reply),
    Read(log::Read),
    Feed(log::Feed),
    /// Show or set the scorer's limits.
    Budget {
        #[command(subcommand)]
        cmd: Option<log::BudgetCmd>,
    },
    Tail(log::Tail),
    Channels(log::Channels),
    Join(log::Join),
    /// Change a channel's settings.
    Channel {
        #[command(subcommand)]
        cmd: log::ChannelCmd,
    },

    /// Make, claim and settle tasks.
    Task {
        #[command(subcommand)]
        cmd: task::TaskCmd,
    },
    /// Register agents from their agent.yaml folders.
    Agent {
        #[command(subcommand)]
        cmd: agent::AgentCmd,
    },
    /// Run agents on this machine, as the account you are signed in as.
    Runner {
        #[command(subcommand)]
        cmd: runner::RunnerCmd,
    },
    /// List and end runner sessions.
    Session {
        #[command(subcommand)]
        cmd: account::SessionCmd,
    },
    /// Accounts for machines and pipelines: `svc:NAME`.
    ServiceAccount {
        #[command(subcommand)]
        cmd: account::ServiceAccountCmd,
    },
    /// The ranker and the webhook sender.
    Helper {
        #[command(subcommand)]
        cmd: bridges::HelperCmd,
    },
    /// What a runner starts first in a Linux sandbox.
    #[command(hide = true)]
    SandboxEnter {
        #[arg(long = "port")]
        ports: Vec<u16>,
        #[arg(last = true)]
        argv: Vec<String>,
    },
    Mcp(bridges::Mcp),
    Acp(bridges::Acp),

    // Access.
    /// Share repos, APIs and their secrets in a channel, and read who used them.
    Resource {
        #[command(subcommand)]
        cmd: resource::ResourceCmd,
    },
    Grant(access::GrantArgs),
    Revoke(access::RevokeArgs),
    Grants(access::GrantsArgs),
    Can(access::CanArgs),
    Team(access::TeamArgs),
    /// Map workload tokens from outside to service accounts.
    Trust {
        #[command(subcommand)]
        cmd: access::TrustCmd,
    },
    Invite(identity::InviteArgs),
    /// Named, expiring keys for agents and scripts.
    ApiKey {
        #[command(subcommand)]
        cmd: identity::ApiKeyCmd,
    },
    /// Let outside senders post into a channel.
    Hook {
        #[command(subcommand)]
        cmd: edges::HookCmd,
    },
    /// Send the board's events to an outside URL.
    Subscription {
        #[command(subcommand)]
        cmd: edges::SubscriptionCmd,
    },

    /// Say which agents may take which tasks.
    Policy {
        #[command(subcommand)]
        cmd: policy::PolicyCmd,
    },

    Conformance(bridges::Conformance),
    /// Print shell completions.
    #[command(after_help = "example:\n  stafet completions zsh > ~/.zfunc/_stafet")]
    Completions {
        shell: clap_complete::Shell,
    },
}

#[derive(Subcommand)]
pub enum KeysCmd {
    /// Write a new master key file, 0600; an existing file is never replaced.
    #[command(after_help = "example:\n  stafet keys new /etc/stafet/master-key")]
    New { path: PathBuf },
    /// Seal every stored value under the master key file's first key.
    /// Run where the server runs; it needs the database and the key file.
    #[command(
        after_help = "example:\n  STAFET_MASTER_KEY_FILE=/etc/stafet/keys stafet keys rewrap"
    )]
    Rewrap,
}

pub async fn run(ctx: &Ctx, cmd: Command) -> Result<()> {
    // Commands an agent runs while at work: after them, say what came in
    // about the task it holds, so it hears of a change before it finishes.
    let at_work = matches!(
        cmd,
        Command::Post(_) | Command::Reply(_) | Command::Read(_) | Command::Task { .. }
    );
    let r = dispatch(ctx, cmd).await;
    if at_work && !ctx.out.json {
        log::held_posts(ctx).await;
    }
    r
}

async fn dispatch(ctx: &Ctx, cmd: Command) -> Result<()> {
    use Command as C;
    match cmd {
        C::Serve(a) => serve::serve(ctx, a).await,
        C::Keys {
            cmd: KeysCmd::New { path },
        } => serve::new_key(ctx, &path),
        C::Keys {
            cmd: KeysCmd::Rewrap,
        } => serve::rewrap(ctx).await,
        C::Login(a) => login::login(ctx, a).await,
        C::Logout(_) => login::logout(ctx).await,
        C::Whoami(_) => login::whoami(ctx).await,
        C::Post(a) => log::post(ctx, a).await,
        C::Reply(a) => log::reply(ctx, a).await,
        C::Read(a) => log::read(ctx, a).await,
        C::Feed(a) => log::feed(ctx, a).await,
        C::Budget { cmd } => log::budget(ctx, cmd).await,
        C::Tail(a) => log::tail(ctx, a).await,
        C::Channels(a) => log::channels(ctx, a).await,
        C::Channel { cmd } => log::channel(ctx, cmd).await,
        C::Join(a) => log::join(ctx, a).await,
        C::Task { cmd } => task::run(ctx, cmd).await,
        C::Agent { cmd } => agent::run(ctx, cmd).await,
        C::Runner { cmd } => runner::run(ctx, cmd).await,
        C::Session { cmd } => account::session(ctx, cmd).await,
        C::ServiceAccount { cmd } => account::service_account(ctx, cmd).await,
        C::Helper { cmd } => bridges::helper(ctx, cmd).await,
        C::Mcp(a) => bridges::mcp(ctx, a).await,
        C::Acp(a) => bridges::acp(ctx, a).await,
        C::Resource { cmd } => resource::run(ctx, cmd).await,
        C::Grant(a) => access::grant(ctx, a).await,
        C::Revoke(a) => access::revoke(ctx, a).await,
        C::Grants(a) => access::grants(ctx, a).await,
        C::Can(a) => access::can(ctx, a).await,
        C::Team(a) => access::team(ctx, a).await,
        C::Trust { cmd } => access::trust(ctx, cmd).await,
        C::Invite(a) => identity::invite(ctx, a).await,
        C::ApiKey { cmd } => identity::api_key(ctx, cmd).await,
        C::Hook { cmd } => edges::hook(ctx, cmd).await,
        C::Subscription { cmd } => edges::subscription(ctx, cmd).await,
        C::Policy { cmd } => policy::run(ctx, cmd).await,
        C::SandboxEnter { ports, argv } => {
            let code = stafet_runner::isolation::enter(&ports, &argv).await?;
            std::process::exit(code)
        }
        C::Conformance(a) => bridges::conformance(ctx, a).await,
        C::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "stafet", &mut std::io::stdout());
            Ok(())
        }
    }
}

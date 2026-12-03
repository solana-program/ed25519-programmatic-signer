mod cli;
mod client;
mod commands;
mod mint_authority;
mod output;

pub use commands::{
    migrate::{
        Authorization, RequiredSigners,
        mint::MintMigrationOutput,
        program::ProgramMigrationOutput,
        scan::{
            MintScanItem, ProgramScanItem, ScanError, ScanOutput, SolScanItem, StakeScanItem,
            TokenCloseAuthorityScanItem, TokenScanItem, VoteScanItem,
        },
        sol::SolMigrationOutput,
        stake::StakeMigrationOutput,
        token::TokenMigrationOutput,
        token_account::TokenAccountMigrationOutput,
        vote::VoteMigrationOutput,
    },
    nonce::{
        advance::{NonceAdvanceAuthorizationOutput, NonceAdvanceOutput},
        create::NonceCreateOutput,
        show::NonceShowOutput,
        withdraw::{NonceWithdrawAuthorizationOutput, NonceWithdrawOutput},
    },
};
use {
    anyhow::Result,
    clap::{CommandFactory, FromArgMatches},
    cli::Cli,
};

pub async fn run() -> Result<()> {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    let output = commands::run(cli, matches).await?;
    println!("{output}");
    Ok(())
}

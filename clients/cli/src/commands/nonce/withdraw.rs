use {
    super::{NonceAuthority, send_transaction},
    crate::{
        cli::keypair_source_parser,
        client::Client,
        commands::transaction::{summary::next_nonce, v1_transaction::ComputeBudget},
        output::OutputFormat,
    },
    anyhow::{Context, Result, bail, ensure},
    base64::{Engine, prelude::BASE64_STANDARD},
    clap::Args,
    serde::{Deserialize, Serialize},
    solana_address::Address,
    solana_clap_v3_utils::input_parsers::signer::SignerSource,
    solana_native_token::{Sol, sol_str_to_lamports},
    spl_ed25519_programmatic_signer_interface::signing::sign_and_execute,
    spl_programmatic_signer_core::{
        instruction::{close_nonce, withdraw_nonce},
        message::execution_message as build_execution_message,
        pda::ProgrammaticSigner,
        state::Nonce,
    },
    std::fmt,
};

#[derive(Debug, Args)]
pub(crate) struct WithdrawCommand {
    /// Address of the nonce account to withdraw from.
    nonce_account: Address,

    /// Account receiving the withdrawn lamports.
    #[clap(value_name = "RECIPIENT_ADDRESS")]
    destination: Address,

    /// Amount to withdraw in SOL, or ALL to withdraw the whole balance and close the nonce
    /// account. A partial withdrawal must leave the nonce account rent-exempt.
    #[clap(value_parser = parse_amount)]
    amount: Amount,

    /// The nonce authority, or the authority whose derived ProgrammaticSigner PDA is the nonce
    /// authority: a keypair file, usb:// URL, prompt:// URL, or the ASK keyword. Defaults to the
    /// configured keypair. For a PDA nonce authority, also accepts the authority's address, which
    /// prints the execution message for it to sign externally and pass to
    /// `transaction submit`. For an account that was never initialized, for example one created
    /// with the wrong size, pass the nonce account's own keypair and withdraw ALL.
    #[clap(long, value_parser = keypair_source_parser())]
    nonce_authority: Option<SignerSource>,

    #[clap(flatten)]
    compute_budget: ComputeBudget,
}

#[derive(Clone, Copy, Debug)]
enum Amount {
    All,
    Lamports(u64),
}

/// Parse a SOL amount exactly, like the other Solana CLI withdraw commands, or ALL.
fn parse_amount(arg: &str) -> Result<Amount, String> {
    if arg == "ALL" {
        return Ok(Amount::All);
    }
    sol_str_to_lamports(arg)
        .map(Amount::Lamports)
        .ok_or_else(|| format!("invalid amount {arg:?}, expected a SOL amount or ALL"))
}

pub(super) async fn run(
    command: WithdrawCommand,
    client: &Client,
    output: OutputFormat,
) -> Result<String> {
    let authority = NonceAuthority::load(client, command.nonce_authority)?;
    let nonce_account = command.nonce_account;
    let destination = command.destination;
    ensure!(
        destination != nonce_account,
        "destination must differ from nonce account {nonce_account}"
    );

    let account = client.nonce_program_account(&nonce_account).await?;
    let lamports = match command.amount {
        Amount::All => account.lamports,
        Amount::Lamports(lamports) => lamports,
    };
    ensure!(lamports > 0, "withdrawal amount must be greater than zero");
    let remaining = account.lamports.checked_sub(lamports).with_context(|| {
        format!(
            "nonce account {nonce_account} has {}, less than the {} to withdraw",
            Sol(account.lamports),
            Sol(lamports)
        )
    })?;
    let build_withdraw = |signer: &Address| match command.amount {
        Amount::All => close_nonce(
            &spl_ed25519_programmatic_signer_interface::id(),
            signer,
            &nonce_account,
            &destination,
        ),
        Amount::Lamports(lamports) => withdraw_nonce(
            &spl_ed25519_programmatic_signer_interface::id(),
            signer,
            &nonce_account,
            &destination,
            lamports,
        ),
    };

    let Ok(previous) = Nonce::view(&account.data) else {
        // An uninitialized account, possibly with the wrong size, can only be closed, by its own
        // keypair.
        ensure!(
            authority.address == nonce_account,
            "nonce account {nonce_account} is not initialized, so only its own keypair can \
             withdraw from it. Pass the nonce account keypair as --nonce-authority"
        );
        ensure!(
            matches!(command.amount, Amount::All),
            "nonce account {nonce_account} is not initialized, so it can only be closed. Withdraw \
             ALL"
        );
        authority.ensure_can_sign()?;
        let withdraw = build_withdraw(&nonce_account);
        let signature = send_transaction(
            client,
            &[withdraw],
            Some(authority.signer.as_ref()),
            command.compute_budget,
        )
        .await?;
        return output.render(&NonceWithdrawOutput {
            signature,
            nonce_account: nonce_account.to_string(),
            destination: destination.to_string(),
            lamports,
            nonce: None,
        });
    };

    if remaining > 0 {
        let rent_exempt_minimum = client
            .minimum_balance_for_rent_exemption(Nonce::LEN)
            .await?;
        ensure!(
            remaining >= rent_exempt_minimum,
            "withdrawing {} would leave nonce account {nonce_account} with {}, below its \
             rent-exempt minimum of {}. Withdraw ALL to close it",
            Sol(lamports),
            Sol(remaining),
            Sol(rent_exempt_minimum)
        );
    }

    let pda = ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &authority.address,
    );
    let (signature, nonce) = if previous.authority == authority.address {
        // The authority withdraws directly, which leaves the nonce unchanged.
        authority.ensure_can_sign()?;
        let withdraw = build_withdraw(&authority.address);
        let signature = send_transaction(
            client,
            &[withdraw],
            Some(authority.signer.as_ref()),
            command.compute_budget,
        )
        .await?;
        (signature, previous.nonce)
    } else if previous.authority == pda {
        // The authority signs an execution message authorizing its PDA to consume the nonce and
        // withdraw via self-CPI.
        let withdraw = build_withdraw(&pda);
        let execution_message = build_execution_message(
            &spl_ed25519_programmatic_signer_interface::id(),
            &nonce_account,
            &pda,
            previous.nonce,
            &[withdraw],
            &[authority.address],
        )
        .context("invalid execution message")?;
        let updated_nonce = next_nonce(&nonce_account, &execution_message);

        if !authority.can_sign {
            command.compute_budget.ensure_unset(
                "an authority given as an address only prints the execution message. Pass them to \
                 `transaction submit`, which sends the relay transaction",
            )?;
            if !matches!(command.amount, Amount::All) && remaining == 0 {
                eprintln!(
                    "Warning: withdrawing {} equals the current balance of nonce account \
                     {nonce_account} and will close it unless more lamports arrive before \
                     execution. Withdraw ALL to always close it.",
                    Sol(lamports)
                );
            }
            return output.render(&NonceWithdrawExecutionOutput {
                nonce_account: nonce_account.to_string(),
                current_nonce: previous.nonce.to_string(),
                // `Amount::All` emits `CloseNonce`, so the account always closes. A numeric amount
                // emits `WithdrawNonce`, which keeps the account open with this nonce if lamports
                // arrive before execution.
                next_nonce: (!matches!(command.amount, Amount::All))
                    .then(|| updated_nonce.to_string()),
                destination: destination.to_string(),
                lamports,
                signer: authority.address.to_string(),
                execution_message: BASE64_STANDARD.encode(execution_message.serialize()),
            });
        }

        let execute = sign_and_execute(&execution_message, &[authority.signer.as_ref()])
            .with_context(|| {
                format!(
                    "failed to sign execution message with {}",
                    authority.address
                )
            })?;
        (
            send_transaction(client, &[execute], None, command.compute_budget).await?,
            updated_nonce,
        )
    } else {
        bail!(
            "nonce account {nonce_account} has authority {}, but the nonce authority given is {} \
             and its derived signer is {pda}",
            previous.authority,
            authority.address
        );
    };

    output.render(&NonceWithdrawOutput {
        signature,
        nonce_account: nonce_account.to_string(),
        destination: destination.to_string(),
        lamports,
        nonce: (remaining > 0).then(|| nonce.to_string()),
    })
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonceWithdrawOutput {
    pub signature: String,
    pub nonce_account: String,
    pub destination: String,
    pub lamports: u64,
    /// The nonce value after the withdrawal, or `None` when it closed the nonce account.
    pub nonce: Option<String>,
}

impl fmt::Display for NonceWithdrawOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "Signature: {}", self.signature)?;
        writeln!(formatter, "Nonce account: {}", self.nonce_account)?;
        writeln!(formatter, "Destination: {}", self.destination)?;
        writeln!(formatter, "Withdrawn: {}", Sol(self.lamports))?;
        match &self.nonce {
            Some(nonce) => write!(formatter, "Nonce: {nonce}"),
            None => write!(formatter, "Nonce account closed"),
        }
    }
}

/// The unsigned execution message for an authority that signs externally, and submits it with
/// `transaction submit`.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonceWithdrawExecutionOutput {
    pub nonce_account: String,
    pub current_nonce: String,
    /// `None` when withdrawing `ALL` (`CloseNonce`). For an exact numeric amount, the value the
    /// nonce holds if the account receives lamports before execution and stays open.
    pub next_nonce: Option<String>,
    pub destination: String,
    pub lamports: u64,
    pub signer: String,
    pub execution_message: String,
}

impl fmt::Display for NonceWithdrawExecutionOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "Nonce account: {}", self.nonce_account)?;
        writeln!(formatter, "Destination: {}", self.destination)?;
        match &self.next_nonce {
            Some(_) => writeln!(formatter, "Withdraw: {}", Sol(self.lamports))?,
            None => writeln!(
                formatter,
                "Withdraw: ALL (currently {}, closes the nonce account)",
                Sol(self.lamports)
            )?,
        }
        writeln!(formatter, "Signer: {}", self.signer)?;
        writeln!(formatter, "Current nonce value: {}", self.current_nonce)?;
        if let Some(next_nonce) = &self.next_nonce {
            writeln!(formatter, "Next nonce value: {next_nonce}")?;
        }
        writeln!(formatter)?;
        writeln!(
            formatter,
            "Execution message (base64):\n{}",
            self.execution_message
        )?;
        writeln!(formatter)?;
        writeln!(
            formatter,
            "Sign execution message with {}, then run:",
            self.signer
        )?;
        write!(
            formatter,
            "  transaction submit --execution-message <MESSAGE> --signature {}=<SIGNATURE>",
            self.signer
        )
    }
}

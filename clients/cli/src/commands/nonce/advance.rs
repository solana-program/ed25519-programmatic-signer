use {
    super::{NonceAuthority, send_transaction},
    crate::{
        cli::keypair_source_parser,
        client::Client,
        commands::transaction::{summary::next_nonce, v1_transaction::ComputeBudget},
        output::OutputFormat,
    },
    anyhow::{Context, Result, bail},
    base64::{Engine, prelude::BASE64_STANDARD},
    clap::Args,
    serde::{Deserialize, Serialize},
    solana_address::Address,
    solana_clap_v3_utils::input_parsers::signer::SignerSource,
    solana_hash::Hash,
    spl_ed25519_programmatic_signer_interface::{
        instruction::AuthoritySignature, signing::sign_and_execute,
    },
    spl_programmatic_signer_core::{
        instruction::execute, message::cancellation_message, pda::ProgrammaticSigner,
    },
    std::fmt,
};

#[derive(Debug, Args)]
pub(crate) struct AdvanceCommand {
    /// Address of the nonce account to advance.
    nonce_account: Address,

    /// The nonce authority, or the authority whose derived ProgrammaticSigner PDA is the nonce
    /// authority: a keypair file, usb:// URL, prompt:// URL, or the ASK keyword. Defaults to the
    /// configured keypair. For a PDA nonce authority, also accepts the authority's address, which
    /// prints the execution message for it to sign externally and pass to `transaction submit`.
    #[clap(long, value_parser = keypair_source_parser())]
    nonce_authority: Option<SignerSource>,

    /// Salt mixed into the nonce advance, which sets the next nonce value. Defaults to a
    /// random hash, so the next nonce value can't be predicted.
    #[clap(long, value_name = "HASH")]
    salt: Option<Hash>,

    #[clap(flatten)]
    compute_budget: ComputeBudget,
}

pub(super) async fn run(
    command: AdvanceCommand,
    client: &Client,
    output: OutputFormat,
) -> Result<String> {
    let authority = NonceAuthority::load(client, command.nonce_authority)?;
    let authority_address = authority.address;

    let nonce_account = command.nonce_account;
    let previous = client.nonce_account(&nonce_account).await?.state;
    let pda = ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &authority_address,
    );
    let salt = command
        .salt
        .unwrap_or_else(|| Hash::new_from_array(rand::random()));

    let additional_signers: &[Address] = if previous.authority == authority_address {
        authority.ensure_can_sign()?;
        &[]
    } else if previous.authority == pda {
        &[authority_address]
    } else {
        bail!(
            "nonce account {nonce_account} has authority {}, but the nonce authority given is \
             {authority_address} and its derived signer is {pda}",
            previous.authority
        );
    };

    // Both plain-key and PDA authorities advance through `Execute` with a salted cancellation
    // message (only `ConsumeNonce`, no payload instructions) so the next nonce commits to the
    // message hash
    let execution_message = cancellation_message(
        &spl_ed25519_programmatic_signer_interface::id(),
        &nonce_account,
        &previous.authority,
        previous.nonce,
        salt,
        additional_signers,
    )
    .context("invalid execution message")?;
    let updated_nonce = next_nonce(&nonce_account, &execution_message);

    let (relay_instruction, authority_signer) = if !additional_signers.is_empty() {
        if !authority.can_sign {
            command.compute_budget.ensure_unset(
                "an authority given as an address only prints the execution message. Pass them to \
                 `transaction submit`, which sends the relay transaction",
            )?;
            return output.render(&NonceAdvanceExecutionOutput {
                nonce_account: nonce_account.to_string(),
                current_nonce: previous.nonce.to_string(),
                execution_message: BASE64_STANDARD.encode(execution_message.serialize()),
                next_nonce: updated_nonce.to_string(),
                signer: authority_address.to_string(),
            });
        }

        let instruction = sign_and_execute(&execution_message, &[authority.signer.as_ref()])
            .with_context(|| {
                format!("failed to sign execution message with {authority_address}")
            })?;
        (instruction, None)
    } else {
        // A plain-key nonce authority signs the outer relay transaction directly instead of
        // passing a detached authority signature
        let relay_signers = (0..execution_message.header.num_required_signatures).collect();
        let instruction = execute(
            &spl_ed25519_programmatic_signer_interface::id(),
            Vec::<AuthoritySignature>::new(),
            relay_signers,
            &execution_message,
        );
        (instruction, Some(authority.signer))
    };

    let signature = send_transaction(
        client,
        &[relay_instruction],
        authority_signer.as_deref(),
        command.compute_budget,
    )
    .await?;

    output.render(&NonceAdvanceOutput {
        signature,
        nonce_account: nonce_account.to_string(),
        previous_nonce: previous.nonce.to_string(),
        nonce: updated_nonce.to_string(),
    })
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonceAdvanceOutput {
    pub signature: String,
    pub nonce_account: String,
    pub previous_nonce: String,
    pub nonce: String,
}

impl fmt::Display for NonceAdvanceOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "Signature: {}", self.signature)?;
        writeln!(formatter, "Nonce account: {}", self.nonce_account)?;
        writeln!(formatter, "Previous nonce: {}", self.previous_nonce)?;
        write!(formatter, "Nonce: {}", self.nonce)
    }
}

/// The unsigned execution message for an authority that signs externally, and submits it with
/// `transaction submit`.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonceAdvanceExecutionOutput {
    pub nonce_account: String,
    pub current_nonce: String,
    pub execution_message: String,
    pub next_nonce: String,
    pub signer: String,
}

impl fmt::Display for NonceAdvanceExecutionOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "Nonce account: {}", self.nonce_account)?;
        writeln!(formatter, "Signer: {}", self.signer)?;
        writeln!(formatter, "Current nonce value: {}", self.current_nonce)?;
        writeln!(formatter, "Next nonce value: {}", self.next_nonce)?;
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

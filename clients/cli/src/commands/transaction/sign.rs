use {
    super::{
        decode::{decompile_instructions, read_payload_message},
        summary::{
            SummarySigners, confirm_signing, next_nonce, render_signing_summary,
            sign_execution_message,
        },
        v1_transaction::{ComputeBudget, ensure_transaction_size, relay_message},
    },
    crate::{cli::keypair_source_parser, client::Client, output::OutputFormat},
    anyhow::{Context, Result, ensure},
    base64::{Engine, prelude::BASE64_STANDARD},
    clap::Args,
    serde::Serialize,
    solana_address::Address,
    solana_clap_v3_utils::input_parsers::signer::SignerSource,
    solana_hash::Hash,
    solana_message::{VersionedMessage, v1},
    solana_signature::Signature,
    solana_signer::Signer,
    spl_ed25519_programmatic_signer_interface::instruction,
    spl_programmatic_signer_core::{
        message::execution_message as build_execution_message, pda::ProgrammaticSigner,
    },
    std::{collections::BTreeSet, fmt},
};

#[derive(Debug, Args)]
pub(super) struct SignCommand {
    /// Base64-encoded v1 message. Its recent blockhash is ignored.
    #[clap(long)]
    message: String,

    /// Nonce account protecting this execution.
    #[clap(long)]
    nonce_account: Address,

    /// Nonce account authority.
    #[clap(long)]
    nonce_authority: Address,

    /// Expected nonce value. Pass the current value of the given nonce account to allow this
    /// transaction to be executed immediately. Pass the next nonce value from an earlier
    /// `transaction sign` to sign a message that can only execute after that one.
    #[clap(long)]
    nonce_hash: Hash,

    /// Full set of authorities promoting their derived PDA signers. Repeat for each authority.
    /// Each derived signer must be the nonce authority or a signer on the message. Addresses are
    /// sorted and de-duplicated before constructing the execution message.
    #[clap(long, required = true)]
    authority: Vec<Address>,

    /// Address that must approve the submission, such as a co-signing service, without the
    /// message referencing it. Repeat for each signer. It gets a signer slot on the execution
    /// message, filled at submission by its relay transaction signature or its own signature over
    /// the execution message. It must be on-curve, and must not be an --authority, the nonce
    /// authority, the nonce account, the programmatic signer program, any account referenced by
    /// the message, or an authority whose derived signer is the nonce authority or a signer on
    /// the message.
    #[clap(long, value_name = "ADDRESS")]
    required_relay_signer: Vec<Address>,

    /// Remove transaction config fields (such as compute unit limit and priority fee) from the
    /// message instead of rejecting it. These fields only apply to top-level transactions and are
    /// ignored during execution.
    #[clap(long)]
    strip_transaction_config: bool,

    /// Signer source: a keypair file, usb:// URL, prompt:// URL, or the ASK keyword.
    /// Repeat to sign with multiple local keys. Each must be in --authority.
    /// Omit to print the execution message without signing it, for authorities that sign it
    /// externally, such as a custody system or HSM.
    #[clap(long, value_parser = keypair_source_parser())]
    signer: Vec<SignerSource>,

    /// Hide the signing summary. Confirmation prompts and errors are still shown.
    #[clap(long)]
    quiet: bool,

    /// Skip the confirmation prompt for non-interactive signers (e.g. file keypairs).
    /// Hardware wallets still require approval on the device.
    #[clap(long)]
    yes: bool,
}

pub(super) fn run(command: SignCommand, client: &Client, output: OutputFormat) -> Result<String> {
    let message = read_payload_message(&command.message, command.strip_transaction_config)?;
    // Sort/dedupe so participants construct identical execution messages.
    let mut authorities = command.authority;
    authorities.sort_unstable();
    authorities.dedup();
    let mut required_relay_signers = command.required_relay_signer;
    required_relay_signers.sort_unstable();
    required_relay_signers.dedup();
    let message_signers =
        &message.account_keys[..usize::from(message.header.num_required_signatures)];
    let derived_signers = authorities
        .iter()
        .map(|authority| {
            ProgrammaticSigner::derive_address(
                &spl_ed25519_programmatic_signer_interface::id(),
                authority,
            )
        })
        .collect::<BTreeSet<_>>();
    // Message signers and the nonce authority that aren't promoted PDAs must sign at submission,
    // including authorities that also sign directly. Derived PDAs are promoted by `Execute`.
    let forwarded_signers = message_signers
        .iter()
        .chain(std::iter::once(&command.nonce_authority))
        .filter(|address| !derived_signers.contains(*address))
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    // Every promoted PDA, authority, forwarded signer, and required relay signer occupies a
    // signer slot in the execution message.
    let total_signers = derived_signers
        .iter()
        .chain(&authorities)
        .chain(&forwarded_signers)
        .chain(&required_relay_signers)
        .copied()
        .collect::<BTreeSet<_>>();
    ensure!(
        total_signers.len() <= usize::from(v1::MAX_SIGNATURES),
        "too many required signers for the execution message: {} exceeds the v1 limit of {}",
        total_signers.len(),
        v1::MAX_SIGNATURES
    );
    for authority in &authorities {
        ensure!(
            authority.is_on_curve(),
            "Authority {authority} is off-curve and cannot produce Ed25519 signatures"
        );
        let pda = ProgrammaticSigner::derive_address(
            &spl_ed25519_programmatic_signer_interface::id(),
            authority,
        );
        ensure!(
            pda == command.nonce_authority || message_signers.contains(&pda),
            "Authority {authority}'s derived signer {pda} is neither the nonce authority nor a \
             signer on the message"
        );
    }
    // Only allow adding required relay signers who don't otherwise appear in the message.
    for signer in &required_relay_signers {
        ensure!(
            !authorities.contains(signer),
            "{signer} is both an --authority and a --required-relay-signer"
        );
        ensure!(
            *signer != command.nonce_authority && !message_signers.contains(signer),
            "Required relay signer {signer} is the nonce authority or a signer on the message, so \
             it already signs"
        );
        ensure!(
            !message.account_keys.contains(signer)
                && *signer != command.nonce_account
                && *signer != spl_ed25519_programmatic_signer_interface::id(),
            "Required relay signer {signer} is already referenced by the execution message, so \
             adding it as a signer would grant it CPI signer privilege"
        );
        let pda = ProgrammaticSigner::derive_address(
            &spl_ed25519_programmatic_signer_interface::id(),
            signer,
        );
        ensure!(
            pda != command.nonce_authority && !message_signers.contains(&pda),
            "Required relay signer {signer}'s derived signer {pda} is the nonce authority or a \
             signer on the message, so its signature would promote it. Pass it with --authority \
             instead"
        );
        ensure!(
            signer.is_on_curve(),
            "Required relay signer {signer} is off-curve and cannot produce Ed25519 signatures"
        );
    }
    for signer in &forwarded_signers {
        ensure!(
            signer.is_on_curve(),
            "Forwarded signer {signer} is off-curve and cannot produce Ed25519 signatures. If it \
             is a programmatic signer PDA, pass its authority with --authority"
        );
    }

    let payload_instructions = decompile_instructions(&message);
    let additional_signers = derived_signers
        .iter()
        .chain(&authorities)
        .chain(&forwarded_signers)
        .chain(&required_relay_signers)
        .copied()
        .collect::<Vec<_>>();
    let execution_message = build_execution_message(
        &spl_ed25519_programmatic_signer_interface::id(),
        &command.nonce_account,
        &command.nonce_authority,
        command.nonce_hash,
        &payload_instructions,
        &additional_signers,
    )
    .context("invalid execution message")?;
    ensure_relay_transaction_fits(
        &execution_message,
        &authorities,
        &forwarded_signers,
        &required_relay_signers,
    )?;
    let encoded_execution_message = BASE64_STANDARD.encode(execution_message.serialize());
    let execution_message_hash =
        VersionedMessage::hash_raw_message(&execution_message.serialize()).to_string();
    let next_nonce = next_nonce(&command.nonce_account, &execution_message).to_string();

    let signers = command
        .signer
        .iter()
        .map(|source| client.load_signer(source, "message authority", false))
        .collect::<Result<Vec<_>>>()?;
    let mut unique_signers = Vec::new();
    for signer in signers {
        let address = signer.try_pubkey()?;
        ensure!(
            authorities.contains(&address),
            "Signer {address} is not in the supplied --authority list"
        );
        if !unique_signers
            .iter()
            .any(|(existing, _)| existing == &address)
        {
            unique_signers.push((address, signer));
        }
    }

    if !command.quiet {
        eprintln!(
            "{}",
            render_signing_summary(
                &execution_message,
                &command.nonce_account,
                &command.nonce_authority,
                &SummarySigners {
                    authorities: &authorities,
                    forwarded: &forwarded_signers,
                    required_relay: &required_relay_signers,
                },
                if unique_signers.is_empty() {
                    "Returns forwarded signers, the consumed and next nonce values, the message \
                     hash, a timestamp, and the base64 execution message for external signers. \
                     Nothing is signed or submitted."
                } else {
                    "Signing returns addresses, signatures, forwarded signers, the consumed and \
                     next nonce values, the message hash, a timestamp, and the base64 execution \
                     message. Nothing is submitted."
                },
            )?
        );
    }
    confirm_signing(&unique_signers, command.yes)?;
    let signatures = sign_execution_message(&execution_message, &unique_signers)?
        .into_iter()
        .map(|(authority, signature)| AuthoritySignature {
            address: authority.to_string(),
            signature: signature.to_string(),
        })
        .collect();
    output.render(&SignOutput {
        execution_message: encoded_execution_message,
        execution_message_hash,
        consumed_nonce: command.nonce_hash.to_string(),
        next_nonce,
        forwarded_signers: forwarded_signers.iter().map(ToString::to_string).collect(),
        required_relay_signers: required_relay_signers
            .iter()
            .map(ToString::to_string)
            .collect(),
        signatures,
        timestamp: format!("{:.0}", jiff::Timestamp::now()),
    })
}

#[derive(Serialize)]
struct SignOutput {
    execution_message: String,
    /// Hash of the execution message, which the signatures cover.
    execution_message_hash: String,
    /// The nonce value the execution consumes, which is the execution message's recent blockhash.
    consumed_nonce: String,
    next_nonce: String,
    forwarded_signers: Vec<String>,
    required_relay_signers: Vec<String>,
    signatures: Vec<AuthoritySignature>,
    /// UTC time the output was produced, in RFC 3339 format.
    timestamp: String,
}

#[derive(Serialize)]
struct AuthoritySignature {
    address: String,
    signature: String,
}

impl fmt::Display for SignOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for entry in &self.signatures {
            writeln!(f, "Address: {}", entry.address)?;
            writeln!(f, "Signature: {}", entry.signature)?;
            writeln!(f)?;
        }
        if !self.forwarded_signers.is_empty() {
            writeln!(f, "Forwarded signers (sign at submission):")?;
            for address in &self.forwarded_signers {
                writeln!(f, "  {address}")?;
            }
            writeln!(f)?;
        }
        if !self.required_relay_signers.is_empty() {
            writeln!(f, "Required relay signers (sign at submission):")?;
            for address in &self.required_relay_signers {
                writeln!(f, "  {address}")?;
            }
            writeln!(f)?;
        }
        writeln!(f, "Consumed nonce value: {}", self.consumed_nonce)?;
        writeln!(f, "Next nonce value (after execution): {}", self.next_nonce)?;
        writeln!(f, "Execution message hash: {}", self.execution_message_hash)?;
        writeln!(f, "Timestamp: {}", self.timestamp)?;
        writeln!(f)?;
        write!(f, "Execution message (base64):\n{}", self.execution_message)
    }
}

/// Check that the smallest relay transaction `transaction submit` could build for the execution
/// message fits within the transaction size limit, so it can be submitted. The actual one is
/// checked at submission, and may be larger, for example if there are extra accounts or a durable
/// nonce.
fn ensure_relay_transaction_fits(
    execution_message: &v1::Message,
    authorities: &[Address],
    forwarded_signers: &[Address],
    required_relay_signers: &[Address],
) -> Result<()> {
    let execution_signers = &execution_message.account_keys
        [..usize::from(execution_message.header.num_required_signatures)];
    // Authorities carry indexed offchain signatures in `Execute`, while forwarded and required
    // relay signers sign on the outer relay transaction (smaller than offchain signatures, and
    // able to share the fee payer slot).
    let signatures = execution_signers
        .iter()
        .enumerate()
        .filter(|(_, address)| authorities.contains(address))
        .map(|(index, _)| instruction::AuthoritySignature {
            // Infallible: `execution_signers` has at most `v1::MAX_SIGNATURES` (12) entries.
            account_index: instruction::AccountIndex::try_from(index).unwrap(),
            signature: Signature::default(),
        })
        .collect();
    let relay_signers = forwarded_signers
        .iter()
        .chain(required_relay_signers)
        .copied()
        .collect::<Vec<_>>();
    // Pick a relay signer or authority as fee payer so no extra account key is added.
    // Infallible: --authority is required, so `authorities` is non-empty.
    let fee_payer = relay_signers.first().unwrap_or(&authorities[0]);
    let message = relay_message(
        execution_message,
        signatures,
        &relay_signers,
        fee_payer,
        None,
        Hash::default(),
        ComputeBudget::default(),
    )?;
    ensure_transaction_size(
        "the smallest relay transaction for this execution message",
        &message,
    )
}

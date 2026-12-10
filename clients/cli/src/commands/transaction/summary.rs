use {
    super::parse::{encode_execution_message, undecoded_instructions},
    anyhow::{Context, Result, ensure},
    indoc::formatdoc,
    solana_address::Address,
    solana_hash::Hash,
    solana_message::{VersionedMessage, v1},
    solana_sha256_hasher::hash,
    solana_signature::Signature,
    solana_signer::Signer,
    spl_programmatic_signer_core::{pda::ProgrammaticSigner, state::Nonce},
    std::io,
};

/// The value the nonce account holds after `Execute` runs `execution_message`, whose lifetime
/// specifier is the expected nonce. Each advance commits to the exact signed v1 message, so
/// the successor is known offline, and a message signed against it can only execute after this
/// one.
pub(crate) fn next_nonce(nonce_account: &Address, execution_message: &v1::Message) -> Hash {
    Nonce {
        nonce: execution_message.lifetime_specifier,
        ..Nonce::default()
    }
    .derive_execute_nonce(
        &spl_ed25519_programmatic_signer_interface::id(),
        nonce_account,
        &hash(&execution_message.serialize()),
    )
}

/// The signers on an execution message, by role.
pub(super) struct SummarySigners<'a> {
    /// Authorities promoting their derived PDA signers.
    pub(super) authorities: &'a [Address],
    /// Signers forwarded from the outer relay transaction.
    pub(super) forwarded: &'a [Address],
    /// Signers that only approve the submission.
    pub(super) required_relay: &'a [Address],
}

/// Describe what signing the execution message authorizes. `closing` says what happens after
/// signing.
pub(super) fn render_signing_summary(
    execution_message: &v1::Message,
    nonce_account: &Address,
    nonce_authority: &Address,
    signers: &SummarySigners,
    closing: &str,
) -> Result<String> {
    let encoded_execution_message = encode_execution_message(execution_message);
    let execution_json = serde_json::to_string_pretty(&encoded_execution_message)?;
    let review_section = review_section(
        execution_message,
        &undecoded_instructions(&encoded_execution_message),
        signers,
    );
    let authorities_section = if signers.authorities.is_empty() {
        String::new()
    } else {
        let signing_keys = signers
            .authorities
            .iter()
            .map(|authority| {
                let pda = ProgrammaticSigner::derive_address(
                    &spl_ed25519_programmatic_signer_interface::id(),
                    authority,
                );
                format!("  {authority} (derived signer: {pda})")
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!("PDA promotion authorities:\n{signing_keys}\n")
    };
    let submission_signers_section = [
        signer_section("Forwarded signers (sign at submission)", signers.forwarded),
        signer_section(
            "Required relay signers (sign at submission)",
            signers.required_relay,
        ),
    ]
    .concat();
    let signer_sections = if authorities_section.is_empty() {
        submission_signers_section
            .trim_start_matches('\n')
            .to_owned()
    } else {
        format!("{authorities_section}{submission_signers_section}")
    };
    let execution_message_hash = VersionedMessage::hash_raw_message(&execution_message.serialize());
    let expected_nonce = execution_message.lifetime_specifier;
    let next_nonce = next_nonce(nonce_account, execution_message);
    Ok(formatdoc! {"
        === Signing ===
        Execution message hash: {execution_message_hash}
        {signer_sections}
        === Replay protection ===
        Nonce account address: {nonce_account}
        Nonce authority: {nonce_authority}
        Expected nonce value (execution message's recent blockhash): {expected_nonce}
        Next nonce value (after this message executes): {next_nonce}

        === Execution message ===
        Your signatures authorize this message, including its accounts, permissions,
        and instructions (instruction 0 consumes the nonce, and the rest run via CPI).

        v1 message:
        {execution_json}
        {review_section}
        {closing}"
    })
}

/// Instructions the summary cannot decode, with the signers each receives via CPI, or nothing when
/// every instruction is decoded. Placed last so it sits next to the confirmation prompt.
fn review_section(
    execution_message: &v1::Message,
    undecoded: &[usize],
    signers: &SummarySigners,
) -> String {
    if undecoded.is_empty() {
        return String::new();
    }
    let derived_signers = signers
        .authorities
        .iter()
        .map(|authority| {
            (
                ProgrammaticSigner::derive_address(
                    &spl_ed25519_programmatic_signer_interface::id(),
                    authority,
                ),
                authority,
            )
        })
        .collect::<Vec<_>>();
    let instructions = undecoded
        .iter()
        .map(|&index| {
            // Infallible: the execution message is sanitized, so every index is in bounds.
            let instruction = &execution_message.instructions[index];
            let program_id =
                execution_message.account_keys[usize::from(instruction.program_id_index)];
            let mut signer_indexes = instruction
                .accounts
                .iter()
                .map(|account| usize::from(*account))
                .filter(|&account| {
                    if !execution_message.is_signer(account) {
                        return false;
                    }
                    let address = &execution_message.account_keys[account];
                    derived_signers.iter().any(|(pda, _)| pda == address)
                        || signers.forwarded.contains(address)
                })
                .collect::<Vec<_>>();
            signer_indexes.sort_unstable();
            signer_indexes.dedup();
            let cpi_signers = signer_indexes
                .into_iter()
                .map(|account| {
                    let address = execution_message.account_keys[account];
                    match derived_signers.iter().find(|(pda, _)| *pda == address) {
                        Some((_, authority)) => {
                            format!("    {address} (PDA of {authority})")
                        }
                        None => format!("    {address}"),
                    }
                })
                .collect::<Vec<_>>();
            let cpi_signers = if cpi_signers.is_empty() {
                "  No signers".to_owned()
            } else {
                format!("  Signers it receives:\n{}", cpi_signers.join("\n"))
            };
            let length = instruction.data.len();
            let bytes = if length == 1 { "byte" } else { "bytes" };
            format!(
                "Instruction {index}: program {program_id}\n  Data: {length} {bytes} (see \
                 instructions[{index}] in the execution message above)\n{cpi_signers}"
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    formatdoc! {"

        === Review required ===
        This CLI cannot decode these execution message instructions. Check each program and its
        instruction data independently before signing. Each signer listed is a signer for that
        program.
        {instructions}
        "
    }
}

/// A titled list of signers, or nothing when there are none.
fn signer_section(title: &str, signers: &[Address]) -> String {
    if signers.is_empty() {
        return String::new();
    }
    let signers = signers
        .iter()
        .map(|address| format!("  {address}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("\n{title}:\n{signers}\n")
}

/// Confirm once before signing if any signer has no approval step of its own.
pub(super) fn confirm_signing(
    signers: &[(Address, Box<dyn Signer>)],
    skip_confirmation: bool,
) -> Result<()> {
    if skip_confirmation || signers.iter().all(|(_, signer)| signer.is_interactive()) {
        return Ok(());
    }
    let addresses = signers
        .iter()
        .map(|(address, _)| address.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    eprint!("Sign this message for {addresses}? [y/N] ");
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .context("failed to read signing confirmation")?;
    let answer = answer.trim();
    ensure!(
        answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"),
        "signing cancelled"
    );
    Ok(())
}

/// Sign the execution message with each signer.
pub(super) fn sign_execution_message(
    execution_message: &v1::Message,
    signers: &[(Address, Box<dyn Signer>)],
) -> Result<Vec<(Address, Signature)>> {
    let message_bytes = execution_message.serialize();
    signers
        .iter()
        .map(|(authority, signer)| {
            let signature = signer
                .try_sign_message(&message_bytes)
                .with_context(|| format!("failed to sign execution message with {authority}"))?;
            Ok((*authority, signature))
        })
        .collect()
}

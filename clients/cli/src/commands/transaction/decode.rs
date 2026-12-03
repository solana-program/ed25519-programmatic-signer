use {
    anyhow::{Context, Result, bail, ensure},
    base64::{Engine, prelude::BASE64_STANDARD},
    solana_instruction::{AccountMeta, Instruction},
    solana_message::{VersionedMessage, v1},
    solana_sanitize::Sanitize,
    spl_programmatic_signer_core::instruction::Instruction as CoreInstruction,
    std::collections::BTreeSet,
};

pub(super) fn is_allowed_self_instruction(data: &[u8]) -> bool {
    matches!(
        CoreInstruction::<()>::try_from_bytes(data),
        Ok(CoreInstruction::InitializeNonce
            | CoreInstruction::WithdrawNonce { .. }
            | CoreInstruction::CloseNonce)
    )
}

/// Decode and sanitize a base64-encoded message. `name` describes the message in errors.
pub(super) fn read_message(input: &str, name: &str) -> Result<VersionedMessage> {
    let bytes = BASE64_STANDARD
        .decode(input.trim())
        .with_context(|| format!("invalid base64 {name}"))?;
    let message: VersionedMessage =
        wincode::deserialize_exact(&bytes).with_context(|| format!("invalid serialized {name}"))?;
    message
        .sanitize()
        .with_context(|| format!("invalid {name}"))?;
    Ok(message)
}

/// Read an execution message whose payload instructions `Execute` can invoke. Transaction config
/// fields only apply to top-level transactions, so they are rejected unless
/// `strip_transaction_config` is set, in which case they are cleared.
pub(super) fn read_execution_message(
    input: &str,
    strip_transaction_config: bool,
) -> Result<v1::Message> {
    let mut message = read_message(input, "execution message")?;
    if let (true, VersionedMessage::V1(message)) = (strip_transaction_config, &mut message) {
        message.config = v1::TransactionConfig::default();
    }
    validate_execution_message(message)
}

/// Check that a message can be built into an execution message and invoked via CPI.
/// Sanitizing a v1 message also rejects duplicate account keys.
pub(super) fn validate_execution_message(message: VersionedMessage) -> Result<v1::Message> {
    let VersionedMessage::V1(message) = message else {
        bail!("the program supports only v1 execution messages");
    };
    message.sanitize().context("invalid execution message")?;
    ensure!(
        message.config == v1::TransactionConfig::default(),
        "execution message must not set transaction config fields, which only apply to top-level \
         transactions. Pass --strip-transaction-config to remove them"
    );
    ensure!(
        !message.instructions.iter().any(|ix| {
            message.account_keys.get(usize::from(ix.program_id_index))
                == Some(&spl_ed25519_programmatic_signer_interface::ID)
                && !is_allowed_self_instruction(&ix.data)
        }),
        "execution message must not invoke Execute or ConsumeNonce on the programmatic signer \
         program"
    );
    Ok(message)
}

/// Read a v1 authorization message that `Execute` accepts.
pub(super) fn read_authorization_message(input: &str) -> Result<v1::Message> {
    let VersionedMessage::V1(message) = read_message(input, "authorization message")? else {
        bail!("the program supports only v1 authorization messages");
    };
    ensure!(
        message.config == v1::TransactionConfig::default(),
        "authorization message must not set transaction config fields"
    );
    Ok(message)
}

/// Reconstruct [`Instruction`] values from a sanitized `v1::Message`.
pub(super) fn decompile_instructions(message: &v1::Message) -> Vec<Instruction> {
    message
        .instructions
        .iter()
        .map(|ix| Instruction {
            program_id: message.account_keys[usize::from(ix.program_id_index)],
            accounts: ix
                .accounts
                .iter()
                .map(|&index| {
                    let idx = usize::from(index);
                    AccountMeta {
                        pubkey: message.account_keys[idx],
                        is_signer: message.is_signer(idx),
                        is_writable: message
                            .is_maybe_writable_with_reserved_addresses(idx, None::<&BTreeSet<_>>),
                    }
                })
                .collect(),
            data: ix.data.clone(),
        })
        .collect()
}

use {
    crate::{
        id,
        instruction::{AuthoritySignature, Instruction},
    },
    alloc::{string::ToString, vec::Vec},
    solana_instruction::Instruction as SolanaInstruction,
    solana_message::v1,
    solana_signer::{SignerError, signers::Signers},
    spl_programmatic_signer_core::instruction::execute,
};

/// Signs `message` with `signers`, returning one [`AuthoritySignature`] per signer indexed into
/// `message.account_keys[..num_required_signatures]` and ordered by `account_index`.
pub fn sign_execution_message<S: Signers + ?Sized>(
    message: &v1::Message,
    signers: &S,
) -> Result<Vec<AuthoritySignature>, SignerError> {
    validate_execution_message(message)?;

    let required = message.header.num_required_signatures;
    let expected_keys = &message.account_keys[..usize::from(required)];

    let signer_pubkeys = signers.try_pubkeys()?;
    let mut positions = Vec::with_capacity(signer_pubkeys.len());
    for pubkey in &signer_pubkeys {
        let Some((position, _)) = (0..required)
            .zip(expected_keys)
            .find(|(_, expected)| *expected == pubkey)
        else {
            return Err(SignerError::KeypairPubkeyMismatch);
        };
        if positions.contains(&position) {
            return Err(SignerError::InvalidInput("duplicate signer".to_string()));
        }
        positions.push(position);
    }

    let message_bytes = message.serialize();
    let raw_signatures = signers.try_sign_message(&message_bytes)?;
    if raw_signatures.len() != positions.len() {
        return Err(SignerError::InvalidInput(
            "signer returned mismatched signature count".to_string(),
        ));
    }

    let mut signatures = positions
        .into_iter()
        .zip(raw_signatures)
        .map(|(account_index, signature)| AuthoritySignature {
            account_index,
            signature,
        })
        .collect::<Vec<_>>();
    signatures.sort_unstable_by_key(|entry| entry.account_index);

    Ok(signatures)
}

/// Signs `message` with `signers` and builds the corresponding onchain `Execute` instruction with
/// no relay signers.
///
/// For messages that also require relay transaction signers, call [`sign_execution_message`] and
/// pass the result to [`spl_programmatic_signer_core::instruction::execute`].
pub fn sign_and_execute<S: Signers + ?Sized>(
    message: &v1::Message,
    signers: &S,
) -> Result<SolanaInstruction, SignerError> {
    let signatures = sign_execution_message(message, signers)?;
    Ok(execute(&id(), signatures, Vec::new(), message))
}

fn validate_execution_message(message: &v1::Message) -> Result<(), SignerError> {
    message
        .validate()
        .map_err(|_| SignerError::InvalidInput("invalid execution message".to_string()))?;

    // `Execute` strips `config` on the wire and reconstructs `TransactionConfig::default()` onchain
    if message.config != v1::TransactionConfig::default() {
        return Err(SignerError::InvalidInput(
            "execution message must not set transaction config".to_string(),
        ));
    }

    // Require the non-callable `ConsumeNonce` marker so this helper cannot sign a regular v1 tx
    let [consume_ix, ..] = message.instructions.as_slice() else {
        return Err(SignerError::InvalidInput(
            "execution message must start with ConsumeNonce".to_string(),
        ));
    };

    let is_valid_consume = consume_ix.accounts.len() == 2
        && message
            .account_keys
            .get(usize::from(consume_ix.program_id_index))
            == Some(&id())
        && matches!(
            Instruction::try_from_bytes(&consume_ix.data),
            Ok(Instruction::ConsumeNonce)
        );

    if !is_valid_consume {
        return Err(SignerError::InvalidInput(
            "execution message must start with ConsumeNonce".to_string(),
        ));
    }

    Ok(())
}

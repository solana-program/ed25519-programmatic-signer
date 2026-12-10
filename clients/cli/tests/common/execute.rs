use {
    base64::{Engine, prelude::BASE64_STANDARD},
    solana_address::Address,
    solana_instruction::{AccountMeta, Instruction},
    solana_message::{VersionedMessage, v1},
    solana_signer::Signer,
    spl_programmatic_signer_core::{
        message::execution_message as build_execution_message, pda::ProgrammaticSigner,
    },
    std::collections::BTreeSet,
};

pub fn programmatic_signer(authority: &Address) -> Address {
    ProgrammaticSigner::derive_address(&spl_ed25519_programmatic_signer_interface::id(), authority)
}

/// Build the v1 execution message the way `transaction sign` does.
pub fn build_authorization_message(
    message: &v1::Message,
    nonce_account: &Address,
    nonce_authority: &Address,
    authorities: &[Address],
) -> VersionedMessage {
    build_execution_message_with_relay_signers(
        message,
        nonce_account,
        nonce_authority,
        authorities,
        &[],
    )
}

/// Build the v1 execution message the way `transaction sign` does, including approval-only
/// `required_relay_signers`.
pub fn build_execution_message_with_relay_signers(
    message: &v1::Message,
    nonce_account: &Address,
    nonce_authority: &Address,
    authorities: &[Address],
    required_relay_signers: &[Address],
) -> VersionedMessage {
    let mut authorities = authorities.to_vec();
    authorities.sort_unstable();
    authorities.dedup();
    let derived_signers = authorities
        .iter()
        .map(programmatic_signer)
        .collect::<BTreeSet<_>>();
    let message_signers =
        &message.account_keys[..usize::from(message.header.num_required_signatures)];
    let forwarded_signers = message_signers
        .iter()
        .chain([nonce_authority])
        .filter(|address| !derived_signers.contains(*address))
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut required_relay_signers = required_relay_signers.to_vec();
    required_relay_signers.sort_unstable();
    required_relay_signers.dedup();
    let additional_signers = derived_signers
        .iter()
        .chain(&authorities)
        .chain(&forwarded_signers)
        .chain(&required_relay_signers)
        .copied()
        .collect::<Vec<_>>();
    let payload_instructions = message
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
        .collect::<Vec<_>>();
    VersionedMessage::V1(
        build_execution_message(
            &spl_ed25519_programmatic_signer_interface::id(),
            nonce_account,
            nonce_authority,
            message.lifetime_specifier,
            &payload_instructions,
            &additional_signers,
        )
        .unwrap(),
    )
}

pub fn encode(message: &VersionedMessage) -> String {
    BASE64_STANDARD.encode(message.serialize())
}

/// An `ADDRESS=SIGNATURE` pair for `message`, as printed by `transaction sign`.
pub fn signature_entry(signer: &impl Signer, message: &VersionedMessage) -> String {
    format!(
        "{}={}",
        signer.pubkey(),
        signer.sign_message(&message.serialize())
    )
}

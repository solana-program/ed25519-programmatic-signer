pub mod helpers;

use {
    helpers::{
        common::decode_state,
        execute_builder::{DEFAULT_TRANSFER_LAMPORTS, ExecuteBuilder},
    },
    solana_address::Address,
    solana_keypair::Keypair,
    solana_signature::Signature,
    solana_signer::Signer as _,
    solana_system_interface::instruction::transfer,
    spl_ed25519_programmatic_signer_interface::{id, instruction::AuthoritySignature},
    spl_programmatic_signer_core::{error::Error, pda::ProgrammaticSigner},
};

#[test]
fn rejects_invalid_ed25519_signature() {
    // Flipping a signature byte fails verification
    ExecuteBuilder::default()
        .mutate_signatures(|_, sigs| {
            let mut bytes = *sigs[0].signature.as_array();
            bytes[0] ^= 0xff;
            sigs[0].signature = Signature::from(bytes);
        })
        .check_err(Error::InvalidSignature)
        .execute();

    // Signing the exact same message with a different keypair fails verification
    let stranger = Keypair::new();
    ExecuteBuilder::default()
        .mutate_signatures(move |message, sigs| {
            sigs[0].signature = stranger.sign_message(&message.serialize());
        })
        .check_err(Error::InvalidSignature)
        .execute();
}

#[test]
fn rejects_forged_identity_key_signature() {
    // Non-strict Ed25519 verification accepts a forged signature for any message when the public
    // key is the identity point (`[1, 0, ...]`), the first 32 signature bytes are the base point,
    // and the last 32 bytes are `1`. This confirms we call `verify_with_hasher_strict`.
    let mut identity = [0u8; 32];
    identity[0] = 1;

    let mut forged = [0u8; 64];
    forged[..32].fill(102);
    forged[0] = 88;
    forged[32] = 1;

    ExecuteBuilder::default()
        .unsigned_authority(Address::from(identity))
        .mutate_signatures(move |_, sigs| {
            sigs.push(AuthoritySignature {
                account_index: 1,
                signature: Signature::from(forged),
            });
        })
        .check_err(Error::InvalidSignature)
        .execute();
}

#[test]
fn executes_single_and_multi_authority_ed25519_transfers() {
    let single = ExecuteBuilder::default().execute();
    assert_eq!(
        single.account(&single.recipient).lamports,
        DEFAULT_TRANSFER_LAMPORTS
    );
    assert_ne!(
        decode_state(single.nonce_account()).nonce,
        single.message.lifetime_specifier
    );

    let alice = Keypair::new();
    let bob = Keypair::new();
    let alice_signer = ProgrammaticSigner::derive_address(&id(), &alice.pubkey());
    let bob_signer = ProgrammaticSigner::derive_address(&id(), &bob.pubkey());
    let recipient = Address::new_unique();

    let multi = ExecuteBuilder::default()
        .authority(alice)
        .authority(bob)
        .funded_account(bob_signer)
        .payload_ixs(vec![
            transfer(&alice_signer, &recipient, 1_000_000),
            transfer(&bob_signer, &recipient, 2_500_000),
        ])
        .execute();
    assert_eq!(multi.account(&recipient).lamports, 3_500_000);
}

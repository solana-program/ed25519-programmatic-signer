use {
    solana_address::Address,
    solana_hash::Hash,
    solana_keypair::Keypair,
    solana_message::{MessageHeader, v1},
    solana_signer::{Signer, SignerError},
    spl_ed25519_programmatic_signer_interface::{
        id,
        instruction::{AccountIndex, AuthoritySignature, Instruction},
        signing::{sign_and_execute, sign_execution_message},
    },
    spl_programmatic_signer_core::{message::execution_message, pda::ProgrammaticSigner},
};

fn sample_message(nonce_account: &Address, authorities: &[&Keypair]) -> v1::Message {
    let authority_pubkeys = authorities.iter().map(|kp| kp.pubkey()).collect::<Vec<_>>();
    let programmatic_signer = ProgrammaticSigner::derive_address(&id(), &authority_pubkeys[0]);
    execution_message(
        &id(),
        nonce_account,
        &programmatic_signer,
        Hash::new_from_array([1; 32]),
        &[],
        &authority_pubkeys,
    )
    .unwrap()
}

#[test]
fn rejects_invalid_execution_message() {
    let authority = Keypair::new();

    // Header claims more signers than account keys
    let bad_header = v1::Message::new(
        MessageHeader {
            num_required_signatures: 5,
            num_readonly_signed_accounts: 0,
            num_readonly_unsigned_accounts: 0,
        },
        v1::TransactionConfig::default(),
        Hash::default(),
        vec![authority.pubkey()],
        vec![],
    );
    assert!(matches!(
        sign_execution_message(&bad_header, &[&authority]),
        Err(SignerError::InvalidInput(_))
    ));

    // Non-default transaction config is dropped on the wire by Execute
    let mut with_config = sample_message(&Address::new_unique(), &[&authority]);
    with_config.config.priority_fee = Some(1_000);
    assert!(matches!(
        sign_execution_message(&with_config, &[&authority]),
        Err(SignerError::InvalidInput(_))
    ));

    // Empty instructions lack the ConsumeNonce marker
    let mut no_instructions = sample_message(&Address::new_unique(), &[&authority]);
    no_instructions.instructions.clear();
    assert!(matches!(
        sign_execution_message(&no_instructions, &[&authority]),
        Err(SignerError::InvalidInput(_))
    ));

    // First instruction must be a 2-account ConsumeNonce targeting this program
    let mut wrong_data = sample_message(&Address::new_unique(), &[&authority]);
    wrong_data.instructions[0].data = vec![99];
    assert!(matches!(
        sign_execution_message(&wrong_data, &[&authority]),
        Err(SignerError::InvalidInput(_))
    ));

    let mut wrong_program = sample_message(&Address::new_unique(), &[&authority]);
    wrong_program.instructions[0].program_id_index = 2;
    assert!(matches!(
        sign_execution_message(&wrong_program, &[&authority]),
        Err(SignerError::InvalidInput(_))
    ));
}

#[test]
fn rejects_unknown_or_non_signer_key() {
    let authority = Keypair::new();
    let stranger = Keypair::new();
    let nonce_keypair = Keypair::new();
    let message = sample_message(&nonce_keypair.pubkey(), &[&authority]);

    // Signer completely absent from message account keys
    assert_eq!(
        sign_execution_message(&message, &[&stranger]),
        Err(SignerError::KeypairPubkeyMismatch)
    );

    // Key present in message account keys, but outside the required signer prefix
    assert_eq!(
        sign_execution_message(&message, &[&nonce_keypair]),
        Err(SignerError::KeypairPubkeyMismatch)
    );
}

#[test]
fn rejects_duplicate_signers() {
    let authority = Keypair::new();
    let message = sample_message(&Address::new_unique(), &[&authority]);

    assert!(matches!(
        sign_execution_message(&message, &[&authority, &authority]),
        Err(SignerError::InvalidInput(_))
    ));
}

#[test]
fn signs_multiple_authorities_in_account_index_order() {
    let alice = Keypair::new();
    let bob = Keypair::new();
    let message = sample_message(&Address::new_unique(), &[&alice, &bob]);

    let empty: [&Keypair; 0] = [];
    assert_eq!(sign_execution_message(&message, &empty).unwrap(), vec![]);

    let signatures = sign_execution_message(&message, &[&bob, &alice]).unwrap();
    let message_bytes = message.serialize();

    let mut expected = [&alice, &bob]
        .into_iter()
        .map(|kp| {
            let index = message
                .account_keys
                .iter()
                .position(|key| *key == kp.pubkey())
                .unwrap();
            AuthoritySignature {
                account_index: AccountIndex::try_from(index).unwrap(),
                signature: kp.sign_message(&message_bytes),
            }
        })
        .collect::<Vec<_>>();
    expected.sort_by_key(|sig| sig.account_index);

    assert_eq!(
        signatures
            .iter()
            .map(|sig| sig.account_index)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(signatures, expected);
}

#[test]
fn sign_and_execute_builds_valid_execute_instruction() {
    let authority = Keypair::new();
    let stranger = Keypair::new();
    let message = sample_message(&Address::new_unique(), &[&authority]);

    assert_eq!(
        sign_and_execute(&message, &[&stranger]),
        Err(SignerError::KeypairPubkeyMismatch)
    );

    let ix = sign_and_execute(&message, &[&authority]).unwrap();
    assert_eq!(ix.program_id, id());
    assert_eq!(ix.accounts.len(), message.account_keys.len());
    assert!(ix.accounts.iter().all(|meta| !meta.is_signer));

    let decoded = Instruction::try_from_bytes(&ix.data).unwrap();
    match decoded {
        Instruction::Execute {
            signatures,
            relay_signers,
            header,
            expected_nonce,
            instructions,
        } => {
            assert_eq!(
                signatures,
                vec![AuthoritySignature {
                    account_index: 1,
                    signature: authority.sign_message(&message.serialize()),
                }]
            );
            assert!(relay_signers.is_empty());
            assert_eq!(header, message.header);
            assert_eq!(expected_nonce, message.lifetime_specifier);
            assert_eq!(instructions, message.instructions);
        }
        other => panic!("expected Execute instruction, got {other:?}"),
    }
}

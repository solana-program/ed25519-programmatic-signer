use {
    anyhow::{Context, Result, bail, ensure},
    base64::{Engine, prelude::BASE64_STANDARD},
    solana_instruction::{AccountMeta, Instruction},
    solana_message::{VersionedMessage, v1},
    solana_sanitize::Sanitize,
    spl_ed25519_programmatic_signer_interface::instruction::is_allowed_self_instruction,
    std::collections::BTreeSet,
};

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

/// Read a v1 message for execution. Transaction config fields only apply to top-level
/// transactions, so they are rejected unless `strip_transaction_config` is set, in which case
/// they are cleared.
pub(super) fn read_execution_message(
    input: &str,
    strip_transaction_config: bool,
) -> Result<v1::Message> {
    let mut message = read_message(input, "message")?;
    if let (true, VersionedMessage::V1(message)) = (strip_transaction_config, &mut message) {
        message.config = v1::TransactionConfig::default();
    }
    validate_execution_message(message)
}

/// Validate that `message` is a v1 message allowed inside an execution message (no transaction
/// config fields and no disallowed self-invocations).
pub(super) fn validate_execution_message(message: VersionedMessage) -> Result<v1::Message> {
    let VersionedMessage::V1(message) = message else {
        bail!("the program supports only v1 messages");
    };
    message.sanitize().context("invalid message")?;
    ensure!(
        message.config == v1::TransactionConfig::default(),
        "message must not set transaction config fields, which only apply to top-level \
         transactions. Pass --strip-transaction-config to remove them"
    );
    ensure!(
        !message.instructions.iter().any(|ix| {
            message.account_keys.get(usize::from(ix.program_id_index))
                == Some(&spl_ed25519_programmatic_signer_interface::id())
                && !is_allowed_self_instruction(&ix.data)
        }),
        "message invokes a disallowed or invalid instruction on the programmatic signer program \
         (only nonce initialization, withdrawal, and close are allowed)"
    );
    Ok(message)
}

/// Read an authorization message the signer program accepts.
pub(super) fn read_authorization_message(input: &str) -> Result<v1::Message> {
    let VersionedMessage::V1(message) = read_message(input, "authorization message")? else {
        bail!("the signer program supports only v1 authorization messages");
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

#[cfg(test)]
mod tests {
    use {
        super::*,
        solana_address::Address,
        solana_hash::Hash,
        solana_message::legacy,
        spl_ed25519_programmatic_signer_interface::instruction::AuthoritySignature,
        spl_programmatic_signer_core::instruction::{
            close_nonce, consume_nonce, execute, initialize_nonce, withdraw_nonce,
        },
        test_case::test_case,
    };

    fn compile(payer: &Address, instructions: &[Instruction]) -> v1::Message {
        v1::Message::try_compile_with_config(
            payer,
            instructions,
            Hash::default(),
            v1::TransactionConfig::empty(),
        )
        .unwrap()
    }

    #[test]
    fn strips_transaction_config_only_when_requested() {
        let payer = Address::new_unique();
        let program_id = Address::new_unique();
        let mut message = compile(
            &payer,
            &[Instruction::new_with_bytes(program_id, &[1], vec![])],
        );
        message.config = v1::TransactionConfig::default().with_compute_unit_limit(50_000);
        let encoded = BASE64_STANDARD.encode(message.serialize());

        let err = read_execution_message(&encoded, false).unwrap_err();
        assert!(
            err.to_string()
                .contains("message must not set transaction config fields"),
            "{err}"
        );
        let stripped = read_execution_message(&encoded, true).unwrap();
        assert_eq!(stripped.config, v1::TransactionConfig::default());
    }

    #[test]
    fn rejects_legacy_message() {
        let legacy =
            VersionedMessage::Legacy(legacy::Message::new(&[], Some(&Address::new_unique())));
        let encoded = BASE64_STANDARD.encode(legacy.serialize());
        let err = read_execution_message(&encoded, false).unwrap_err();
        assert!(
            err.to_string()
                .contains("the program supports only v1 messages"),
            "{err}"
        );
    }

    #[test_case(
        |p, n, _| initialize_nonce(&spl_ed25519_programmatic_signer_interface::id(), n, p),
        true;
        "allows initialize nonce"
    )]
    #[test_case(
        |p, n, d| withdraw_nonce(&spl_ed25519_programmatic_signer_interface::id(), p, n, d, 5),
        true;
        "allows withdraw nonce"
    )]
    #[test_case(
        |p, n, d| close_nonce(&spl_ed25519_programmatic_signer_interface::id(), p, n, d),
        true;
        "allows close nonce"
    )]
    #[test_case(
        |p, n, _| consume_nonce(&spl_ed25519_programmatic_signer_interface::id(), p, n),
        false;
        "rejects consume nonce"
    )]
    #[test_case(
        |_, _, _| Instruction::new_with_bytes(
            spl_ed25519_programmatic_signer_interface::id(),
            &[3],
            vec![],
        ),
        false;
        "rejects truncated execute"
    )]
    #[test_case(
        |_, _, _| Instruction::new_with_bytes(
            spl_ed25519_programmatic_signer_interface::id(),
            &[],
            vec![],
        ),
        false;
        "rejects empty self instruction"
    )]
    #[test_case(
        |p, n, _| {
            let inner = compile(
                p,
                &[consume_nonce(
                    &spl_ed25519_programmatic_signer_interface::id(),
                    p,
                    n,
                )],
            );
            execute(
                &spl_ed25519_programmatic_signer_interface::id(),
                Vec::<AuthoritySignature>::new(),
                vec![0],
                &inner,
            )
        },
        false;
        "rejects nested execute"
    )]
    fn filters_self_invocations(
        build_ix: fn(&Address, &Address, &Address) -> Instruction,
        allowed: bool,
    ) {
        let payer = Address::new_unique();
        let nonce = Address::new_unique();
        let destination = Address::new_unique();
        let message = compile(&payer, &[build_ix(&payer, &nonce, &destination)]);
        let encoded = BASE64_STANDARD.encode(message.serialize());
        let result = read_execution_message(&encoded, false);
        assert_eq!(result.is_ok(), allowed, "{result:?}");
        if let Err(err) = result {
            assert!(
                err.to_string().contains(
                    "disallowed or invalid instruction on the programmatic signer program"
                ),
                "{err}"
            );
        }
    }

    #[test]
    fn decompile_preserves_header_roles_duplicates_and_order() {
        let writable_signer = Address::new_unique();
        let readonly_signer = Address::new_unique();
        let writable_unsigned = Address::new_unique();
        let readonly_unsigned = Address::new_unique();
        let program_a = Address::new_unique();
        let program_b = Address::new_unique();

        let ix_a = Instruction::new_with_bytes(
            program_a,
            &[1, 2, 3],
            vec![
                AccountMeta::new(writable_signer, true),
                AccountMeta::new_readonly(readonly_signer, true),
                AccountMeta::new(writable_unsigned, false),
                AccountMeta::new_readonly(readonly_unsigned, false),
                AccountMeta::new(writable_signer, true),
            ],
        );
        let ix_b = Instruction::new_with_bytes(program_b, &[9], vec![]);

        let message = compile(&writable_signer, &[ix_a.clone(), ix_b.clone()]);
        assert_eq!(decompile_instructions(&message), vec![ix_a, ix_b]);
    }
}

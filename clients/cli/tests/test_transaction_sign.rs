use {
    crate::common::{
        execute::build_execution_message_with_relay_signers,
        helpers::{run_psigner, run_psigner_with_input},
    },
    base64::{Engine, prelude::BASE64_STANDARD},
    solana_address::Address,
    solana_cli_config::Config as SolanaConfig,
    solana_hash::Hash,
    solana_instruction::AccountMeta,
    solana_keypair::{Keypair, write_keypair_file},
    solana_message::{VersionedMessage, legacy, v0, v1},
    solana_sha256_hasher::hash,
    solana_signature::Signature,
    solana_signer::Signer,
    solana_system_interface::instruction::transfer,
    spl_programmatic_signer_core::{
        instruction::{Instruction, close_nonce, initialize_nonce, withdraw_nonce},
        pda::ProgrammaticSigner,
        state::Nonce,
    },
    std::{fs, str::FromStr},
    tempfile::TempDir,
    test_case::test_case,
};

pub mod common;

struct SignTestEnv {
    directory: TempDir,
    config: String,
    keypair_file: String,
    authority: Keypair,
    authorities: Vec<String>,
    /// The derived signer of `authority`.
    pda: Address,
    execution_message: v1::Message,
    encoded: String,
    nonce_account: String,
    nonce_hash: String,
    nonce_authority: String,
}

impl SignTestEnv {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let authority = Keypair::new_from_array([1; 32]);
        let keypair_file = directory.path().join("authority.json");
        write_keypair_file(&authority, &keypair_file).unwrap();
        let config = directory
            .path()
            .join("config.yml")
            .to_str()
            .unwrap()
            .to_owned();
        SolanaConfig {
            // Signing must succeed without a working RPC endpoint
            json_rpc_url: "http://127.0.0.1:1".into(),
            keypair_path: keypair_file.to_str().unwrap().into(),
            ..SolanaConfig::default()
        }
        .save(&config)
        .unwrap();
        let pda = ProgrammaticSigner::derive_address(
            &spl_ed25519_programmatic_signer_interface::id(),
            &authority.pubkey(),
        );
        let execution_message = v1::Message::try_compile_with_config(
            &pda,
            &[transfer(&pda, &Address::new_from_array([3; 32]), 1)],
            Hash::new_from_array([99; 32]),
            v1::TransactionConfig::empty(),
        )
        .unwrap();
        Self {
            encoded: BASE64_STANDARD.encode(execution_message.serialize()),
            execution_message,
            keypair_file: keypair_file.to_str().unwrap().to_owned(),
            directory,
            config,
            authorities: vec![authority.pubkey().to_string()],
            authority,
            pda,
            nonce_account: Address::new_from_array([2; 32]).to_string(),
            nonce_hash: Hash::new_from_array([8; 32]).to_string(),
            nonce_authority: pda.to_string(),
        }
    }

    fn add_nonce_authority(&mut self, authority: Address) {
        self.authorities.push(authority.to_string());
        self.nonce_authority = ProgrammaticSigner::derive_address(
            &spl_ed25519_programmatic_signer_interface::id(),
            &authority,
        )
        .to_string();
    }

    fn args<'a>(&'a self, extra: &[&'a str]) -> Vec<&'a str> {
        let mut args = vec![
            "-C",
            &self.config,
            "transaction",
            "sign",
            "--message",
            &self.encoded,
            "--nonce-account",
            &self.nonce_account,
            "--nonce-hash",
            &self.nonce_hash,
            "--nonce-authority",
            &self.nonce_authority,
        ];
        for authority in &self.authorities {
            args.extend(["--authority", authority]);
        }
        args.extend_from_slice(extra);
        args
    }

    fn expected(&self, authorities: &[Address]) -> VersionedMessage {
        self.expected_with_relay_signers(authorities, &[])
    }

    fn expected_with_relay_signers(
        &self,
        authorities: &[Address],
        required_relay_signers: &[Address],
    ) -> VersionedMessage {
        build_execution_message_with_relay_signers(
            &self.nonce_execution_message(),
            &self.nonce_account.parse().unwrap(),
            &self.nonce_authority.parse().unwrap(),
            authorities,
            required_relay_signers,
        )
    }

    /// Pad the execution message's instruction data so its serialization is `size` bytes.
    fn set_execution_message_size(&mut self, size: usize) {
        let current = self.execution_message.serialize().len();
        let data = &mut self.execution_message.instructions[0].data;
        let padding = size.checked_sub(current).unwrap();
        data.resize(data.len().checked_add(padding).unwrap(), 0);
        assert_eq!(self.execution_message.serialize().len(), size);
        self.encoded = BASE64_STANDARD.encode(self.execution_message.serialize());
    }

    /// The size of the relay transaction `transaction submit --sign-only` builds for the
    /// authorization message, with the authority as fee payer and no durable nonce. This is the
    /// smallest relay transaction for it, which `transaction sign` checks fits.
    fn relay_transaction_size(&self) -> usize {
        let authorization_message = self.expected(&self.authority_addresses()).serialize();
        let authority_entry = format!(
            "{}={}",
            self.authority.pubkey(),
            self.authority.sign_message(&authorization_message)
        );
        let blockhash = Hash::new_from_array([7; 32]).to_string();
        let encoded = BASE64_STANDARD.encode(&authorization_message);
        let authority_forwarded = self.execution_message.account_keys
            [..usize::from(self.execution_message.header.num_required_signatures)]
            .contains(&self.authority.pubkey());
        let mut args = vec![
            "-C",
            &self.config,
            "transaction",
            "submit",
            "--authorization-message",
            &encoded,
            "--signer",
            &authority_entry,
            "--fee-payer",
            &self.keypair_file,
            "--blockhash",
            &blockhash,
            "--sign-only",
            "--dump-transaction-message",
            "--quiet",
            "--yes",
            "--output",
            "json",
        ];
        if authority_forwarded {
            args.extend(["--relay-signer", &self.keypair_file]);
        }
        let output = run_psigner(&args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let message_bytes = BASE64_STANDARD
            .decode(value["message"].as_str().unwrap())
            .unwrap();
        let message = wincode::deserialize_exact::<VersionedMessage>(&message_bytes).unwrap();
        let signatures = usize::from(message.header().num_required_signatures);
        message_bytes
            .len()
            .checked_add(signatures.checked_mul(64).unwrap())
            .unwrap()
    }

    /// Pad the execution message so the smallest relay transaction for its authorization message
    /// is `size` bytes. Starts past the 128-byte `short_u16` length threshold so additional
    /// padding grows the relay transaction byte for byte.
    fn set_relay_transaction_size(&mut self, size: usize) {
        if self.execution_message.instructions[0].data.len() < 128 {
            self.execution_message.instructions[0].data.resize(128, 0);
            self.encoded = BASE64_STANDARD.encode(self.execution_message.serialize());
        }
        let padding = size.checked_sub(self.relay_transaction_size()).unwrap();
        let current = self.execution_message.serialize().len();
        self.set_execution_message_size(current.checked_add(padding).unwrap());
    }

    fn authority_addresses(&self) -> Vec<Address> {
        self.authorities
            .iter()
            .map(|authority| authority.parse().unwrap())
            .collect()
    }

    /// The nonce value after `Execute` runs the authorization message, derived independently of
    /// the CLI.
    fn next_nonce(&self) -> String {
        self.next_nonce_with_relay_signers(&[])
    }

    fn next_nonce_with_relay_signers(&self, required_relay_signers: &[Address]) -> String {
        let VersionedMessage::V1(authorization_message) =
            self.expected_with_relay_signers(&self.authority_addresses(), required_relay_signers)
        else {
            panic!("expected a v1 authorization message");
        };
        Nonce {
            nonce: authorization_message.lifetime_specifier,
            ..Nonce::default()
        }
        .derive_execute_nonce(
            &spl_ed25519_programmatic_signer_interface::id(),
            &self.nonce_account.parse().unwrap(),
            &hash(&authorization_message.serialize()),
        )
        .to_string()
    }

    /// The execution message with the expected nonce as its recent blockhash.
    fn nonce_execution_message(&self) -> v1::Message {
        let mut execution_message = self.execution_message.clone();
        execution_message.lifetime_specifier = self.nonce_hash.parse().unwrap();
        execution_message
    }

    /// The display output's nonce values, message hash, and execution message, after the signer
    /// and timestamp lines.
    fn display_footer(&self, execution_message: &VersionedMessage) -> String {
        self.display_footer_with_next_nonce(execution_message, &self.next_nonce())
    }

    fn display_footer_with_next_nonce(
        &self,
        execution_message: &VersionedMessage,
        next_nonce: &str,
    ) -> String {
        let bytes = execution_message.serialize();
        format!(
            "Consumed nonce value: {}\nNext nonce value (after execution): {}\nExecution message \
             hash: {}\n\nExecution message (base64):\n{}\n",
            self.nonce_hash,
            next_nonce,
            VersionedMessage::hash_raw_message(&bytes),
            BASE64_STANDARD.encode(&bytes)
        )
    }

    /// Make the signer fail to load, so tests can check errors are raised before loading it.
    fn break_keypair(&self) {
        fs::write(&self.keypair_file, "not a keypair").unwrap();
    }

    fn reject(&self, expected: &str) {
        let output = run_psigner_with_input(
            &self.args(&["--signer", &self.keypair_file, "--quiet", "--yes"]),
            "",
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
        assert!(output.stdout.is_empty());
        assert!(!stderr.contains("Sign this message for "));
    }

    /// Replace the execution message with one paid for by the authority's derived signer.
    fn set_instructions(&mut self, instructions: &[solana_instruction::Instruction]) {
        self.execution_message = v1::Message::try_compile_with_config(
            &self.pda,
            instructions,
            Hash::new_from_array([99; 32]),
            v1::TransactionConfig::empty(),
        )
        .unwrap();
        self.encoded = BASE64_STANDARD.encode(self.execution_message.serialize());
    }

    /// The signing summary for the unsigned authorization message.
    fn summary(&self) -> String {
        let output = run_psigner(&self.args(&[]));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        stderr
    }
}

/// Check a timestamp is RFC 3339 UTC and recent.
fn check_timestamp(timestamp: &str) {
    assert!(timestamp.ends_with('Z'), "{timestamp}");
    let time: jiff::Timestamp = timestamp.parse().unwrap();
    let age = jiff::Timestamp::now().duration_since(time);
    assert!(!age.is_negative(), "timestamp {timestamp} is in the future");
    assert!(age < jiff::SignedDuration::from_secs(300), "{timestamp}");
}

/// Remove and check the JSON output's timestamp, which differs between runs.
fn take_timestamp(mut value: serde_json::Value) -> serde_json::Value {
    let timestamp = value.as_object_mut().unwrap().remove("timestamp").unwrap();
    check_timestamp(timestamp.as_str().unwrap());
    value
}

/// Remove and check the display output's timestamp line, which differs between runs.
fn strip_display_timestamp(stdout: &[u8]) -> String {
    let stdout = String::from_utf8(stdout.to_vec()).unwrap();
    let (timestamps, rest): (Vec<_>, Vec<_>) = stdout
        .split_inclusive('\n')
        .partition(|line| line.starts_with("Timestamp: "));
    let [timestamp] = timestamps.as_slice() else {
        panic!("expected one timestamp line: {stdout}");
    };
    check_timestamp(timestamp.strip_prefix("Timestamp: ").unwrap().trim_end());
    rest.concat()
}

#[test]
fn approval_display_matches_golden() {
    let env = SignTestEnv::new();
    let output = run_psigner_with_input(&env.args(&["--signer", &env.keypair_file]), "y\n");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim_end(),
        include_str!("goldens/transaction-approval.txt").trim_end()
    );
}

#[test_case("json"; "json")]
#[test_case("json-compact"; "compact")]
fn signs_authorization_message_offline(format: &str) {
    let env = SignTestEnv::new();
    let output =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", format]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected = env.expected(&[env.authority.pubkey()]);
    assert_eq!(
        take_timestamp(value.clone()),
        serde_json::json!({
            "execution_message": BASE64_STANDARD.encode(expected.serialize()),
            "execution_message_hash": VersionedMessage::hash_raw_message(
                &expected.serialize()
            ).to_string(),
            "consumed_nonce": env.nonce_hash,
            "next_nonce": env.next_nonce(),
            "forwarded_signers": [],
            "required_relay_signers": [],
            "signatures": [{
                "address": env.authority.pubkey().to_string(),
                "signature": env.authority.sign_message(&expected.serialize()).to_string(),
            }],
        })
    );
    let bytes = BASE64_STANDARD
        .decode(value["execution_message"].as_str().unwrap())
        .unwrap();
    let message: VersionedMessage = wincode::deserialize_exact(&bytes).unwrap();
    assert_eq!(
        message.recent_blockhash(),
        &env.nonce_hash.parse::<Hash>().unwrap()
    );
    let consume_ix = &message.instructions()[0];
    assert_eq!(
        message.static_account_keys()[usize::from(consume_ix.program_id_index)],
        spl_ed25519_programmatic_signer_interface::id()
    );
    assert_eq!(
        Instruction::<()>::try_from_bytes(&consume_ix.data),
        Ok(Instruction::ConsumeNonce)
    );
    assert_eq!(
        message.static_account_keys()[usize::from(consume_ix.accounts[0])],
        env.nonce_authority.parse::<Address>().unwrap()
    );
    assert_eq!(
        message.static_account_keys()[usize::from(consume_ix.accounts[1])],
        env.nonce_account.parse::<Address>().unwrap()
    );
    assert_eq!(message.instructions().len(), 2);
    assert_eq!(
        message.instructions()[1].data,
        env.execution_message.instructions[0].data
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(&format!("Nonce authority: {}", env.nonce_authority)));
    assert!(stderr.contains("Nothing is submitted."));
}

#[test]
fn multiple_signers_sign_the_same_message_and_duplicates_are_ignored() {
    let mut env = SignTestEnv::new();
    let second = Keypair::new_from_array([4; 32]);
    env.add_nonce_authority(second.pubkey());
    let second_file = env.directory.path().join("second.json");
    write_keypair_file(&second, &second_file).unwrap();
    let first_file = env.directory.path().join("authority.json");
    let output = run_psigner(&env.args(&[
        "--yes",
        "--output",
        "json",
        "--signer",
        first_file.to_str().unwrap(),
        "--signer",
        second_file.to_str().unwrap(),
        "--signer",
        first_file.to_str().unwrap(),
    ]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let entries = value["signatures"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let expected = env.expected(&[env.authority.pubkey(), second.pubkey()]);
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(expected.serialize())
    );
    for (entry, key) in entries.iter().zip([&env.authority, &second]) {
        assert_eq!(entry["address"], key.pubkey().to_string());
        let signature = Signature::from_str(entry["signature"].as_str().unwrap()).unwrap();
        assert!(signature.verify(key.pubkey().as_ref(), &expected.serialize()));
    }
}

#[test]
fn explicit_signer_ignores_default_keypair_and_fee_payer() {
    let env = SignTestEnv::new();
    let mut config = SolanaConfig::load(&env.config).unwrap();
    config.keypair_path = env
        .directory
        .path()
        .join("missing.json")
        .to_str()
        .unwrap()
        .into();
    config.save(&env.config).unwrap();
    let invalid = env.directory.path().join("invalid.json");
    fs::write(&invalid, "not a keypair").unwrap();
    let signer = env.directory.path().join("authority.json");
    run_psigner(&env.args(&[
        "--yes",
        "--output",
        "json",
        "--signer",
        signer.to_str().unwrap(),
        "--fee-payer",
        invalid.to_str().unwrap(),
    ]));
}

#[test]
fn quiet_preserves_json() {
    let env = SignTestEnv::new();
    let normal =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let quiet = run_psigner(&env.args(&[
        "--signer",
        &env.keypair_file,
        "--yes",
        "--quiet",
        "--output",
        "json",
    ]));
    let normal: serde_json::Value = serde_json::from_slice(&normal.stdout).unwrap();
    let quiet_value: serde_json::Value = serde_json::from_slice(&quiet.stdout).unwrap();
    assert_eq!(take_timestamp(normal), take_timestamp(quiet_value));
    assert!(quiet.stderr.is_empty());
}

#[test_case("y\n", true; "accept")]
#[test_case("  YES  \n", true; "trimmed yes")]
#[test_case("n\n", false; "decline")]
#[test_case("", false; "eof")]
fn confirmation_is_required_even_when_quiet(answer: &str, approved: bool) {
    let env = SignTestEnv::new();
    let output = run_psigner_with_input(
        &env.args(&["--signer", &env.keypair_file, "--quiet"]),
        answer,
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with(&format!(
            "Sign this message for {}? [y/N] ",
            env.authority.pubkey()
        )),
        "{stderr}"
    );
    assert_eq!(output.status.success(), approved);
    assert_eq!(output.stdout.is_empty(), !approved);
}

#[test_case("!", "invalid base64 message"; "invalid base64")]
#[test_case("", "invalid serialized message"; "empty")]
#[test_case("AA==", "invalid serialized message"; "truncated")]
fn rejects_invalid_encoding(encoded: &str, error: &str) {
    let mut env = SignTestEnv::new();
    env.encoded = encoded.into();
    env.reject(error);
}

#[test]
fn rejects_trailing_bytes_before_loading_signer() {
    let mut env = SignTestEnv::new();
    let mut bytes = env.execution_message.serialize();
    bytes.push(0);
    env.encoded = BASE64_STANDARD.encode(bytes);
    env.break_keypair();
    env.reject("invalid serialized message");
}

#[test_case(|message| VersionedMessage::Legacy(legacy::Message {
    header: message.header,
    account_keys: message.account_keys.clone(),
    recent_blockhash: message.lifetime_specifier,
    instructions: message.instructions.clone(),
}); "legacy")]
#[test_case(|message| VersionedMessage::V0(v0::Message {
    header: message.header,
    account_keys: message.account_keys.clone(),
    recent_blockhash: message.lifetime_specifier,
    instructions: message.instructions.clone(),
    address_table_lookups: vec![],
}); "v0")]
fn rejects_non_v1_execution_message(convert: fn(&v1::Message) -> VersionedMessage) {
    let mut env = SignTestEnv::new();
    env.encoded = BASE64_STANDARD.encode(convert(&env.execution_message).serialize());
    env.reject("supports only v1 messages");
}

#[test_case(|m| m.instructions[0].program_id_index = u8::MAX, "invalid message"; "bad index")]
#[test_case(|m| m.account_keys[1] = m.account_keys[0], "invalid message"; "duplicate keys")]
#[test_case(|m| { m.header.num_required_signatures = 127; }, "invalid message"; "bad header")]
#[test_case(
    |m| m.config = v1::TransactionConfig::default().with_compute_unit_limit(1),
    "message must not set transaction config fields";
    "transaction config"
)]
#[test_case(
    |m| {
        m.account_keys[usize::from(m.instructions[0].program_id_index)] =
            spl_ed25519_programmatic_signer_interface::id();
        m.instructions[0].data = vec![3];
    },
    "message invokes a disallowed or invalid instruction on the programmatic signer program";
    "execute invocation"
)]
#[test_case(
    |m| {
        m.account_keys[usize::from(m.instructions[0].program_id_index)] =
            spl_ed25519_programmatic_signer_interface::id();
        m.instructions[0].data = wincode::serialize(&Instruction::<()>::ConsumeNonce).unwrap();
    },
    "message invokes a disallowed or invalid instruction on the programmatic signer program";
    "consume nonce invocation"
)]
fn rejects_invalid_execution_message(mutate: fn(&mut v1::Message), error: &str) {
    let mut env = SignTestEnv::new();
    mutate(&mut env.execution_message);
    env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    env.reject(error);
}

/// A sign env, optionally with the authority also signing the execution message directly, so it
/// signs both the authorization message and the relay transaction.
fn size_test_env(authority_forwarded: bool) -> SignTestEnv {
    let mut env = SignTestEnv::new();
    if authority_forwarded {
        let pda = env.execution_message.account_keys[0];
        env.execution_message = v1::Message::try_compile_with_config(
            &pda,
            &[
                transfer(&pda, &Address::new_unique(), 1),
                transfer(&env.authority.pubkey(), &Address::new_unique(), 1),
            ],
            Hash::default(),
            v1::TransactionConfig::empty(),
        )
        .unwrap();
        env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    }
    env
}

#[ignore = "temporarily disabled during single-program CLI migration"]
#[test_case(false; "authority only")]
#[test_case(true; "authority also forwarded")]
fn rejects_relay_transaction_over_transaction_size_before_loading_signer(
    authority_forwarded: bool,
) {
    let mut env = size_test_env(authority_forwarded);
    env.set_relay_transaction_size(v1::MAX_TRANSACTION_SIZE + 1);
    env.break_keypair();
    env.reject(&format!(
        "the smallest relay transaction for this execution message is {} bytes, which exceeds the \
         v1 transaction size limit of {} bytes",
        v1::MAX_TRANSACTION_SIZE + 1,
        v1::MAX_TRANSACTION_SIZE
    ));
}

#[ignore = "temporarily disabled during single-program CLI migration"]
#[test_case(false; "authority only")]
#[test_case(true; "authority also forwarded")]
fn signs_when_relay_transaction_is_at_transaction_size_limit(authority_forwarded: bool) {
    let mut env = size_test_env(authority_forwarded);
    env.set_relay_transaction_size(v1::MAX_TRANSACTION_SIZE);
    assert_eq!(env.relay_transaction_size(), v1::MAX_TRANSACTION_SIZE);
    let output = run_psigner(&env.args(&[
        "--signer",
        &env.keypair_file,
        "--quiet",
        "--yes",
        "--output",
        "json",
    ]));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(env.expected(&env.authority_addresses()).serialize())
    );
}

#[test]
fn strips_execution_message_transaction_config() {
    let mut env = SignTestEnv::new();
    let mut execution_message = env.execution_message.clone();
    execution_message.config = v1::TransactionConfig::default()
        .with_priority_fee(1)
        .with_compute_unit_limit(1);
    env.encoded = BASE64_STANDARD.encode(execution_message.serialize());
    let output = run_psigner(&env.args(&[
        "--strip-transaction-config",
        "--signer",
        &env.keypair_file,
        "--yes",
        "--output",
        "json",
    ]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    // Matches the message built from the execution message without config.
    let expected = env.expected(&[env.authority.pubkey()]);
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(expected.serialize())
    );
    assert_eq!(value["next_nonce"], env.next_nonce());
}

#[test]
fn rejects_too_many_authorization_accounts() {
    let mut env = SignTestEnv::new();
    // The execution message sits at the v1 account limit, and the authorization message adds the
    // nonce and programmatic signer accounts on top.
    let pda = env.execution_message.account_keys[0];
    let mut instruction = transfer(&pda, &Address::new_from_array([3; 32]), 1);
    // The system program takes the last account key.
    while instruction.accounts.len() < usize::from(v1::MAX_ADDRESSES) - 1 {
        instruction
            .accounts
            .push(AccountMeta::new_readonly(Address::new_unique(), false));
    }
    env.execution_message = v1::Message::try_compile_with_config(
        &pda,
        &[instruction],
        Hash::default(),
        v1::TransactionConfig::empty(),
    )
    .unwrap();
    assert_eq!(
        env.execution_message.account_keys.len(),
        usize::from(v1::MAX_ADDRESSES)
    );
    env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    env.reject("too many addresses (max 64)");
}

#[test]
fn public_only_signer_cannot_emit_placeholder_signature() {
    let env = SignTestEnv::new();
    let output = run_psigner_with_input(
        &env.args(&["--yes", "--signer", &env.authority.pubkey().to_string()]),
        "",
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("missing signature for supplied pubkey")
    );
}

#[test_case("account"; "nonce account")]
#[test_case("hash"; "nonce hash")]
#[test_case("authority"; "nonce authority outside execution message")]
fn signatures_bind_all_supplied_nonce_details(field: &str) {
    let mut env = SignTestEnv::new();
    let original = env.expected(&[env.authority.pubkey()]);
    match field {
        "account" => env.nonce_account = Address::new_from_array([5; 32]).to_string(),
        "hash" => env.nonce_hash = Hash::new_from_array([6; 32]).to_string(),
        "authority" => env.nonce_authority = env.authority.pubkey().to_string(),
        _ => unreachable!(),
    }
    let output =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let signature =
        Signature::from_str(value["signatures"][0]["signature"].as_str().unwrap()).unwrap();
    let expected = env.expected(&[env.authority.pubkey()]);
    assert!(signature.verify(env.authority.pubkey().as_ref(), &expected.serialize()));
    assert!(!signature.verify(env.authority.pubkey().as_ref(), &original.serialize()));
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(expected.serialize())
    );
    assert_eq!(value["next_nonce"], env.next_nonce());
}

#[test]
fn next_nonce_commits_to_execution_message() {
    let mut env = SignTestEnv::new();
    let original = env.next_nonce();
    let pda = env.pda;
    env.execution_message = v1::Message::try_compile_with_config(
        &pda,
        &[transfer(&pda, &Address::new_from_array([3; 32]), 2)],
        Hash::new_from_array([99; 32]),
        v1::TransactionConfig::empty(),
    )
    .unwrap();
    env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    let output =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["next_nonce"], env.next_nonce());
    assert_ne!(value["next_nonce"], original);
}

#[test]
fn independent_signers_produce_identical_messages() {
    let mut env = SignTestEnv::new();
    let bob = Keypair::new_from_array([4; 32]);
    let bob_file = env.directory.path().join("bob.json");
    write_keypair_file(&bob, &bob_file).unwrap();
    env.add_nonce_authority(bob.pubkey());
    let alice_output =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let alice: serde_json::Value = serde_json::from_slice(&alice_output.stdout).unwrap();

    // Bob uses a different order, repeats an authority, and signs with only his own key.
    env.authorities.reverse();
    env.authorities.push(bob.pubkey().to_string());
    let bob_output = run_psigner(&env.args(&[
        "--yes",
        "--output",
        "json",
        "--signer",
        bob_file.to_str().unwrap(),
    ]));
    let bob_value: serde_json::Value = serde_json::from_slice(&bob_output.stdout).unwrap();
    assert_eq!(alice["signatures"].as_array().unwrap().len(), 1);
    assert_eq!(bob_value["signatures"].as_array().unwrap().len(), 1);
    assert_eq!(alice["execution_message"], bob_value["execution_message"]);
    let bytes = BASE64_STANDARD
        .decode(alice["execution_message"].as_str().unwrap())
        .unwrap();
    let message: VersionedMessage = wincode::deserialize_exact(&bytes).unwrap();
    // 2 derived PDAs + 2 cold authorities.
    assert_eq!(message.header().num_required_signatures, 4);
    for (entry, key) in [
        (&alice["signatures"][0], &env.authority),
        (&bob_value["signatures"][0], &bob),
    ] {
        assert_eq!(entry["address"], key.pubkey().to_string());
        let signature = Signature::from_str(entry["signature"].as_str().unwrap()).unwrap();
        assert!(signature.verify(key.pubkey().as_ref(), &bytes));
    }
}

#[test]
fn rejects_signer_outside_explicit_authorities() {
    let mut env = SignTestEnv::new();
    let second = Keypair::new_from_array([4; 32]).pubkey();
    let second_pda = ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &second,
    );
    env.execution_message = v1::Message::try_compile_with_config(
        &second_pda,
        &[transfer(&second_pda, &Address::new_from_array([3; 32]), 1)],
        Hash::default(),
        v1::TransactionConfig::empty(),
    )
    .unwrap();
    env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    env.authorities.clear();
    env.add_nonce_authority(second);
    env.reject("is not in the supplied --authority list");
}

#[test]
fn requires_explicit_authorities() {
    let mut env = SignTestEnv::new();
    env.authorities.clear();
    env.reject("--authority");
}

#[test]
fn rejects_too_many_authorities_before_loading_wallet() {
    let mut env = SignTestEnv::new();
    // Each authority uses two signer slots (itself and its derived PDA).
    env.authorities = (0..usize::from(v1::MAX_SIGNATURES) / 2 + 1)
        .map(|_| Address::new_unique().to_string())
        .collect();
    env.break_keypair();
    env.reject("too many required signers");
}

#[test_case("y\n", true; "accept all")]
#[test_case("n\n", false; "decline all")]
#[test_case("", false; "eof declines all")]
fn multiple_signers_share_one_confirmation(answer: &str, approved: bool) {
    let mut env = SignTestEnv::new();
    let second = Keypair::new_from_array([4; 32]);
    env.add_nonce_authority(second.pubkey());
    let second_file = env.directory.path().join("second.json");
    write_keypair_file(&second, &second_file).unwrap();
    let first_file = env.directory.path().join("authority.json");
    let output = run_psigner_with_input(
        &env.args(&[
            "--quiet",
            "--output",
            "json",
            "--signer",
            first_file.to_str().unwrap(),
            "--signer",
            second_file.to_str().unwrap(),
        ]),
        answer,
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with(&format!(
            "Sign this message for {}, {}? [y/N] ",
            env.authority.pubkey(),
            second.pubkey()
        )),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("Sign this message for ").count(),
        1,
        "{stderr}"
    );
    assert_eq!(output.status.success(), approved, "{stderr}");
    if approved {
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let entries = value["signatures"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        let expected = env.expected(&[env.authority.pubkey(), second.pubkey()]);
        for (entry, key) in entries.iter().zip([&env.authority, &second]) {
            assert_eq!(entry["address"], key.pubkey().to_string());
            let signature = Signature::from_str(entry["signature"].as_str().unwrap()).unwrap();
            assert!(signature.verify(key.pubkey().as_ref(), &expected.serialize()));
        }
    } else {
        assert!(output.stdout.is_empty());
        assert!(stderr.contains("signing cancelled"));
    }
}

#[test_case(false; "one signer")]
#[test_case(true; "multiple signers")]
fn default_display_shows_pairs_and_one_authorization_message(multiple: bool) {
    let mut env = SignTestEnv::new();
    let second = Keypair::new_from_array([4; 32]);
    let second_file = env.directory.path().join("second.json");
    write_keypair_file(&second, &second_file).unwrap();
    let first_file = env.directory.path().join("authority.json");
    let mut extra = vec!["--yes", "--signer", first_file.to_str().unwrap()];
    if multiple {
        env.add_nonce_authority(second.pubkey());
    }
    let mut keys = vec![&env.authority];
    if multiple {
        extra.extend(["--signer", second_file.to_str().unwrap()]);
        keys.push(&second);
    }
    let message = env.expected(&keys.iter().map(|key| key.pubkey()).collect::<Vec<_>>());
    let expected_pairs = keys
        .iter()
        .map(|key| {
            format!(
                "Address: {}\nSignature: {}\n\n",
                key.pubkey(),
                key.sign_message(&message.serialize())
            )
        })
        .collect::<String>();
    let output = run_psigner(&env.args(&extra));
    let stdout = strip_display_timestamp(&output.stdout);
    assert_eq!(
        stdout,
        format!("{expected_pairs}{}", env.display_footer(&message))
    );
    extra.extend(["--quiet", "--output", "display"]);
    let quiet = run_psigner(&env.args(&extra));
    assert_eq!(strip_display_timestamp(&quiet.stdout), stdout);
    assert!(quiet.stderr.is_empty());
}

#[test]
fn nonce_only_approval_includes_ordinary_execution_signers() {
    let mut env = SignTestEnv::new();
    let execution_signer = Keypair::new_from_array([7; 32]).pubkey();
    env.execution_message = v1::Message::try_compile_with_config(
        &execution_signer,
        &[transfer(&execution_signer, &Address::new_unique(), 1)],
        Hash::default(),
        v1::TransactionConfig::empty(),
    )
    .unwrap();
    env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    let output =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["signatures"].as_array().unwrap().len(), 1);
    let summary = String::from_utf8(output.stderr).unwrap();
    assert!(summary.contains(&format!(
        "Forwarded signers (sign at submission):\n  {execution_signer}"
    )));
    let expected = env.expected(&[env.authority.pubkey()]);
    // 1 derived PDA + 1 cold authority + 1 forwarded ordinary execution signer.
    assert_eq!(expected.header().num_required_signatures, 3);
    assert_eq!(
        value["forwarded_signers"],
        serde_json::json!([execution_signer.to_string()])
    );
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(expected.serialize())
    );

    let display = run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--quiet"]));
    assert_eq!(
        strip_display_timestamp(&display.stdout),
        format!(
            "Address: {}\nSignature: {}\n\nForwarded signers (sign at submission):\n  \
             {execution_signer}\n\n{}",
            env.authority.pubkey(),
            env.authority.sign_message(&expected.serialize()),
            env.display_footer(&expected)
        )
    );
}

#[test_case(false; "unused PDA")]
#[test_case(true; "non signer PDA")]
fn rejects_authority_without_signer_role(pda_is_account: bool) {
    let mut env = SignTestEnv::new();
    env.nonce_authority = Address::new_unique().to_string();
    let recipient = if pda_is_account {
        env.pda
    } else {
        Address::new_unique()
    };
    // The raw authority being an execution message signer does not qualify its derived PDA.
    env.execution_message = v1::Message::try_compile_with_config(
        &env.authority.pubkey(),
        &[transfer(&env.authority.pubkey(), &recipient, 1)],
        Hash::default(),
        v1::TransactionConfig::empty(),
    )
    .unwrap();
    env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    env.break_keypair();
    env.reject("is neither the nonce authority nor a signer on the message");
}

#[test]
fn rejects_unused_authority_even_when_only_valid_authority_signs_locally() {
    let mut env = SignTestEnv::new();
    env.authorities
        .push(Keypair::new_from_array([4; 32]).pubkey().to_string());
    env.reject("is neither the nonce authority nor a signer on the message");
}

#[test_case(false; "nonce authority outside execution message")]
#[test_case(true; "nonce authority also an execution message signer")]
fn includes_ordinary_nonce_authority_once(also_execution_signer: bool) {
    let mut env = SignTestEnv::new();
    let nonce_authority = Keypair::new_from_array([7; 32]).pubkey();
    env.nonce_authority = nonce_authority.to_string();
    if also_execution_signer {
        let pda = env.execution_message.account_keys[0];
        env.execution_message = v1::Message::try_compile_with_config(
            &pda,
            &[
                transfer(&pda, &Address::new_unique(), 1),
                transfer(&nonce_authority, &Address::new_unique(), 1),
            ],
            Hash::default(),
            v1::TransactionConfig::empty(),
        )
        .unwrap();
        env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    }
    let output =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["signatures"].as_array().unwrap().len(), 1);
    let expected = env.expected(&[env.authority.pubkey()]);
    // 1 derived PDA + 1 cold authority + 1 forwarded ordinary nonce authority.
    assert_eq!(expected.header().num_required_signatures, 3);
    assert_eq!(
        value["forwarded_signers"],
        serde_json::json!([nonce_authority.to_string()])
    );
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(expected.serialize())
    );
    let signature =
        Signature::from_str(value["signatures"][0]["signature"].as_str().unwrap()).unwrap();
    assert!(signature.verify(env.authority.pubkey().as_ref(), &expected.serialize()));
}

#[test_case(false; "authority is an execution message signer")]
#[test_case(true; "authority is the nonce authority")]
fn authority_used_directly_is_also_forwarded(is_nonce_authority: bool) {
    let mut env = SignTestEnv::new();
    let authority = env.authority.pubkey();
    let pda = env.execution_message.account_keys[0];
    if is_nonce_authority {
        env.nonce_authority = authority.to_string();
    } else {
        env.execution_message = v1::Message::try_compile_with_config(
            &pda,
            &[
                transfer(&pda, &Address::new_unique(), 1),
                transfer(&authority, &Address::new_unique(), 1),
            ],
            Hash::default(),
            v1::TransactionConfig::empty(),
        )
        .unwrap();
        env.encoded = BASE64_STANDARD.encode(env.execution_message.serialize());
    }
    let output =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["signatures"].as_array().unwrap().len(), 1);
    let summary = String::from_utf8(output.stderr).unwrap();
    assert!(summary.contains(&format!("  {authority} (derived signer: {pda})")));
    assert!(summary.contains(&format!(
        "Forwarded signers (sign at submission):\n  {authority}"
    )));
    let expected = env.expected(&[authority]);
    // 1 derived PDA + 1 dual-role authority.
    assert_eq!(expected.header().num_required_signatures, 2);
    assert_eq!(value["signatures"][0]["address"], authority.to_string());
    assert_eq!(
        value["forwarded_signers"],
        serde_json::json!([authority.to_string()])
    );
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(expected.serialize())
    );
}

#[test]
fn required_relay_signer_gets_a_slot_without_being_forwarded() {
    let env = SignTestEnv::new();
    let required_relay_signer = Keypair::new_from_array([7; 32]).pubkey();
    let address = required_relay_signer.to_string();
    // Repeats are ignored.
    let args = env.args(&[
        "--required-relay-signer",
        &address,
        "--required-relay-signer",
        &address,
        "--signer",
        &env.keypair_file,
        "--yes",
    ]);
    let expected =
        env.expected_with_relay_signers(&[env.authority.pubkey()], &[required_relay_signer]);
    // 1 derived PDA + 1 cold authority + 1 required relay signer.
    assert_eq!(expected.header().num_required_signatures, 3);

    let json_args = [args.as_slice(), &["--output", "json"]].concat();
    let output = run_psigner(&json_args);
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["forwarded_signers"], serde_json::json!([]));
    assert_eq!(
        value["required_relay_signers"],
        serde_json::json!([address])
    );
    assert_eq!(
        value["execution_message"],
        BASE64_STANDARD.encode(expected.serialize())
    );
    let summary = String::from_utf8(output.stderr).unwrap();
    assert!(summary.contains(&format!(
        "Required relay signers (sign at submission):\n  {required_relay_signer}"
    )));

    let display = run_psigner(&[args.as_slice(), &["--quiet"]].concat());
    let expected_next_nonce = env.next_nonce_with_relay_signers(&[required_relay_signer]);
    assert_eq!(
        strip_display_timestamp(&display.stdout),
        format!(
            "Address: {}\nSignature: {}\n\nRequired relay signers (sign at submission):\n  \
             {required_relay_signer}\n\n{}",
            env.authority.pubkey(),
            env.authority.sign_message(&expected.serialize()),
            env.display_footer_with_next_nonce(&expected, &expected_next_nonce)
        )
    );
}

/// A required relay signer's slot must only prove its approval.
#[test_case("authority"; "authority")]
#[test_case("nonce authority"; "nonce authority")]
#[test_case("execution signer"; "execution signer")]
#[test_case("execution non-signer"; "execution non-signer")]
#[test_case("nonce account"; "nonce account")]
#[test_case("program id"; "program id")]
#[test_case("derived nonce authority"; "derived signer is the nonce authority")]
#[test_case("derived execution signer"; "derived signer is an execution signer")]
fn rejects_required_relay_signer_with_another_role(role: &str) {
    let mut env = SignTestEnv::new();
    let mut derived_target = None;
    let required_relay_signer = match role {
        "authority" => env.authority.pubkey(),
        "nonce authority" => {
            let nonce_authority = Address::new_unique();
            env.nonce_authority = nonce_authority.to_string();
            nonce_authority
        }
        "execution signer" => {
            env.nonce_authority = Address::new_unique().to_string();
            env.execution_message.account_keys[0]
        }
        "execution non-signer" => env.execution_message.account_keys[1],
        "nonce account" => env.nonce_account.parse().unwrap(),
        "program id" => spl_ed25519_programmatic_signer_interface::id(),
        "derived execution signer" => {
            let required_relay_signer = Address::new_unique();
            let pda = ProgrammaticSigner::derive_address(
                &spl_ed25519_programmatic_signer_interface::id(),
                &required_relay_signer,
            );
            env.nonce_authority = Address::new_unique().to_string();
            env.set_instructions(&[
                transfer(&env.pda, &Address::new_unique(), 1),
                transfer(&pda, &Address::new_unique(), 1),
            ]);
            derived_target = Some(pda.to_string());
            required_relay_signer
        }
        _ => {
            let required_relay_signer = Address::new_unique();
            let pda = ProgrammaticSigner::derive_address(
                &spl_ed25519_programmatic_signer_interface::id(),
                &required_relay_signer,
            );
            env.nonce_authority = pda.to_string();
            derived_target = Some(pda.to_string());
            required_relay_signer
        }
    };
    let expected = match role {
        "authority" => {
            format!("{required_relay_signer} is both an --authority and a --required-relay-signer")
        }
        "derived nonce authority" | "derived execution signer" => format!(
            "Required relay signer {required_relay_signer}'s derived signer {} is the nonce \
             authority or a signer on the message",
            derived_target.unwrap()
        ),
        "execution non-signer" | "nonce account" | "program id" => format!(
            "Required relay signer {required_relay_signer} is already referenced by the execution \
             message"
        ),
        _ => format!(
            "Required relay signer {required_relay_signer} is the nonce authority or a signer on \
             the message"
        ),
    };
    let address = required_relay_signer.to_string();
    env.break_keypair();
    let output = run_psigner_with_input(
        &env.args(&[
            "--required-relay-signer",
            &address,
            "--signer",
            &env.keypair_file,
            "--quiet",
            "--yes",
        ]),
        "",
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains(&expected), "{stderr}");
}

#[test]
fn rejects_too_many_signers_with_required_relay_signer_before_loading_wallet() {
    let mut env = SignTestEnv::new();
    // Each authority occupies two signer slots (itself and its derived PDA), so half of
    // MAX_SIGNATURES fills all 12 slots before the required relay signer pushes it to 13.
    while env.authorities.len() < usize::from(v1::MAX_SIGNATURES) / 2 {
        env.authorities.push(Address::new_unique().to_string());
    }
    let address = Address::new_unique().to_string();
    env.break_keypair();
    let output = run_psigner_with_input(
        &env.args(&[
            "--required-relay-signer",
            &address,
            "--signer",
            &env.keypair_file,
            "--quiet",
            "--yes",
        ]),
        "",
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("too many required signers"), "{stderr}");
}

#[test]
fn rejects_too_many_combined_signers_before_loading_wallet() {
    let mut env = SignTestEnv::new();
    // Authorities and their derived PDAs fill all v1 signer slots, and the forwarded nonce
    // authority pushes the execution message over the limit.
    while env.authorities.len() < usize::from(v1::MAX_SIGNATURES) / 2 {
        env.authorities.push(Address::new_unique().to_string());
    }
    env.nonce_authority = Address::new_unique().to_string();
    env.break_keypair();
    env.reject("too many required signers");
}

#[test_case("json"; "json")]
#[test_case("json-compact"; "compact")]
fn no_signer_returns_unsigned_authorization_message(format: &str) {
    // The configured keypair is a valid authority, but is not used by default.
    let env = SignTestEnv::new();
    let output = run_psigner_with_input(&env.args(&["--output", format]), "");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected = env.expected(&[env.authority.pubkey()]);
    assert_eq!(
        take_timestamp(value.clone()),
        serde_json::json!({
            "execution_message": BASE64_STANDARD.encode(expected.serialize()),
            "execution_message_hash": VersionedMessage::hash_raw_message(
                &expected.serialize()
            ).to_string(),
            "consumed_nonce": env.nonce_hash,
            "next_nonce": env.next_nonce(),
            "forwarded_signers": [],
            "required_relay_signers": [],
            "signatures": [],
        })
    );
    assert!(stderr.contains(&format!("Nonce authority: {}", env.nonce_authority)));
    assert!(
        stderr.contains("Nothing is signed or submitted."),
        "{stderr}"
    );
    assert!(!stderr.contains("Sign this message for "), "{stderr}");
}

#[test]
fn unsigned_message_matches_signed_message() {
    let env = SignTestEnv::new();
    let signed =
        run_psigner(&env.args(&["--signer", &env.keypair_file, "--yes", "--output", "json"]));
    let signed: serde_json::Value = serde_json::from_slice(&signed.stdout).unwrap();
    let unsigned = run_psigner(&env.args(&["--output", "json"]));
    let unsigned: serde_json::Value = serde_json::from_slice(&unsigned.stdout).unwrap();
    assert_eq!(signed["execution_message"], unsigned["execution_message"]);
    assert_eq!(signed["next_nonce"], unsigned["next_nonce"]);
    // An external signer signs the decoded message bytes, matching the CLI's signature.
    let bytes = BASE64_STANDARD
        .decode(unsigned["execution_message"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        signed["signatures"][0]["signature"],
        env.authority.sign_message(&bytes).to_string()
    );
}

#[test]
fn unsigned_display_shows_authorization_message() {
    let mut env = SignTestEnv::new();
    let nonce_authority = Keypair::new_from_array([7; 32]).pubkey();
    env.nonce_authority = nonce_authority.to_string();
    let expected = env.expected(&[env.authority.pubkey()]);
    let output = run_psigner(&env.args(&["--quiet"]));
    assert_eq!(
        strip_display_timestamp(&output.stdout),
        format!(
            "Forwarded signers (sign at submission):\n  {nonce_authority}\n\n{}",
            env.display_footer(&expected)
        )
    );
    assert!(output.stderr.is_empty());
}

/// The execution message JSON from a signing summary.
fn execution_message_json(summary: &str) -> serde_json::Value {
    let (_, rest) = summary.split_once("\nv1 message:\n").unwrap();
    let (json, _) = rest.split_once("\n\n").unwrap();
    serde_json::from_str(json).unwrap()
}

#[test_case(
    |pda, nonce, _| initialize_nonce(&spl_ed25519_programmatic_signer_interface::id(), nonce, pda),
    "initializeNonce",
    |pda, nonce, _| serde_json::json!({
        "nonceAccount": nonce.to_string(),
        "authority": pda.to_string(),
        "slotHashesSysvar": solana_sdk_ids::sysvar::slot_hashes::id().to_string(),
    }); "initialize")]
#[test_case(
    |pda, nonce, destination| withdraw_nonce(
        &spl_ed25519_programmatic_signer_interface::id(),
        pda,
        nonce,
        destination,
        5,
    ),
    "withdrawNonce",
    |pda, nonce, destination| serde_json::json!({
        "authority": pda.to_string(),
        "nonceAccount": nonce.to_string(),
        "destination": destination.to_string(),
        "lamports": 5,
    }); "withdraw")]
#[test_case(
    |pda, nonce, destination| close_nonce(
        &spl_ed25519_programmatic_signer_interface::id(),
        pda,
        nonce,
        destination,
    ),
    "closeNonce",
    |pda, nonce, destination| serde_json::json!({
        "authority": pda.to_string(),
        "nonceAccount": nonce.to_string(),
        "destination": destination.to_string(),
    }); "close")]
fn summary_decodes_nonce_instructions(
    instruction: fn(&Address, &Address, &Address) -> solana_instruction::Instruction,
    instruction_type: &str,
    info: fn(&Address, &Address, &Address) -> serde_json::Value,
) {
    let mut env = SignTestEnv::new();
    let pda = env.pda;
    let nonce_account = Address::new_from_array([4; 32]);
    let destination = Address::new_from_array([5; 32]);
    env.set_instructions(&[instruction(&pda, &nonce_account, &destination)]);
    let summary = env.summary();
    let program_id = spl_ed25519_programmatic_signer_interface::id().to_string();
    assert_eq!(
        execution_message_json(&summary)["instructions"],
        serde_json::json!([
            {
                "program": "spl-ed25519-programmatic-signer",
                "programId": program_id,
                "parsed": {
                    "type": "consumeNonce",
                    "info": {
                        "nonceAccount": env.nonce_account,
                        "authority": env.nonce_authority,
                    },
                },
                "stackHeight": 1,
            },
            {
                "program": "spl-ed25519-programmatic-signer",
                "programId": program_id,
                "parsed": {
                    "type": instruction_type,
                    "info": info(&pda, &nonce_account, &destination),
                },
                "stackHeight": 1,
            },
        ])
    );
    assert!(!summary.contains("=== Review required ==="), "{summary}");
}

#[test]
fn summary_flags_undecoded_instructions_and_their_signers() {
    let mut env = SignTestEnv::new();
    let pda = env.pda;
    env.set_instructions(&[
        transfer(&pda, &Address::new_from_array([3; 32]), 1),
        withdraw_nonce(
            &spl_ed25519_programmatic_signer_interface::id(),
            &pda,
            &Address::new_from_array([4; 32]),
            &Address::new_from_array([5; 32]),
            5,
        ),
        // Repeats the PDA, which is listed once, alongside a co-signer and a non-signer.
        solana_instruction::Instruction::new_with_bytes(
            Address::new_from_array([7; 32]),
            &[1, 2, 3],
            vec![
                AccountMeta::new(pda, true),
                AccountMeta::new_readonly(Address::new_from_array([6; 32]), true),
                AccountMeta::new(Address::new_from_array([9; 32]), false),
                AccountMeta::new(pda, true),
            ],
        ),
        solana_instruction::Instruction::new_with_bytes(
            Address::new_from_array([8; 32]),
            &[4],
            vec![],
        ),
    ]);
    assert_eq!(
        env.summary().trim_end(),
        include_str!("goldens/transaction-approval-review-required.txt").trim_end()
    );
}

#[test]
fn summary_excludes_message_only_authority_from_cpi_signers() {
    let mut env = SignTestEnv::new();
    let pda = env.pda;
    let authority = env.authority.pubkey();
    env.set_instructions(&[
        transfer(&pda, &Address::new_from_array([3; 32]), 1),
        solana_instruction::Instruction::new_with_bytes(
            Address::new_from_array([7; 32]),
            &[1, 2, 3],
            vec![AccountMeta::new_readonly(authority, false)],
        ),
    ]);
    let summary = env.summary();
    assert!(summary.contains("=== Review required ==="), "{summary}");
    assert!(
        summary.contains(&format!(
            "Instruction 2: program {}\n  Data: 3 bytes (see instructions[2] in the execution \
             message above)\n  No signers",
            Address::new_from_array([7; 32])
        )),
        "{summary}"
    );
}

#[test]
fn rejects_off_curve_authority() {
    let mut env = SignTestEnv::new();
    let off_curve = env.pda;
    let chained = ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &off_curve,
    );
    env.set_instructions(&[transfer(&chained, &Address::new_from_array([3; 32]), 1)]);
    env.nonce_authority = chained.to_string();
    env.authorities = vec![off_curve.to_string()];
    env.break_keypair();
    env.reject(&format!(
        "Authority {off_curve} is off-curve and cannot produce Ed25519 signatures"
    ));
}

#[test]
fn rejects_off_curve_required_relay_signer() {
    let env = SignTestEnv::new();
    let off_curve = ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &Address::new_from_array([42; 32]),
    );
    let address = off_curve.to_string();
    env.break_keypair();
    let output = run_psigner_with_input(
        &env.args(&[
            "--required-relay-signer",
            &address,
            "--signer",
            &env.keypair_file,
            "--quiet",
            "--yes",
        ]),
        "",
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "Required relay signer {off_curve} is off-curve and cannot produce Ed25519 signatures"
        )),
        "{stderr}"
    );
}

#[test_case(false; "message signer")]
#[test_case(true; "nonce authority")]
fn rejects_off_curve_forwarded_signer(as_nonce_authority: bool) {
    let mut env = SignTestEnv::new();
    let unlisted_authority = Keypair::new_from_array([9; 32]).pubkey();
    let unlisted_pda = ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &unlisted_authority,
    );
    if as_nonce_authority {
        env.nonce_authority = unlisted_pda.to_string();
    } else {
        let pda = env.pda;
        env.set_instructions(&[
            transfer(&pda, &Address::new_from_array([3; 32]), 1),
            transfer(&unlisted_pda, &Address::new_from_array([4; 32]), 1),
        ]);
    }
    env.break_keypair();
    env.reject(&format!(
        "Forwarded signer {unlisted_pda} is off-curve and cannot produce Ed25519 signatures. If \
         it is a programmatic signer PDA, pass its authority with --authority"
    ));
}

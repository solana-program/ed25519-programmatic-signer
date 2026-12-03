use {
    crate::{
        common::helpers::{TestEnv, run_psigner, run_psigner_with_input},
        test_transaction_submit::{assert_fee, fund, landed_transaction},
    },
    base64::{Engine, prelude::BASE64_STANDARD},
    solana_address::Address,
    solana_keypair::{Keypair, write_keypair_file},
    solana_message::VersionedMessage,
    solana_signer::Signer,
    solana_system_interface::instruction::create_account,
    solana_transaction::Transaction,
    spl_programmatic_signer_cli::{
        NonceCreateOutput, NonceShowOutput, NonceWithdrawExecutionOutput, NonceWithdrawOutput,
    },
    spl_programmatic_signer_core::{instruction::Instruction, state::Nonce},
    std::str::FromStr,
    tempfile::NamedTempFile,
};

/// Amount withdrawn by partial withdrawals, in SOL and lamports.
const PARTIAL_SOL: &str = "0.001";
const PARTIAL_LAMPORTS: u64 = 1_000_000;

/// Create a nonce account and fund it beyond its rent-exempt minimum, so partial withdrawals
/// leave it rent-exempt.
async fn create_funded_nonce(
    env: &TestEnv,
    authority_arg: &str,
    authority: &str,
) -> NonceCreateOutput {
    let create = run_psigner(&[
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "nonce",
        "create",
        authority_arg,
        authority,
    ]);
    let create: NonceCreateOutput = serde_json::from_slice(&create.stdout).unwrap();
    fund(env, &[Address::from_str(&create.nonce_account).unwrap()]).await;
    create
}

fn show_nonce(env: &TestEnv, nonce_account: &str) -> NonceShowOutput {
    let show = run_psigner(&[
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "nonce",
        "show",
        nonce_account,
    ]);
    serde_json::from_slice(&show.stdout).unwrap()
}

fn withdraw_args<'a>(
    env: &'a TestEnv,
    nonce_account: &'a str,
    destination: &'a str,
    amount: &'a str,
    extra: &[&'a str],
) -> Vec<&'a str> {
    let mut args = vec![
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "nonce",
        "withdraw",
        nonce_account,
        destination,
        amount,
    ];
    args.extend(extra);
    args
}

fn withdraw(
    env: &TestEnv,
    nonce_account: &str,
    destination: &str,
    amount: &str,
    nonce_authority: Option<&str>,
) -> NonceWithdrawOutput {
    let mut extra = vec![];
    if let Some(nonce_authority) = nonce_authority {
        extra.extend(["--nonce-authority", nonce_authority]);
    }
    let output = run_psigner(&withdraw_args(
        env,
        nonce_account,
        destination,
        amount,
        &extra,
    ));
    let output: NonceWithdrawOutput = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.nonce_account, nonce_account);
    assert_eq!(output.destination, destination);
    assert!(!output.signature.is_empty());
    output
}

async fn balance(env: &TestEnv, address: &str) -> u64 {
    env.rpc
        .get_balance(&Address::from_str(address).unwrap())
        .await
        .unwrap()
}

async fn assert_closed(env: &TestEnv, nonce_account: &str) {
    let account = env
        .rpc
        .get_account_with_commitment(
            &Address::from_str(nonce_account).unwrap(),
            env.rpc.commitment(),
        )
        .await
        .unwrap()
        .value;
    assert!(account.is_none(), "{nonce_account} was not closed");
}

/// Withdraw part of the balance and then the rest, checking the nonce after each. A plain key
/// authority leaves the nonce unchanged, while a PDA authority's execution message advances it.
async fn withdraw_partial_then_all(
    env: &TestEnv,
    create: &NonceCreateOutput,
    nonce_authority: Option<&str>,
    advances: bool,
) {
    let destination = Keypair::new().pubkey().to_string();
    let initial_balance = balance(env, &create.nonce_account).await;

    let partial = withdraw(
        env,
        &create.nonce_account,
        &destination,
        PARTIAL_SOL,
        nonce_authority,
    );
    assert_eq!(partial.lamports, PARTIAL_LAMPORTS);
    let nonce = partial.nonce.unwrap();
    assert_eq!(nonce != create.nonce, advances);
    let show = show_nonce(env, &create.nonce_account);
    assert_eq!(show.nonce, nonce);
    assert_eq!(
        show.lamports,
        initial_balance.checked_sub(PARTIAL_LAMPORTS).unwrap()
    );
    assert_eq!(balance(env, &destination).await, PARTIAL_LAMPORTS);

    let all = withdraw(
        env,
        &create.nonce_account,
        &destination,
        "ALL",
        nonce_authority,
    );
    assert_eq!(
        all.lamports,
        initial_balance.checked_sub(PARTIAL_LAMPORTS).unwrap()
    );
    assert_eq!(all.nonce, None);
    assert_closed(env, &create.nonce_account).await;
    assert_eq!(balance(env, &destination).await, initial_balance);
}

pub async fn withdraws_with_plain_key_authority(env: &TestEnv) {
    // The configured keypair is both the nonce authority and the fee payer.
    let create = create_funded_nonce(env, "--nonce-authority", &env.payer_address).await;
    withdraw_partial_then_all(env, &create, None, false).await;

    // A separate nonce authority signs alongside the fee payer.
    let authority = Keypair::new();
    let authority_file = NamedTempFile::new().unwrap();
    write_keypair_file(&authority, &authority_file).unwrap();
    let create =
        create_funded_nonce(env, "--nonce-authority", &authority.pubkey().to_string()).await;
    withdraw_partial_then_all(
        env,
        &create,
        Some(authority_file.path().to_str().unwrap()),
        false,
    )
    .await;
}

pub async fn withdraws_with_cold_authority(env: &TestEnv) {
    // The configured keypair is both the cold authority and the fee payer.
    let create = create_funded_nonce(env, "--cold-authority", &env.payer_address).await;
    withdraw_partial_then_all(env, &create, None, true).await;

    // An unfunded cold authority signs only the execution message.
    let cold_authority = Keypair::new();
    let cold_authority_file = NamedTempFile::new().unwrap();
    write_keypair_file(&cold_authority, &cold_authority_file).unwrap();
    let create = create_funded_nonce(
        env,
        "--cold-authority",
        &cold_authority.pubkey().to_string(),
    )
    .await;
    withdraw_partial_then_all(
        env,
        &create,
        Some(cold_authority_file.path().to_str().unwrap()),
        true,
    )
    .await;
}

fn decode_payload_instruction(unsigned: &NonceWithdrawExecutionOutput) -> Instruction<()> {
    let bytes = BASE64_STANDARD.decode(&unsigned.execution_message).unwrap();
    let VersionedMessage::V1(message) = wincode::deserialize::<VersionedMessage>(&bytes).unwrap()
    else {
        panic!("expected v1 execution message");
    };
    assert_eq!(message.instructions.len(), 2);
    Instruction::<()>::try_from_bytes(&message.instructions[1].data).unwrap()
}

pub async fn prints_execution_message_for_external_cold_authority(env: &TestEnv) {
    let cold_authority = Keypair::new().pubkey().to_string();
    let create = create_funded_nonce(env, "--cold-authority", &cold_authority).await;
    let destination = Keypair::new().pubkey().to_string();
    let initial_balance = balance(env, &create.nonce_account).await;
    let exact_sol = sol(initial_balance);

    let dump = |amount| {
        let dump = run_psigner(&withdraw_args(
            env,
            &create.nonce_account,
            &destination,
            amount,
            &["--nonce-authority", &cold_authority],
        ));
        (
            serde_json::from_slice::<NonceWithdrawExecutionOutput>(&dump.stdout).unwrap(),
            String::from_utf8(dump.stderr).unwrap(),
        )
    };

    let (partial, partial_stderr) = dump(PARTIAL_SOL);
    assert_eq!(partial, dump(PARTIAL_SOL).0);
    assert!(!partial_stderr.contains("Warning:"), "{partial_stderr}");
    assert_eq!(
        decode_payload_instruction(&partial),
        Instruction::WithdrawNonce {
            lamports: PARTIAL_LAMPORTS,
        }
    );
    assert_eq!(partial.nonce_account, create.nonce_account);
    assert_eq!(partial.current_nonce, create.nonce);
    assert_eq!(partial.destination, destination);
    assert_eq!(partial.lamports, PARTIAL_LAMPORTS);
    assert_eq!(partial.signer, cold_authority);
    assert!(partial.next_nonce.is_some());

    // Exact numeric balance emits WithdrawNonce, reports next_nonce in case dust arrives, and
    // warns that it will close the account unless more lamports arrive first.
    let (exact, exact_stderr) = dump(&exact_sol);
    assert_eq!(
        decode_payload_instruction(&exact),
        Instruction::WithdrawNonce {
            lamports: initial_balance,
        }
    );
    assert!(exact.next_nonce.is_some());
    assert!(
        exact_stderr.contains("Warning: withdrawing ")
            && exact_stderr.contains("will close it unless more lamports arrive before execution"),
        "{exact_stderr}"
    );

    let (all, all_stderr) = dump("ALL");
    assert_eq!(decode_payload_instruction(&all), Instruction::CloseNonce);
    assert_eq!(all.lamports, initial_balance);
    assert_eq!(all.next_nonce, None);
    assert!(!all_stderr.contains("Warning:"), "{all_stderr}");

    // Printing the messages signs and submits nothing.
    assert_eq!(balance(env, &create.nonce_account).await, initial_balance);
}

pub async fn withdraws_with_external_cold_authority(env: &TestEnv) {
    let cold_authority = Keypair::new();
    let cold_authority_address = cold_authority.pubkey().to_string();
    let create = create_funded_nonce(env, "--cold-authority", &cold_authority_address).await;
    let destination = Keypair::new().pubkey().to_string();
    let initial_balance = balance(env, &create.nonce_account).await;

    let dump = |amount| {
        let dump = run_psigner(&withdraw_args(
            env,
            &create.nonce_account,
            &destination,
            amount,
            &["--nonce-authority", &cold_authority_address],
        ));
        serde_json::from_slice::<NonceWithdrawExecutionOutput>(&dump.stdout).unwrap()
    };
    // The external signer, e.g. an HSM, signs the decoded message bytes as-is, and the
    // signature goes through the usual submit flow.
    let submit = |unsigned: &NonceWithdrawExecutionOutput| {
        let signature = cold_authority
            .sign_message(&BASE64_STANDARD.decode(&unsigned.execution_message).unwrap());
        run_psigner(&[
            "-C",
            &env.config_file_path,
            "--output",
            "json-compact",
            "transaction",
            "submit",
            "--execution-message",
            &unsigned.execution_message,
            "--signature",
            &format!("{cold_authority_address}={signature}"),
        ]);
    };

    let partial = dump(PARTIAL_SOL);
    // The execution message depends only on the arguments and the current nonce.
    assert_eq!(partial, dump(PARTIAL_SOL));
    assert_eq!(
        decode_payload_instruction(&partial),
        Instruction::WithdrawNonce {
            lamports: PARTIAL_LAMPORTS,
        }
    );
    assert_eq!(partial.nonce_account, create.nonce_account);
    assert_eq!(partial.current_nonce, create.nonce);
    assert_eq!(partial.destination, destination);
    assert_eq!(partial.lamports, PARTIAL_LAMPORTS);
    assert_eq!(partial.signer, cold_authority_address);
    // Printing the message signs and submits nothing.
    assert_eq!(balance(env, &create.nonce_account).await, initial_balance);
    submit(&partial);
    assert_eq!(
        Some(show_nonce(env, &create.nonce_account).nonce),
        partial.next_nonce
    );
    assert_eq!(balance(env, &destination).await, PARTIAL_LAMPORTS);

    let all = dump("ALL");
    assert_eq!(decode_payload_instruction(&all), Instruction::CloseNonce);
    assert_eq!(all.current_nonce, partial.next_nonce.unwrap());
    assert_eq!(
        all.lamports,
        initial_balance.checked_sub(PARTIAL_LAMPORTS).unwrap()
    );
    assert_eq!(all.next_nonce, None);
    // Extra lamports sent after signing are still swept by `CloseNonce`.
    let nonce_pubkey = Address::from_str(&create.nonce_account).unwrap();
    fund(env, &[nonce_pubkey]).await;
    let dusted_balance = balance(env, &create.nonce_account).await;
    submit(&all);
    assert_closed(env, &create.nonce_account).await;
    assert_eq!(
        balance(env, &destination).await,
        PARTIAL_LAMPORTS.checked_add(dusted_balance).unwrap()
    );
}

/// An exact numeric amount equal to the current balance still emits `WithdrawNonce` rather than
/// `CloseNonce`, so extra lamports sent after signing stay in the nonce account instead of being
/// swept.
pub async fn exact_numeric_withdraw_stays_capped_when_dusted(env: &TestEnv) {
    let cold_authority = Keypair::new();
    let cold_authority_address = cold_authority.pubkey().to_string();
    let create = create_funded_nonce(env, "--cold-authority", &cold_authority_address).await;
    let destination = Keypair::new().pubkey().to_string();
    let initial_balance = balance(env, &create.nonce_account).await;
    let exact_sol = sol(initial_balance);

    let dump = run_psigner(&withdraw_args(
        env,
        &create.nonce_account,
        &destination,
        &exact_sol,
        &["--nonce-authority", &cold_authority_address],
    ));
    let unsigned: NonceWithdrawExecutionOutput = serde_json::from_slice(&dump.stdout).unwrap();
    assert!(unsigned.next_nonce.is_some());
    assert_eq!(
        decode_payload_instruction(&unsigned),
        Instruction::WithdrawNonce {
            lamports: initial_balance,
        }
    );
    let message_bytes = BASE64_STANDARD.decode(&unsigned.execution_message).unwrap();

    // Dust the nonce account after signing with enough SOL to keep it rent-exempt.
    let nonce_pubkey = Address::from_str(&create.nonce_account).unwrap();
    fund(env, &[nonce_pubkey]).await;
    let balance_after_dust = balance(env, &create.nonce_account).await;
    let dust_added = balance_after_dust.checked_sub(initial_balance).unwrap();

    let signature = cold_authority.sign_message(&message_bytes);
    run_psigner(&[
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "transaction",
        "submit",
        "--execution-message",
        &unsigned.execution_message,
        "--signature",
        &format!("{cold_authority_address}={signature}"),
    ]);
    assert_eq!(balance(env, &destination).await, initial_balance);
    assert_eq!(balance(env, &create.nonce_account).await, dust_added);
    assert_eq!(
        Some(show_nonce(env, &create.nonce_account).nonce),
        unsigned.next_nonce
    );
}

pub async fn rejects_invalid_withdrawals(env: &TestEnv) {
    let plain_authority = Keypair::new().pubkey().to_string();
    let create = create_funded_nonce(env, "--nonce-authority", &env.payer_address).await;
    let plain = create_funded_nonce(env, "--nonce-authority", &plain_authority).await;
    let unrelated = create_funded_nonce(env, "--nonce-authority", &plain_authority).await;
    let destination = Keypair::new().pubkey().to_string();
    let initial_balance = balance(env, &create.nonce_account).await;
    let too_much = sol(initial_balance.checked_add(1).unwrap());
    let below_rent = sol(initial_balance.checked_sub(1).unwrap());

    for (nonce_account, destination, amount, extra, expected) in [
        (
            &plain.nonce_account,
            &destination,
            PARTIAL_SOL,
            vec!["--nonce-authority", plain_authority.as_str()],
            format!(
                "nonce authority {plain_authority} signs the relay transaction directly, so it \
                 must be passed as a signer"
            ),
        ),
        (
            &unrelated.nonce_account,
            &destination,
            PARTIAL_SOL,
            vec![],
            format!(
                "nonce account {} has authority {plain_authority}, but the nonce authority given \
                 is {}",
                unrelated.nonce_account, env.payer_address
            ),
        ),
        (
            &create.nonce_account,
            &create.nonce_account,
            PARTIAL_SOL,
            vec![],
            format!(
                "destination must differ from nonce account {}",
                create.nonce_account
            ),
        ),
        (
            &create.nonce_account,
            &destination,
            &too_much,
            vec![],
            format!("nonce account {} has", create.nonce_account),
        ),
        (
            &create.nonce_account,
            &destination,
            &below_rent,
            vec![],
            "below its rent-exempt minimum".to_string(),
        ),
        (
            &create.nonce_account,
            &destination,
            "0",
            vec![],
            "withdrawal amount must be greater than zero".to_string(),
        ),
        (
            &create.nonce_account,
            &destination,
            "all",
            vec![],
            "expected a SOL amount or ALL".to_string(),
        ),
    ] {
        let output = run_psigner_with_input(
            &withdraw_args(env, nonce_account, destination, amount, &extra),
            "",
        );
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(&expected), "{stderr}");
    }
    // Nothing was withdrawn.
    assert_eq!(
        show_nonce(env, &create.nonce_account).lamports,
        initial_balance
    );
}

/// Create an account owned by the programmatic signer program with `space` bytes of zeroed data,
/// in a separate transaction from any `InitializeNonce`, and return its keypair and keypair file.
async fn create_uninitialized_nonce(env: &TestEnv, space: usize) -> (Keypair, NamedTempFile) {
    let nonce_account = Keypair::new();
    let lamports = env
        .rpc
        .get_minimum_balance_for_rent_exemption(space)
        .await
        .unwrap();
    let transaction = Transaction::new_signed_with_payer(
        &[create_account(
            &env.payer.pubkey(),
            &nonce_account.pubkey(),
            lamports,
            space as u64,
            &spl_ed25519_programmatic_signer_interface::id(),
        )],
        Some(&env.payer.pubkey()),
        &[&env.payer, &nonce_account],
        env.rpc.get_latest_blockhash().await.unwrap(),
    );
    env.rpc
        .send_and_confirm_transaction(&transaction)
        .await
        .unwrap();
    // Fund it beyond the rent-exempt minimum, so a partial withdrawal is possible.
    fund(env, &[nonce_account.pubkey()]).await;
    let nonce_account_file = NamedTempFile::new().unwrap();
    write_keypair_file(&nonce_account, &nonce_account_file).unwrap();
    (nonce_account, nonce_account_file)
}

pub async fn recovers_uninitialized_nonce_account(env: &TestEnv) {
    for space in [Nonce::LEN, Nonce::LEN.checked_add(1).unwrap(), 0] {
        let (nonce_account, nonce_account_file) = create_uninitialized_nonce(env, space).await;
        let nonce_address = nonce_account.pubkey().to_string();
        let nonce_account_path = nonce_account_file.path().to_str().unwrap();
        let destination = Keypair::new().pubkey().to_string();
        let initial_balance = balance(env, &nonce_address).await;

        let exact_sol = sol(initial_balance);

        for (amount, extra, expected) in [
            (
                "ALL",
                vec![],
                "so only its own keypair can withdraw from it".to_string(),
            ),
            (
                "ALL",
                vec!["--nonce-authority", nonce_address.as_str()],
                format!("nonce authority {nonce_address} signs the relay transaction directly"),
            ),
            (
                PARTIAL_SOL,
                vec!["--nonce-authority", nonce_account_path],
                "so it can only be closed. Withdraw ALL".to_string(),
            ),
            (
                exact_sol.as_str(),
                vec!["--nonce-authority", nonce_account_path],
                "so it can only be closed. Withdraw ALL".to_string(),
            ),
        ] {
            let output = run_psigner_with_input(
                &withdraw_args(env, &nonce_address, &destination, amount, &extra),
                "",
            );
            assert!(!output.status.success());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(&expected), "{stderr}");
        }
        assert_eq!(balance(env, &nonce_address).await, initial_balance);

        let all = withdraw(
            env,
            &nonce_address,
            &destination,
            "ALL",
            Some(nonce_account_path),
        );
        assert_eq!(all.lamports, initial_balance);
        assert_eq!(all.nonce, None);
        assert_closed(env, &nonce_address).await;
        assert_eq!(balance(env, &destination).await, initial_balance);
    }
}

/// Format lamports as an exact SOL amount.
fn sol(lamports: u64) -> String {
    format!(
        "{}.{:09}",
        lamports / 1_000_000_000,
        lamports % 1_000_000_000
    )
}

/// The compute budget options apply to the transaction `nonce withdraw` sends: a priority fee
/// alone is paid as given, and the limits are still simulated.
pub async fn withdraws_with_compute_budget_flags(env: &TestEnv) {
    let create = create_funded_nonce(env, "--nonce-authority", &env.payer_address).await;
    let destination = Keypair::new().pubkey().to_string();
    let output = run_psigner(&withdraw_args(
        env,
        &create.nonce_account,
        &destination,
        PARTIAL_SOL,
        &["--with-priority-fee", "600"],
    ));
    let output: NonceWithdrawOutput = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(balance(env, &destination).await, PARTIAL_LAMPORTS);
    let landed = landed_transaction(env, &output.signature.parse().unwrap()).await;
    let limit = landed.message.config.compute_unit_limit.unwrap();
    assert!(
        landed.units <= u64::from(limit) && limit < 1_400_000,
        "{} of {limit}",
        landed.units
    );
    assert_fee(&landed, 600);
}

/// An authority given as an address only prints the execution message, so `nonce withdraw`
/// rejects the compute budget options. `transaction submit` sends the relay transaction instead.
pub async fn rejects_withdraw_compute_budget_flags_for_address_authority(env: &TestEnv) {
    let destination = Keypair::new().pubkey().to_string();
    let cold_authority = Keypair::new().pubkey().to_string();
    let create = create_funded_nonce(env, "--cold-authority", &cold_authority).await;
    let output = run_psigner_with_input(
        &withdraw_args(
            env,
            &create.nonce_account,
            &destination,
            PARTIAL_SOL,
            &[
                "--nonce-authority",
                &cold_authority,
                "--with-compute-unit-limit",
                "300000",
            ],
        ),
        "",
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains(
            "--with-compute-unit-limit, --with-loaded-accounts-data-size-limit and \
             --with-priority-fee have no effect here: an authority given as an address only \
             prints the execution message"
        ),
        "{stderr}"
    );
}

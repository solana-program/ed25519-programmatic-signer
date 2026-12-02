use {
    crate::{
        common::helpers::{TestEnv, run_psigner},
        test_transaction_submit::{assert_fee, landed_transaction},
    },
    solana_keypair::{Keypair, write_keypair_file},
    solana_signer::Signer,
    spl_programmatic_signer_cli::{NonceCreateOutput, NonceShowOutput},
    tempfile::NamedTempFile,
};

pub async fn creates_and_shows_nonce_account(env: &TestEnv) {
    let nonce_keypair = Keypair::new();
    let nonce_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&nonce_keypair, &nonce_keypair_file).unwrap();
    let nonce_account = nonce_keypair.pubkey().to_string();

    let create = run_psigner(&[
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "nonce",
        "create",
        "--nonce-authority",
        &env.payer_address,
        "--nonce-keypair",
        nonce_keypair_file.path().to_str().unwrap(),
    ]);
    let create: NonceCreateOutput = serde_json::from_slice(&create.stdout).unwrap();
    assert_eq!(create.nonce_account, nonce_account);
    assert_eq!(create.authority, env.payer_address);
    assert_eq!(create.lamports, env.nonce_rent_lamports);
    assert!(create.lamports > 0);
    assert!(!create.signature.is_empty());

    let show = run_psigner(&[
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "nonce",
        "show",
        &nonce_account,
    ]);
    let show: NonceShowOutput = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(show.nonce_account, create.nonce_account);
    assert_eq!(show.authority, create.authority);
    assert_eq!(show.nonce, create.nonce);
    assert_eq!(show.lamports, create.lamports);
    assert_eq!(
        show.owner,
        spl_ed25519_programmatic_signer_interface::id().to_string()
    );
}

pub async fn creates_nonce_account_with_generated_keypair(env: &TestEnv) {
    let authority = Keypair::new().pubkey();
    let programmatic_signer = spl_programmatic_signer_core::pda::ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &authority,
    );
    for (authority_arg, expected_authority) in [
        ("--nonce-authority", authority),
        ("--cold-authority", programmatic_signer),
    ] {
        let create = run_psigner(&[
            "-C",
            &env.config_file_path,
            "--output",
            "json-compact",
            "nonce",
            "create",
            authority_arg,
            &authority.to_string(),
        ]);
        let create: NonceCreateOutput = serde_json::from_slice(&create.stdout).unwrap();
        assert_ne!(create.nonce_account, env.payer_address);
        assert_eq!(create.authority, expected_authority.to_string());
        assert_eq!(create.lamports, env.nonce_rent_lamports);
        assert!(create.lamports > 0);
        assert!(!create.signature.is_empty());

        let show = run_psigner(&[
            "-C",
            &env.config_file_path,
            "--output",
            "json-compact",
            "nonce",
            "show",
            &create.nonce_account,
        ]);
        let show: NonceShowOutput = serde_json::from_slice(&show.stdout).unwrap();
        assert_eq!(show.nonce_account, create.nonce_account);
        assert_eq!(show.authority, create.authority);
        assert_eq!(show.nonce, create.nonce);
        assert_eq!(show.lamports, create.lamports);
        assert_eq!(
            show.owner,
            spl_ed25519_programmatic_signer_interface::id().to_string()
        );
    }
}

pub async fn creates_nonce_account_with_cold_authority(env: &TestEnv) {
    let cold_authority = Keypair::new().pubkey();
    let nonce_keypair = Keypair::new();
    let nonce_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&nonce_keypair, &nonce_keypair_file).unwrap();

    let create = run_psigner(&[
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "nonce",
        "create",
        "--cold-authority",
        &cold_authority.to_string(),
        "--nonce-keypair",
        nonce_keypair_file.path().to_str().unwrap(),
    ]);
    let create: NonceCreateOutput = serde_json::from_slice(&create.stdout).unwrap();

    let programmatic_signer = spl_programmatic_signer_core::pda::ProgrammaticSigner::derive_address(
        &spl_ed25519_programmatic_signer_interface::id(),
        &cold_authority,
    );
    assert_eq!(create.nonce_account, nonce_keypair.pubkey().to_string());
    assert_eq!(create.authority, programmatic_signer.to_string());
    assert_eq!(create.lamports, env.nonce_rent_lamports);
    assert!(create.lamports > 0);

    // Passing a PDA as --cold-authority is rejected so rent cannot be stranded under PDA(PDA).
    let off_curve = crate::common::helpers::run_psigner_with_input(
        &[
            "-C",
            &env.config_file_path,
            "nonce",
            "create",
            "--cold-authority",
            &programmatic_signer.to_string(),
        ],
        "",
    );
    assert!(!off_curve.status.success());
    let stderr = String::from_utf8_lossy(&off_curve.stderr);
    assert!(stderr.contains("is not an on-curve address"), "{stderr}");
}

/// `nonce create` sends a v1 transaction like the other commands, with its limits sized from a
/// simulation and the priority fee paid as given.
pub async fn creates_nonce_account_with_compute_budget_flags(env: &TestEnv) {
    let create = run_psigner(&[
        "-C",
        &env.config_file_path,
        "--output",
        "json-compact",
        "nonce",
        "create",
        "--nonce-authority",
        &env.payer_address,
        "--with-priority-fee",
        "600",
    ]);
    let create: NonceCreateOutput = serde_json::from_slice(&create.stdout).unwrap();
    assert_eq!(create.lamports, env.nonce_rent_lamports);
    let landed = landed_transaction(env, &create.signature.parse().unwrap()).await;
    let config = &landed.message.config;
    let unit_limit = config.compute_unit_limit.unwrap();
    assert!(
        landed.units <= u64::from(unit_limit) && unit_limit < 1_400_000,
        "{} of {unit_limit}",
        landed.units
    );
    let size = config.loaded_accounts_data_size_limit.unwrap();
    assert!(size < 64 * 1024 * 1024, "{size}");
    assert_fee(&landed, 600);
}

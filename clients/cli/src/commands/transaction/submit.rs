use {
    super::{
        decode::read_execution_message,
        simulate::{SimulateOptions, simulate},
        summary::{SummarySigners, confirm_signing, render_signing_summary},
        v1_transaction::{
            ComputeBudget, ensure_transaction_size, relay_message, return_signers_data,
            signer_index, try_partial_sign, unsigned_transaction, with_simulated_limits,
        },
    },
    crate::{cli::keypair_source_parser, client::Client, output::OutputFormat},
    anyhow::{Context, Result, bail, ensure},
    clap::Args,
    serde::Serialize,
    solana_address::Address,
    solana_clap_v3_utils::input_parsers::signer::{SignerSource, SignerSourceKind},
    solana_cli_output::{CliSignOnlyData, display::writeln_name_value},
    solana_hash::Hash,
    solana_message::{VersionedMessage, v1},
    solana_signature::Signature,
    solana_signer::Signer,
    spl_ed25519_programmatic_signer_interface::instruction::{
        AccountIndex, AuthoritySignature, is_allowed_self_instruction,
    },
    spl_programmatic_signer_core::{instruction::Instruction, pda::ProgrammaticSigner},
    std::{
        collections::{BTreeMap, BTreeSet},
        fmt,
        str::FromStr,
    },
};

#[derive(Debug, Args)]
pub(super) struct SubmitCommand {
    /// Base64-encoded v1 execution message returned by `transaction sign`.
    #[clap(long)]
    execution_message: String,

    /// Authority address and signature returned by `transaction sign`, or made externally over
    /// the execution message. Repeat for each PDA authority. A required relay signer may also
    /// approve this way instead of signing the relay transaction.
    #[clap(long = "signature", value_name = "ADDRESS=SIGNATURE")]
    signatures: Vec<String>,

    /// Signer source for a forwarded signer or a required relay signer: a keypair file, usb://
    /// URL, prompt:// URL, or the ASK keyword (or an address with --sign-only, --dry-run, or a
    /// matching --relay-signature). Repeat for each signer. Each signs the relay transaction
    /// after a signing summary. A local fee payer or durable nonce authority that is also a
    /// forwarded or required relay signer must also be passed here (by signer or address). Pass a
    /// PDA authority that also signs payload instructions here (as a signer or address) so its
    /// signature is forwarded. With --sign-only, other forwarded signers that are not passed are
    /// reported as absent.
    #[clap(long, value_parser = keypair_source_parser())]
    relay_signer: Vec<SignerSource>,

    /// Relay transaction signer address and signature returned by `transaction submit
    /// --sign-only`, used in place of a local signer. Repeat for each signer that signed
    /// separately. Requires --blockhash, so this run builds the same relay transaction as the
    /// --sign-only runs.
    #[clap(long, value_name = "ADDRESS=SIGNATURE", requires = "blockhash")]
    relay_signature: Vec<String>,

    /// System Program nonce account to use as the relay transaction's durable nonce, in place of
    /// a recent blockhash. The relay transaction advances it first. This is separate from the
    /// nonce account protecting the execution message.
    #[clap(long, value_name = "ADDRESS")]
    durable_nonce: Option<Address>,

    /// Durable nonce authority signer source: a keypair file, usb:// URL, prompt:// URL, or the
    /// ASK keyword. With --sign-only or a matching --relay-signature, also accepts an address,
    /// whose signature is collected separately. Defaults to the fee payer.
    #[clap(
        long,
        requires = "durable-nonce",
        value_parser = keypair_source_parser()
    )]
    durable_nonce_authority: Option<SignerSource>,

    /// Blockhash for the relay transaction. Defaults to the latest blockhash.
    /// With --durable-nonce, pass the nonce stored in the durable nonce account instead. It
    /// defaults to that nonce, and must match it when submitting.
    #[clap(long, value_name = "HASH")]
    blockhash: Option<Hash>,

    #[clap(flatten)]
    compute_budget: ComputeBudget,

    /// Sign the relay transaction without submitting it, and print its message hash and the
    /// signatures of local signers along with any absent signers. Makes no RPC calls. Each run
    /// must use the same arguments, apart from which signers are local. Requires --blockhash.
    /// This run cannot simulate the relay transaction, so it requests the maximum limits, unless
    /// they are fixed with --with-compute-unit-limit or --with-loaded-accounts-data-size-limit.
    /// The run that submits it with --relay-signature keeps these limits, so the signatures stay
    /// valid.
    #[clap(long, requires = "blockhash")]
    sign_only: bool,

    /// With --sign-only, also print the base64-encoded relay transaction message, to inspect it or
    /// find how separate runs differ when their relay message hashes do not match.
    #[clap(long, requires = "sign-only")]
    dump_transaction_message: bool,

    /// Simulate the relay transaction without signing or submitting it, and print its compute
    /// units, fee and balance changes. Use it to check the relay transaction before collecting
    /// relay signatures. Authority signatures are still required, since the program checks them,
    /// but signatures on the relay transaction are not verified, so relay signers may be omitted
    /// and the fee payer and durable nonce authority may be given as an address. Without
    /// --durable-nonce, simulates against the latest blockhash. Simulates the relay transaction
    /// this command would send, so without --relay-signature its limits are sized from a
    /// simulation first.
    #[clap(long, conflicts_with = "sign-only")]
    dry_run: bool,

    /// With --dry-run, also print the full simulation result to stderr, including logs, inner
    /// instructions and the post-simulation state of every writable account.
    #[clap(long, requires = "dry-run")]
    verbose: bool,

    /// Hide the signing summary shown when the execution message has forwarded signers, or
    /// required relay signers that sign the relay transaction.
    /// Confirmation prompts and errors are still shown.
    #[clap(long)]
    quiet: bool,

    /// Skip the confirmation prompt for non-interactive signers (e.g. file keypairs).
    /// Hardware wallets still require approval on the device.
    #[clap(long)]
    yes: bool,
}

pub(super) async fn run(
    command: SubmitCommand,
    client: &Client,
    output: OutputFormat,
) -> Result<String> {
    let execution_message = read_execution_message(&command.execution_message)?;
    let budget = command.compute_budget;
    let execute = ExecuteAccounts::try_new(&execution_message)?;
    let required_signers = &execution_message.account_keys
        [..usize::from(execution_message.header.num_required_signatures)];
    let authority_signatures = verify_authority_signatures(
        &command.signatures,
        &execution_message,
        required_signers,
        &execute,
    )?;
    let relay_signatures = command
        .relay_signature
        .iter()
        .map(|entry| parse_signature_entry(entry, "relay signature"))
        .collect::<Result<BTreeMap<_, _>>>()?;

    // The fee payer, durable nonce authority, and relay signers may be given as an address with
    // --sign-only, --dry-run, or a matching --relay-signature, loading as null signers.
    let allow_null_signer = |source: &SignerSource| {
        command.sign_only
            || command.dry_run
            || matches!(&source.kind, SignerSourceKind::Pubkey(address)
                if relay_signatures.contains_key(address))
    };
    let mut local_signers = Vec::new();
    let fee_payer_source = client.fee_payer_source()?;
    let fee_payer_address = load_relay_signer(
        &mut local_signers,
        client,
        &fee_payer_source,
        "fee payer",
        allow_null_signer(&fee_payer_source),
    )?;
    let durable_nonce = match command.durable_nonce {
        Some(address) => {
            let authority = match &command.durable_nonce_authority {
                Some(source) => load_relay_signer(
                    &mut local_signers,
                    client,
                    source,
                    "durable nonce authority",
                    allow_null_signer(source),
                )?,
                None => fee_payer_address,
            };
            Some((address, authority))
        }
        None => None,
    };
    let mut relay_signer_args = BTreeSet::new();
    for source in &command.relay_signer {
        // An address naming the fee payer or durable nonce authority reuses its loaded signer.
        let allow_null = allow_null_signer(source)
            || matches!(&source.kind, SignerSourceKind::Pubkey(address)
                if local_signers.iter().any(|(existing, _)| existing == address));
        let signer = client.load_signer(source, "relay signer", allow_null)?;
        let address = signer.try_pubkey()?;
        // Only forwarded and required relay signers sign the relay transaction.
        ensure!(
            required_signers.contains(&address)
                && execute.relay_role(&address) != RelayRole::NoRelay,
            "{address} is not a forwarded or required relay signer on the execution message{}",
            if execute.is_pda_authority(&address) {
                ", PDA authorities sign with `transaction sign`"
            } else if execute.is_promoted_pda(&address) {
                ", programmatic signers (PDAs) are promoted by their authority's signature"
            } else {
                ""
            }
        );
        ensure!(
            !(execute.relay_role(&address) == RelayRole::RequiredRelay
                && authority_signatures.contains_key(&address)),
            "{address} already approved the execution message via --signature. Omit --relay-signer"
        );
        relay_signer_args.insert(address);
        if !matches!(source.kind, SignerSourceKind::Pubkey(_)) {
            add_relay_signer(&mut local_signers, address, signer);
        }
    }
    for (address, _) in &local_signers {
        ensure!(
            !relay_signatures.contains_key(address),
            "{address} has both a local signer and a --relay-signature"
        );
    }

    let has_local_signer =
        |address: &Address| local_signers.iter().any(|(signer, _)| signer == address);
    let is_fee_payer_or_durable_nonce_authority = |address: &Address| {
        address == &fee_payer_address
            || durable_nonce.is_some_and(|(_, authority)| address == &authority)
    };
    for address in relay_signatures.keys() {
        ensure!(
            is_fee_payer_or_durable_nonce_authority(address)
                || !(execute.relay_role(address) == RelayRole::RequiredRelay
                    && authority_signatures.contains_key(address)),
            "{address} already approved the execution message via --signature. Omit \
             --relay-signature"
        );
    }
    let is_forwarded = |address: &Address| match execute.relay_role(address) {
        RelayRole::Forwarded => true,
        // A fee payer's --relay-signature is always present, so it does not opt in.
        RelayRole::ForwardedIfPassed => {
            relay_signer_args.contains(address)
                || (relay_signatures.contains_key(address)
                    && !is_fee_payer_or_durable_nonce_authority(address))
        }
        RelayRole::RequiredRelay | RelayRole::NoRelay => false,
    };

    // Signers passed by address are checked by the run that has their signature.
    let relay_signature_ok = |address: &Address| {
        relay_signer_args.contains(address)
            || relay_signatures.contains_key(address)
            || command.sign_only
            || command.dry_run
    };
    for address in required_signers {
        // A local fee payer or durable nonce authority signs as a relay signer only when passed
        // to --relay-signer (except in --dry-run).
        let needs_explicit_relay_signer =
            !command.dry_run && has_local_signer(address) && !relay_signer_args.contains(address);
        ensure!(
            !execute.is_pda_authority(address) || authority_signatures.contains_key(address),
            "missing signature for authority {address}, authorities sign with `transaction sign`{}",
            if command.dry_run {
                ". A dry run still needs authority signatures, since the program checks them \
                 on-chain. To check the message before it is signed, use `transaction simulate`"
            } else {
                ""
            }
        );
        match execute.relay_role(address) {
            RelayRole::RequiredRelay if !authority_signatures.contains_key(address) => {
                ensure!(
                    !needs_explicit_relay_signer,
                    "{address} is a required relay signer on the execution message and is also a \
                     local fee payer or durable nonce authority. Pass it explicitly with \
                     --relay-signer, or approve with --signature"
                );
                ensure!(
                    relay_signature_ok(address),
                    "{address} is a required relay signer and must sign the relay transaction or \
                     the execution message. Pass it with --relay-signer, --relay-signature, or \
                     --signature"
                );
            }
            RelayRole::Forwarded => {
                ensure!(
                    !needs_explicit_relay_signer,
                    "{address} is a forwarded signer on the execution message and is also a local \
                     fee payer or durable nonce authority. Pass it explicitly with --relay-signer \
                     if you intend to forward its signature into the execution message"
                );
                ensure!(
                    relay_signature_ok(address),
                    "{address} is a forwarded signer and must sign the relay transaction; pass it \
                     with --relay-signer or --relay-signature"
                );
            }
            RelayRole::RequiredRelay | RelayRole::ForwardedIfPassed | RelayRole::NoRelay => {}
        }
    }

    // Check the live nonces before asking relay signers to sign. A --sign-only run makes no RPC
    // calls, so the online run checks them instead.
    let blockhash = if command.sign_only {
        // Infallible: clap requires --blockhash with --sign-only.
        command.blockhash.unwrap()
    } else {
        check_execution_nonce(client, &execute).await?;
        match durable_nonce {
            Some((address, authority)) => {
                check_durable_nonce(client, &address, &authority, command.blockhash).await?
            }
            None => match command.blockhash {
                Some(blockhash) => blockhash,
                None => client.latest_blockhash().await?,
            },
        }
    };

    // Execute checks these authority signatures on-chain.
    let signatures = required_signers
        .iter()
        .enumerate()
        .filter_map(|(index, address)| {
            authority_signatures
                .get(address)
                .map(|&signature| AuthoritySignature {
                    account_index: AccountIndex::try_from(index).unwrap(),
                    signature,
                })
        })
        .collect();

    // Required relay signers without a --signature approve by signing the relay transaction.
    let required_relay_signers = required_signers
        .iter()
        .filter(|address| {
            execute.relay_role(address) == RelayRole::RequiredRelay
                && !authority_signatures.contains_key(address)
        })
        .copied()
        .collect::<Vec<_>>();
    let forwarded_signers = required_signers
        .iter()
        .filter(|address| is_forwarded(address))
        .copied()
        .collect::<Vec<_>>();
    let relay_signers = required_signers
        .iter()
        .filter(|address| {
            forwarded_signers.contains(address) || required_relay_signers.contains(address)
        })
        .copied()
        .collect::<Vec<_>>();
    // Local relay signers review the execution message before signing like `transaction sign`.
    let (local_relay_signers, other_local_signers): (Vec<_>, Vec<_>) = local_signers
        .into_iter()
        .partition(|(address, _)| relay_signers.contains(address));

    let message = relay_message(
        &execution_message,
        signatures,
        &relay_signers,
        &fee_payer_address,
        durable_nonce,
        blockhash,
        budget,
    )?;
    ensure_transaction_size("relay transaction", &message)?;
    // Size the limits from a simulation, unless this run must match a --sign-only run, which
    // can't simulate. Keep a durable nonce transaction's blockhash, which is its nonce value.
    let message = if !command.sign_only && relay_signatures.is_empty() {
        with_simulated_limits(client, message, budget, durable_nonce.is_none()).await?
    } else {
        message
    };
    let mut transaction = unsigned_transaction(message.clone());
    // Check relay signatures before asking local signers to sign. Each must be for this exact
    // relay transaction, so a mismatch means its run used different arguments.
    let message_data = transaction.message.serialize();
    let relay_message_hash = VersionedMessage::hash_raw_message(&message_data);
    let relay_signatures = relay_signatures
        .into_iter()
        .map(|(address, signature)| {
            let index = signer_index(&transaction, &address)
                .with_context(|| format!("{address} is not a relay transaction signer"))?;
            ensure!(
                signature.verify(address.as_ref(), &message_data),
                "invalid relay signature for {address}, check its --sign-only run used the same \
                 arguments"
            );
            Ok((index, signature))
        })
        .collect::<Result<Vec<_>>>()?;

    // Nothing is signed, so there is no signing summary. The simulation does not verify relay
    // transaction signatures.
    if command.dry_run {
        let pda_authorities = required_signers
            .iter()
            .filter(|address| execute.is_pda_authority(address))
            .copied()
            .collect::<Vec<_>>();
        return output.render(
            &simulate(
                client,
                &transaction,
                &message,
                &SimulateOptions {
                    signing_pubkeys: &pda_authorities,
                    relay: true,
                    replace_recent_blockhash: durable_nonce.is_none(),
                    verbose: command.verbose,
                },
            )
            .await?,
        );
    }

    // Forwarded signers give the payload their signer privilege, and required relay signers
    // approve the submission by signing the relay transaction, so show the signing summary for
    // them.
    if !forwarded_signers.is_empty() || !required_relay_signers.is_empty() {
        if !command.quiet {
            // An authority that is also forwarded appears in both lists.
            let pda_authorities = required_signers
                .iter()
                .filter(|address| execute.is_pda_authority(address))
                .copied()
                .collect::<Vec<_>>();
            eprintln!(
                "{}",
                render_signing_summary(
                    &execution_message,
                    &execute.nonce_account,
                    &execute.nonce_authority,
                    &SummarySigners {
                        authorities: &pda_authorities,
                        forwarded: &forwarded_signers,
                        required_relay: &required_relay_signers,
                    },
                    if command.sign_only {
                        "Signs the relay transaction with local signers and prints their \
                         signatures, and lists signers still missing. Nothing is submitted."
                    } else {
                        "Submits this Execute call immediately."
                    },
                )?
            );
        }
        confirm_signing(&local_relay_signers, command.yes)?;
    }

    let local_signers = local_relay_signers
        .iter()
        .map(|(_, signer)| signer.as_ref())
        .chain(
            other_local_signers
                .iter()
                .map(|(_, signer)| signer.as_ref()),
        )
        .collect::<Vec<_>>();

    // Fill the slots of signers that signed in a separate run.
    for (index, signature) in relay_signatures {
        transaction.signatures[index] = signature;
    }
    try_partial_sign(&mut transaction, &local_signers, &message_data)
        .context("failed to sign relay transaction")?;
    if command.sign_only {
        // Signers given as an address stay absent for another run to provide.
        return output.render(&SignOnlyOutput {
            relay_message_hash: relay_message_hash.to_string(),
            data: return_signers_data(
                &transaction,
                &message_data,
                command.dump_transaction_message,
            ),
        });
    }
    // Every signature must be present before submitting.
    if let Some((_, address)) = transaction
        .signatures
        .iter()
        .zip(transaction.message.static_account_keys())
        .find(|(signature, address)| !signature.verify(address.as_ref(), &message_data))
    {
        bail!("relay transaction is missing a valid signature for {address}");
    }
    // A failed submission leaves the nonce unchanged. The error may also be a timeout or RPC
    // error after the transaction landed, so the hint does not assume it failed.
    let signature = client
        .send_and_confirm_transaction(&transaction)
        .await
        .with_context(|| format!("relay transaction {}", transaction.signatures[0]))
        .map_err(|error| with_invalidation_hint(&error, &execute.nonce_account))?;

    output.render(&SubmitOutput { signature })
}

/// Append to `error` how to invalidate the execution message, which stays valid until its nonce
/// account advances. The error is flattened so the hint prints after its causes.
fn with_invalidation_hint(error: &anyhow::Error, nonce_account: &Address) -> anyhow::Error {
    anyhow::anyhow!(
        "{error:?}\n\nIf the relay transaction did not land, the execution message can still be \
         submitted until nonce account {nonce_account} advances. To invalidate it, run `nonce \
         advance {nonce_account}` with its nonce authority."
    )
}

/// Load and add a relay signer, returning its address. With `allow_null_signer`, an address source
/// only gives the address, and its signature is left absent.
fn load_relay_signer(
    relay_signers: &mut Vec<(Address, Box<dyn Signer>)>,
    client: &Client,
    source: &SignerSource,
    name: &str,
    allow_null_signer: bool,
) -> Result<Address> {
    let signer = client.load_signer(source, name, allow_null_signer)?;
    let address = signer.try_pubkey()?;
    ensure!(
        address.is_on_curve(),
        "{name} {address} is off-curve and cannot produce Ed25519 signatures"
    );
    // A null signer has nothing to sign with, so only its address is needed.
    if !matches!(source.kind, SignerSourceKind::Pubkey(_)) {
        add_relay_signer(relay_signers, address, signer);
    }
    Ok(address)
}

/// Add a relay signer unless its address is already present.
fn add_relay_signer(
    relay_signers: &mut Vec<(Address, Box<dyn Signer>)>,
    address: Address,
    signer: Box<dyn Signer>,
) {
    if !relay_signers
        .iter()
        .any(|(existing, _)| existing == &address)
    {
        relay_signers.push((address, signer));
    }
}

/// Check the nonce account still has the value and authority the execution message uses.
async fn check_execution_nonce(client: &Client, execute: &ExecuteAccounts) -> Result<()> {
    let nonce = client.nonce_account(&execute.nonce_account).await?.state;
    ensure!(
        nonce.nonce == execute.expected_nonce,
        "execution message uses nonce value {}, but nonce account {} currently has {}",
        execute.expected_nonce,
        execute.nonce_account,
        nonce.nonce
    );
    ensure!(
        nonce.authority == execute.nonce_authority,
        "execution message uses nonce authority {}, but nonce account {} has authority {}",
        execute.nonce_authority,
        execute.nonce_account,
        nonce.authority
    );
    Ok(())
}

/// Check the System Program nonce account still has the value and authority the relay
/// transaction uses, returning its current value. Without an expected value, any value is used.
async fn check_durable_nonce(
    client: &Client,
    address: &Address,
    authority: &Address,
    expected_value: Option<Hash>,
) -> Result<Hash> {
    let durable_nonce = client.durable_nonce_account(address).await?;
    let value = durable_nonce.blockhash();
    if let Some(expected_value) = expected_value {
        ensure!(
            value == expected_value,
            "relay transaction uses durable nonce value {}, but durable nonce account {} \
             currently has {}",
            expected_value,
            address,
            value
        );
    }
    ensure!(
        durable_nonce.authority == *authority,
        "relay transaction uses durable nonce authority {}, but durable nonce account {} has \
         authority {}",
        authority,
        address,
        durable_nonce.authority
    );
    Ok(value)
}

/// How an execution message signer takes part in the relay transaction.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RelayRole {
    /// Must sign the relay transaction so its signer privilege is forwarded.
    Forwarded,
    /// A PDA authority a payload instruction also uses. Forwarded only when passed to
    /// --relay-signer.
    ForwardedIfPassed,
    /// Used by no instruction. Approves by signing either message.
    RequiredRelay,
    /// Never signs the relay transaction.
    NoRelay,
}

/// Nonce details and signer roles extracted from a v1 execution message.
struct ExecuteAccounts {
    nonce_authority: Address,
    nonce_account: Address,
    expected_nonce: Hash,
    promoted_pdas: BTreeSet<Address>,
    pda_authorities: BTreeSet<Address>,
    payload_accounts: BTreeSet<Address>,
}

impl ExecuteAccounts {
    fn try_new(message: &v1::Message) -> Result<Self> {
        let [consume_ix, payload_ixs @ ..] = message.instructions.as_slice() else {
            bail!("expected ConsumeNonce as the first instruction in the execution message");
        };
        ensure!(
            message
                .account_keys
                .get(usize::from(consume_ix.program_id_index))
                == Some(&spl_ed25519_programmatic_signer_interface::id())
                && matches!(
                    Instruction::<()>::try_from_bytes(&consume_ix.data),
                    Ok(Instruction::ConsumeNonce)
                ),
            "expected ConsumeNonce as the first instruction in the execution message"
        );
        let [nonce_authority_idx, nonce_account_idx] = consume_ix.accounts.as_slice() else {
            bail!("expected nonce authority and nonce account in ConsumeNonce instruction");
        };
        let nonce_authority_index = usize::from(*nonce_authority_idx);
        let nonce_account_index = usize::from(*nonce_account_idx);
        ensure!(
            message.is_signer(nonce_authority_index),
            "ConsumeNonce nonce authority must be a signer"
        );
        ensure!(
            message.is_maybe_writable_with_reserved_addresses(
                nonce_account_index,
                None::<&BTreeSet<_>>,
            ),
            "ConsumeNonce nonce account must be writable"
        );
        for ix in payload_ixs {
            if message.account_keys[usize::from(ix.program_id_index)]
                == spl_ed25519_programmatic_signer_interface::id()
                && !is_allowed_self_instruction(&ix.data)
            {
                bail!(
                    "execution message invokes a disallowed or invalid instruction on the \
                     programmatic signer program (only nonce initialization, withdrawal, and \
                     close are allowed)"
                );
            }
        }

        let required_signers =
            &message.account_keys[..usize::from(message.header.num_required_signatures)];
        let required_set = required_signers.iter().copied().collect::<BTreeSet<_>>();
        let mut promoted_pdas = BTreeSet::new();
        let mut pda_authorities = BTreeSet::new();
        for &signer in required_signers {
            // Only on-curve keys can produce Ed25519 signatures to promote a derived PDA.
            if !signer.is_on_curve() {
                continue;
            }
            let pda = ProgrammaticSigner::derive_address(
                &spl_ed25519_programmatic_signer_interface::id(),
                &signer,
            );
            if required_set.contains(&pda) {
                promoted_pdas.insert(pda);
                pda_authorities.insert(signer);
            }
        }
        for &signer in required_signers {
            ensure!(
                signer.is_on_curve() || promoted_pdas.contains(&signer),
                "{signer} is an off-curve signer on the execution message without a matching \
                 authority"
            );
        }
        let payload_accounts = payload_ixs
            .iter()
            .flat_map(|ix| ix.accounts.iter())
            .map(|&index| message.account_keys[usize::from(index)])
            .collect();

        Ok(Self {
            nonce_account: message.account_keys[nonce_account_index],
            nonce_authority: message.account_keys[nonce_authority_index],
            expected_nonce: message.lifetime_specifier,
            promoted_pdas,
            pda_authorities,
            payload_accounts,
        })
    }

    fn is_promoted_pda(&self, address: &Address) -> bool {
        self.promoted_pdas.contains(address)
    }

    fn is_pda_authority(&self, signer: &Address) -> bool {
        self.pda_authorities.contains(signer)
    }

    fn relay_role(&self, address: &Address) -> RelayRole {
        let in_payload = self.payload_accounts.contains(address);
        if self.is_promoted_pda(address) {
            RelayRole::NoRelay
        } else if address == &self.nonce_authority {
            RelayRole::Forwarded
        } else if self.is_pda_authority(address) {
            if in_payload {
                RelayRole::ForwardedIfPassed
            } else {
                RelayRole::NoRelay
            }
        } else if in_payload {
            RelayRole::Forwarded
        } else {
            RelayRole::RequiredRelay
        }
    }
}

/// Verify each `ADDRESS=SIGNATURE` pair from `transaction sign` against the execution message and
/// its PDA authorities and required relay signers.
fn verify_authority_signatures(
    entries: &[String],
    message: &v1::Message,
    required_signers: &[Address],
    execute: &ExecuteAccounts,
) -> Result<BTreeMap<Address, Signature>> {
    let message_bytes = message.serialize();
    let mut signatures = BTreeMap::new();
    for entry in entries {
        let (address, signature) = parse_signature_entry(entry, "authority")?;
        ensure!(
            required_signers.contains(&address),
            "{address} is not a signer on the execution message"
        );
        ensure!(
            !execute.is_promoted_pda(&address),
            "{address} is a programmatic signer (PDA), not an authority. Pass its authority's \
             signature instead"
        );
        ensure!(
            execute.is_pda_authority(&address)
                || execute.relay_role(&address) == RelayRole::RequiredRelay,
            "{address} is not a PDA authority or required relay signer on the execution message. \
             Pass it with --relay-signer"
        );
        ensure!(
            signature.verify(address.as_ref(), &message_bytes),
            "invalid signature for authority {address}"
        );
        signatures.insert(address, signature);
    }
    Ok(signatures)
}

/// Parse an `ADDRESS=SIGNATURE` pair, naming it `kind` in errors.
fn parse_signature_entry(entry: &str, kind: &str) -> Result<(Address, Signature)> {
    let (address, signature) = entry
        .split_once('=')
        .with_context(|| format!("invalid {kind}: expected ADDRESS=SIGNATURE"))?;
    let address = Address::from_str(address).with_context(|| format!("invalid {kind} address"))?;
    let signature =
        Signature::from_str(signature).with_context(|| format!("invalid {kind} signature"))?;
    Ok((address, signature))
}

/// `--sign-only` output: `CliSignOnlyData` with the relay message hash, so separate runs
/// can check they sign the same message.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SignOnlyOutput {
    relay_message_hash: String,
    #[serde(flatten)]
    data: CliSignOnlyData,
}

impl fmt::Display for SignOnlyOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.data)?;
        writeln_name_value(f, "Relay Message Hash:", &self.relay_message_hash)
    }
}

#[derive(Serialize)]
struct SubmitOutput {
    signature: String,
}

impl fmt::Display for SubmitOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.signature)
    }
}

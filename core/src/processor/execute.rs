use {
    crate::{
        error::Error,
        instruction::{AccountIndex, AuthoritySignature, Instruction, is_allowed_self_instruction},
        pda::ProgrammaticSigner,
        scheme::SignatureScheme,
        state::Nonce,
    },
    alloc::{collections::BTreeSet, vec::Vec},
    pinocchio::{
        AccountView, Address, ProgramResult,
        cpi::{CpiAccount, Seed, Signer, invoke_signed_unchecked},
        error::ProgramError,
        instruction::{InstructionAccount, InstructionView},
    },
    solana_hash::Hash,
    solana_message::{MessageHeader, compiled_instruction::CompiledInstruction, v1},
    solana_sha256_hasher::hash,
};

struct ConsumeNonceIndices {
    authority: usize,
    nonce_account: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VerifiedSigner {
    /// Signed the execution message, cannot sign inner CPIs.
    Message,
    /// Listed in `relay_signers` and signed the outer instruction.
    Relay,
    /// Programmatic signer backed by its authority's message signature.
    Programmatic {
        authority_index: AccountIndex,
        bump: u8,
    },
}

struct VerifiedSigners(Vec<VerifiedSigner>);

impl VerifiedSigners {
    /// Returns whether `account_index` can sign inner CPIs (relay or programmatic signer).
    #[inline]
    fn can_sign_cpi(&self, account_index: usize) -> bool {
        matches!(
            self.0.get(account_index),
            Some(VerifiedSigner::Relay | VerifiedSigner::Programmatic { .. })
        )
    }

    /// Returns `(account_index, seeds)` for each programmatic signer, ready for CPI signing.
    fn programmatic_seeds<'a>(
        &'a self,
        accounts: &'a [AccountView],
    ) -> Vec<(AccountIndex, [Seed<'a>; 3])> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(account_index, signer)| match signer {
                VerifiedSigner::Programmatic {
                    authority_index,
                    bump,
                } => Some((
                    AccountIndex::try_from(account_index).ok()?,
                    ProgrammaticSigner::signer_seeds(
                        accounts[usize::from(*authority_index)].address(),
                        bump,
                    ),
                )),
                VerifiedSigner::Message | VerifiedSigner::Relay => None,
            })
            .collect()
    }
}

/// Processes [`crate::instruction::Instruction::Execute`], verifying message signatures with `S`.
#[inline(never)]
pub fn process_execute<S: SignatureScheme>(
    program_id: &Address,
    accounts: &mut [AccountView],
    header: MessageHeader,
    expected_nonce: Hash,
    instructions: Vec<CompiledInstruction>,
    signatures: &[AuthoritySignature<S::Signature>],
    relay_signers: &[AccountIndex],
) -> ProgramResult {
    let message = rebuild_and_validate_message(accounts, header, expected_nonce, instructions)?;
    let [consume_ix, rest @ ..] = message.instructions.as_slice() else {
        return Err(Error::InvalidConsumeNonceInstruction.into());
    };
    let consume = parse_consume_nonce::<S>(program_id, &message, consume_ix)?;

    validate_self_invocations::<S>(consume_ix.program_id_index, rest)?;
    validate_nonce_account(
        program_id,
        &accounts[consume.nonce_account],
        accounts[consume.authority].address(),
        &expected_nonce,
    )?;

    // Required signers are always at the front of the accounts list. Verify all of them before advancing
    // the nonce or running inner instructions.
    let signer_accounts = &accounts[..usize::from(message.header.num_required_signatures)];
    let message_bytes = message.serialize();
    let signers = verify_signers::<S>(
        program_id,
        signer_accounts,
        signatures,
        relay_signers,
        &message_bytes,
    )?;

    // A message-only signer could never sign WithdrawNonce or CloseNonce, stranding the nonce
    // account
    if !signers.can_sign_cpi(consume.authority) {
        return Err(ProgramError::MissingRequiredSignature);
    }

    // Advance before CPI to prevent re-entrancy replay and allow inner instructions to close the
    // nonce account
    advance_nonce(
        program_id,
        &mut accounts[consume.nonce_account],
        &hash(&message_bytes),
    )?;

    invoke_instructions(accounts, &message, rest, &signers)
}

fn rebuild_and_validate_message(
    accounts: &[AccountView],
    header: MessageHeader,
    expected_nonce: Hash,
    instructions: Vec<CompiledInstruction>,
) -> Result<v1::Message, ProgramError> {
    let account_keys = accounts.iter().map(|account| *account.address()).collect();
    let message = v1::Message::new(
        header,
        v1::TransactionConfig::default(),
        expected_nonce,
        account_keys,
        instructions,
    );

    // Ensures valid headers, in-bounds account indices, and unique keys for later indexing
    message.validate().map_err(|_| Error::InvalidMessage)?;
    Ok(message)
}

fn parse_consume_nonce<S: SignatureScheme>(
    program_id: &Address,
    message: &v1::Message,
    consume_ix: &CompiledInstruction,
) -> Result<ConsumeNonceIndices, ProgramError> {
    let [authority_idx, nonce_account_idx] = consume_ix.accounts.as_slice() else {
        return Err(Error::InvalidConsumeNonceInstruction.into());
    };
    let authority = usize::from(*authority_idx);
    let nonce_account = usize::from(*nonce_account_idx);

    let is_valid = message
        .account_keys
        .get(usize::from(consume_ix.program_id_index))
        == Some(program_id)
        && matches!(
            Instruction::<S::Signature>::try_from_bytes(&consume_ix.data),
            Ok(Instruction::ConsumeNonce)
        )
        && message.is_signer(authority)
        && message.is_maybe_writable_with_reserved_addresses(nonce_account, None::<&BTreeSet<_>>);

    if !is_valid {
        return Err(Error::InvalidConsumeNonceInstruction.into());
    }

    Ok(ConsumeNonceIndices {
        authority,
        nonce_account,
    })
}

fn validate_self_invocations<S: SignatureScheme>(
    self_program_index: u8,
    instructions: &[CompiledInstruction],
) -> ProgramResult {
    for ix in instructions {
        if ix.program_id_index == self_program_index
            && !is_allowed_self_instruction::<S::Signature>(&ix.data)
        {
            return Err(Error::DisallowedSelfInvocation.into());
        }
    }
    Ok(())
}

fn validate_nonce_account(
    program_id: &Address,
    nonce_account: &AccountView,
    nonce_authority: &Address,
    expected_nonce: &Hash,
) -> ProgramResult {
    if !nonce_account.owned_by(program_id) {
        return Err(ProgramError::IllegalOwner);
    }
    let nonce_data = nonce_account.try_borrow()?;
    let state = Nonce::view(&nonce_data).map_err(|_| Error::InvalidNonceAccount)?;
    if nonce_authority != &state.authority {
        return Err(Error::AuthorityMismatch.into());
    }
    if expected_nonce != &state.nonce {
        return Err(Error::NonceMismatch.into());
    }
    Ok(())
}

/// Verifies that every required signer in `signer_accounts` is covered by a message signature,
/// a relay signer (`relay_signers`), or a derived programmatic signer.
#[inline(never)]
fn verify_signers<S: SignatureScheme>(
    program_id: &Address,
    signer_accounts: &[AccountView],
    signatures: &[AuthoritySignature<S::Signature>],
    relay_signers: &[AccountIndex],
    message_bytes: &[u8],
) -> Result<VerifiedSigners, ProgramError> {
    let mut verified: Vec<Option<VerifiedSigner>> = vec![None; signer_accounts.len()];

    // Verify message signatures and mark each authority (plus its programmatic signer, if present)
    for sig in signatures {
        let index = usize::from(sig.account_index);
        let Some(account) = signer_accounts.get(index) else {
            return Err(Error::InvalidAccountIndex.into());
        };
        // Reject duplicate or already-verified signature indices
        if verified[index].is_some() {
            return Err(Error::InvalidAccountIndex.into());
        }
        S::verify(account.address(), &sig.signature, message_bytes)?;
        verified[index] = Some(VerifiedSigner::Message);

        // Skip PDA derivation once every required signer is already verified
        if verified.iter().all(Option::is_some) {
            continue;
        }

        // Only message signatures allow the program to sign for a programmatic signer
        let (programmatic_address, bump) =
            ProgrammaticSigner::derive_address_and_bump(program_id, account.address());
        if let Some((_, entry)) =
            signer_accounts
                .iter()
                .zip(&mut verified)
                .find(|(candidate, entry)| {
                    entry.is_none() && candidate.address() == &programmatic_address
                })
        {
            *entry = Some(VerifiedSigner::Programmatic {
                authority_index: sig.account_index,
                bump,
            });
        }
    }

    // Verify relay signers and allow them to sign CPIs (can upgrade a message signer)
    for &account_index in relay_signers {
        let index = usize::from(account_index);
        let Some(account) = signer_accounts.get(index) else {
            return Err(Error::InvalidAccountIndex.into());
        };
        // Reject duplicate relay signer indices
        if verified[index] == Some(VerifiedSigner::Relay) {
            return Err(Error::InvalidAccountIndex.into());
        }
        // The runtime only checks signers that an inner CPI marks as signing,
        // so ConsumeNonce and unused cosigners need this check
        if !account.is_signer() {
            return Err(ProgramError::MissingRequiredSignature);
        }
        verified[index] = Some(VerifiedSigner::Relay);
    }

    let signers = verified
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(ProgramError::MissingRequiredSignature)?;

    Ok(VerifiedSigners(signers))
}

fn advance_nonce(
    program_id: &Address,
    nonce_account: &mut AccountView,
    message_hash: &Hash,
) -> ProgramResult {
    let nonce_address = *nonce_account.address();
    let mut nonce_data = nonce_account.try_borrow_mut()?;
    let state = Nonce::view_mut(&mut nonce_data).map_err(|_| Error::InvalidNonceAccount)?;
    state.nonce = state.derive_execute_nonce(program_id, &nonce_address, message_hash);
    Ok(())
}

/// Executes each inner instruction via CPI, restricting writable flags to `message`
/// and signer flags to `cpi_signers`.
fn invoke_instructions(
    accounts: &[AccountView],
    message: &v1::Message,
    instructions: &[CompiledInstruction],
    signers: &VerifiedSigners,
) -> ProgramResult {
    if instructions.is_empty() {
        return Ok(());
    }

    // Precompute message writability once so we do not rescan instructions per account
    let writable: Vec<bool> = (0..accounts.len())
        .map(|i| message.is_maybe_writable_with_reserved_addresses(i, None::<&BTreeSet<_>>))
        .collect();

    let programmatic_seeds = signers.programmatic_seeds(accounts);

    // Reuse CPI buffers across instructions to stay within Solana's 32 KB bump heap
    let mut ix_signers: Vec<Signer> = Vec::with_capacity(programmatic_seeds.len());
    let max_instruction_accounts = instructions
        .iter()
        .map(|ix| ix.accounts.len())
        .max()
        .unwrap_or_default();
    let mut instruction_accounts = Vec::with_capacity(max_instruction_accounts);
    let mut cpi_accounts = Vec::with_capacity(max_instruction_accounts);

    for ix in instructions {
        instruction_accounts.clear();
        cpi_accounts.clear();

        for &account_index in &ix.accounts {
            let index = usize::from(account_index);
            let view = &accounts[index];
            let is_writable = writable[index];

            // Required for soundness since `invoke_signed_unchecked` skips borrow checks
            if is_writable {
                view.check_borrow_mut()?;
            } else {
                view.check_borrow()?;
            }

            // Only relay and programmatic signers can sign inner CPIs, not message-only signers
            instruction_accounts.push(InstructionAccount::new(
                view.address(),
                is_writable,
                signers.can_sign_cpi(index),
            ));
            // Build per CPI since CpiAccount copies data_len by value and earlier CPIs
            // may resize accounts
            cpi_accounts.push(CpiAccount::from(view));
        }

        ix_signers.clear();
        ix_signers.extend(
            programmatic_seeds
                .iter()
                // Attaches signer seeds only for the programmatic signers that ix actually uses
                .filter(|(signer_index, _)| ix.accounts.contains(signer_index))
                .map(|(_, seeds)| Signer::from(seeds)),
        );

        let ix_view = InstructionView {
            program_id: accounts[usize::from(ix.program_id_index)].address(),
            accounts: instruction_accounts.as_slice(),
            data: ix.data.as_slice(),
        };

        // `invoke_signed_unchecked` lets us reuse `cpi_accounts` across CPIs (safe helpers either
        // allocate a Box per CPI on the 32 KB bump heap or risk the 4 KB stack limit) and avoids
        // pinocchio's hardcoded `MAX_CPI_ACCOUNTS` cap.
        // SAFETY: Every passed `AccountView` was verified borrowable for its mutability via
        // `check_borrow_mut` / `check_borrow`, and `cpi_accounts` matches `instruction_accounts`
        // 1-to-1.
        unsafe {
            invoke_signed_unchecked(&ix_view, cpi_accounts.as_slice(), ix_signers.as_slice());
        }
    }

    Ok(())
}

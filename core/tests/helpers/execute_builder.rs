use {
    crate::helpers::common::{
        MOCK_PROGRAM_ID, decode_state, init_mollusk, initialize_nonce_account,
    },
    mollusk_svm::{
        Mollusk,
        result::{Check, InstructionResult},
    },
    solana_account::Account,
    solana_address::Address,
    solana_hash::Hash,
    solana_instruction::{AccountMeta, Instruction},
    solana_message::v1,
    solana_program_error::ProgramError,
    solana_sha256_hasher::hashv,
    solana_system_interface::instruction::transfer,
    spl_programmatic_signer_core::{
        instruction::{AccountIndex, AuthoritySignature, execute},
        message::execution_message,
        pda::ProgrammaticSigner,
    },
    std::collections::BTreeMap,
};

pub const DEFAULT_TRANSFER_LAMPORTS: u64 = 1_000_000;

type MessageMutation = Box<dyn FnOnce(&mut v1::Message)>;
type SignaturesMutation = Box<dyn FnOnce(&mut Vec<AuthoritySignature<Hash>>)>;
type RelaySignersMutation = Box<dyn FnOnce(&mut Vec<AccountIndex>)>;
type IxMutation = Box<dyn FnOnce(&mut Instruction)>;

pub fn funded_account() -> Account {
    Account {
        lamports: 100_000_000,
        ..Account::default()
    }
}

/// Builds and runs an `Execute` instruction in Mollusk using `MockScheme`.
pub struct ExecuteBuilder<'a> {
    mollusk: Mollusk,
    authorities: Vec<Address>,
    nonce_account: Option<(Address, Account)>,
    nonce_authority: Option<Address>,
    expected_nonce: Option<Hash>,
    payload_ixs: Option<Vec<Instruction>>,
    recipient: Address,
    message_override: Option<v1::Message>,
    message_mutations: Vec<MessageMutation>,
    signatures_mutations: Vec<SignaturesMutation>,
    relay_signers: Vec<Address>,
    relay_signers_mutations: Vec<RelaySignersMutation>,
    execute_ix_mutations: Vec<IxMutation>,
    account_overrides: Vec<(Address, Account)>,
    checks: Vec<Check<'a>>,
}

impl Default for ExecuteBuilder<'_> {
    fn default() -> Self {
        Self {
            mollusk: init_mollusk(),
            authorities: vec![],
            nonce_account: None,
            nonce_authority: None,
            expected_nonce: None,
            payload_ixs: None,
            recipient: Address::new_unique(),
            message_override: None,
            message_mutations: vec![],
            signatures_mutations: vec![],
            relay_signers: vec![],
            relay_signers_mutations: vec![],
            execute_ix_mutations: vec![],
            account_overrides: vec![],
            checks: vec![],
        }
    }
}

impl<'a> ExecuteBuilder<'a> {
    pub fn slot(mut self, slot: u64) -> Self {
        self.mollusk.sysvars.clock.slot = slot;
        self
    }

    pub fn authority(mut self, authority: Address) -> Self {
        self.authorities.push(authority);
        self
    }

    pub fn nonce_account(mut self, address: Address, account: Account) -> Self {
        self.nonce_account = Some((address, account));
        self
    }

    pub fn nonce_authority(mut self, authority: Address) -> Self {
        self.nonce_authority = Some(authority);
        self
    }

    pub fn expected_nonce(mut self, nonce: Hash) -> Self {
        self.expected_nonce = Some(nonce);
        self
    }

    pub fn payload_ix(mut self, ix: Instruction) -> Self {
        self.payload_ixs.get_or_insert_with(Vec::new).push(ix);
        self
    }

    pub fn payload_ixs(mut self, ixs: Vec<Instruction>) -> Self {
        self.payload_ixs = Some(ixs);
        self
    }

    pub fn recipient(mut self, recipient: Address) -> Self {
        self.recipient = recipient;
        self
    }

    pub fn message(mut self, message: v1::Message) -> Self {
        self.message_override = Some(message);
        self
    }

    pub fn mutate_message(mut self, mutation: impl FnOnce(&mut v1::Message) + 'static) -> Self {
        self.message_mutations.push(Box::new(mutation));
        self
    }

    pub fn mutate_signatures(
        mut self,
        mutation: impl FnOnce(&mut Vec<AuthoritySignature<Hash>>) + 'static,
    ) -> Self {
        self.signatures_mutations.push(Box::new(mutation));
        self
    }

    /// Marks `signer` as a relay transaction signer in `Instruction::Execute::relay_signers`.
    pub fn relay_signer(mut self, signer: Address) -> Self {
        self.relay_signers.push(signer);
        self
    }

    pub fn mutate_relay_signers(
        mut self,
        mutation: impl FnOnce(&mut Vec<AccountIndex>) + 'static,
    ) -> Self {
        self.relay_signers_mutations.push(Box::new(mutation));
        self
    }

    pub fn mutate_execute_ix(mut self, mutation: impl FnOnce(&mut Instruction) + 'static) -> Self {
        self.execute_ix_mutations.push(Box::new(mutation));
        self
    }

    fn mutate_outer_meta(
        self,
        address: Address,
        mutate: impl FnOnce(&mut AccountMeta) + 'static,
    ) -> Self {
        self.mutate_execute_ix(move |ix| {
            let meta = ix
                .accounts
                .iter_mut()
                .find(|meta| meta.pubkey == address)
                .unwrap_or_else(|| panic!("account {address} missing from execute ix"));
            mutate(meta);
        })
    }

    pub fn outer_writable(self, address: Address, is_writable: bool) -> Self {
        self.mutate_outer_meta(address, move |meta| meta.is_writable = is_writable)
    }

    pub fn outer_signer(self, address: Address, is_signer: bool) -> Self {
        self.mutate_outer_meta(address, move |meta| meta.is_signer = is_signer)
    }

    pub fn account(mut self, address: Address, account: Account) -> Self {
        self.account_overrides.push((address, account));
        self
    }

    pub fn funded_account(self, address: Address) -> Self {
        self.account(address, funded_account())
    }

    pub fn check(mut self, check: Check<'a>) -> Self {
        self.checks.push(check);
        self
    }

    pub fn check_err(self, error: impl Into<ProgramError>) -> Self {
        self.check(Check::err(error.into()))
    }

    pub fn execute(self) -> ExecuteResult {
        let Self {
            mollusk,
            authorities,
            nonce_account,
            nonce_authority,
            expected_nonce,
            payload_ixs,
            recipient,
            message_override,
            message_mutations,
            signatures_mutations,
            relay_signers,
            relay_signers_mutations,
            execute_ix_mutations,
            account_overrides,
            mut checks,
        } = self;

        let authorities = if authorities.is_empty() {
            vec![Address::new_unique()]
        } else {
            authorities
        };
        let programmatic_signer =
            ProgrammaticSigner::derive_address(&MOCK_PROGRAM_ID, &authorities[0]);
        let nonce_authority = nonce_authority.unwrap_or(programmatic_signer);
        let (nonce_address, initial_nonce_account) =
            nonce_account.unwrap_or_else(|| initialize_nonce_account(&mollusk, &nonce_authority));
        let expected_nonce =
            expected_nonce.unwrap_or_else(|| decode_state(&initial_nonce_account).nonce);

        let mut message = message_override.unwrap_or_else(|| {
            let payload = payload_ixs.unwrap_or_else(|| {
                vec![transfer(
                    &programmatic_signer,
                    &recipient,
                    DEFAULT_TRANSFER_LAMPORTS,
                )]
            });
            execution_message(
                &MOCK_PROGRAM_ID,
                &nonce_address,
                &nonce_authority,
                expected_nonce,
                &payload,
                &authorities,
            )
            .unwrap()
        });
        for mutation in message_mutations {
            mutation(&mut message);
        }

        let signatures = build_signatures(&message, &authorities, signatures_mutations);
        let relay_signers = build_relay_signers(&message, &relay_signers, relay_signers_mutations);

        let mut ix = execute(&MOCK_PROGRAM_ID, signatures, relay_signers, &message);
        for mutation in execute_ix_mutations {
            mutation(&mut ix);
        }

        let accounts = resolve_accounts(
            &mollusk,
            &ix,
            programmatic_signer,
            nonce_address,
            &initial_nonce_account,
            account_overrides,
        );

        if checks.is_empty() {
            checks.push(Check::success());
        }

        let raw = mollusk.process_and_validate_instruction(&ix, &accounts, &checks);

        ExecuteResult {
            programmatic_signer,
            recipient,
            nonce_address,
            message,
            raw,
        }
    }
}

pub fn mock_signature(authority: &Address, message: &v1::Message) -> Hash {
    hashv(&[authority.as_ref(), &message.serialize()])
}

/// Builds one `AuthoritySignature<Hash>` per authority appearing in the required signer prefix
/// of `message.account_keys`, then applies any test mutations.
fn build_signatures(
    message: &v1::Message,
    authorities: &[Address],
    mutations: Vec<SignaturesMutation>,
) -> Vec<AuthoritySignature<Hash>> {
    let mut signatures: Vec<AuthoritySignature<Hash>> = message
        .account_keys
        .iter()
        .take(usize::from(message.header.num_required_signatures))
        .enumerate()
        .filter(|(_, key)| authorities.contains(key))
        .map(|(index, key)| AuthoritySignature {
            account_index: AccountIndex::try_from(index).unwrap(),
            signature: mock_signature(key, message),
        })
        .collect();

    for mutation in mutations {
        mutation(&mut signatures);
    }
    signatures
}

/// Resolves each `relay_signer` address to its index in `message.account_keys`, then applies any
/// test mutations.
fn build_relay_signers(
    message: &v1::Message,
    relay_signer_addresses: &[Address],
    mutations: Vec<RelaySignersMutation>,
) -> Vec<AccountIndex> {
    let mut relay_signers: Vec<AccountIndex> = relay_signer_addresses
        .iter()
        .map(|signer| {
            let idx = message
                .account_keys
                .iter()
                .position(|key| key == signer)
                .expect("relay_signer must appear in message account_keys");
            AccountIndex::try_from(idx).unwrap()
        })
        .collect();

    for mutation in mutations {
        mutation(&mut relay_signers);
    }
    relay_signers
}

/// Builds the Mollusk account list matching `ix.accounts`, pre-populating the primary
/// programmatic signer, system program, `SlotHashes` sysvar, mock program, nonce account, and any
/// test overrides.
fn resolve_accounts(
    mollusk: &Mollusk,
    ix: &Instruction,
    programmatic_signer: Address,
    nonce_address: Address,
    initial_nonce_account: &Account,
    account_overrides: Vec<(Address, Account)>,
) -> Vec<(Address, Account)> {
    let mut accounts_by_address = BTreeMap::from([
        (programmatic_signer, funded_account()),
        mollusk_svm::program::keyed_account_for_system_program(),
        mollusk.sysvars.keyed_account_for_slot_hashes_sysvar(),
        (
            MOCK_PROGRAM_ID,
            mollusk_svm::program::create_program_account_loader_v3(&MOCK_PROGRAM_ID),
        ),
        (nonce_address, initial_nonce_account.clone()),
    ]);
    accounts_by_address.extend(account_overrides);

    ix.accounts
        .iter()
        .map(|meta| {
            (
                meta.pubkey,
                accounts_by_address
                    .get(&meta.pubkey)
                    .cloned()
                    .unwrap_or_default(),
            )
        })
        .collect()
}

pub struct ExecuteResult {
    pub programmatic_signer: Address,
    pub recipient: Address,
    pub nonce_address: Address,
    pub message: v1::Message,
    raw: InstructionResult,
}

impl ExecuteResult {
    pub fn account(&self, key: &Address) -> &Account {
        self.raw
            .get_account(key)
            .unwrap_or_else(|| panic!("account {key} missing from execution result"))
    }

    pub fn nonce_account(&self) -> &Account {
        self.account(&self.nonce_address)
    }
}

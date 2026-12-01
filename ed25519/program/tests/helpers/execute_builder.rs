use {
    crate::helpers::common::{decode_state, init_mollusk, initialize_nonce_account},
    mollusk_svm::{
        Mollusk,
        result::{Check, InstructionResult},
    },
    solana_account::Account,
    solana_address::Address,
    solana_instruction::Instruction,
    solana_keypair::Keypair,
    solana_message::v1,
    solana_program_error::ProgramError,
    solana_signer::Signer as _,
    solana_system_interface::instruction::transfer,
    spl_ed25519_programmatic_signer_interface::{
        id,
        instruction::AuthoritySignature,
        signing::{sign_and_execute, sign_execution_message},
    },
    spl_programmatic_signer_core::{
        instruction::execute, message::execution_message, pda::ProgrammaticSigner,
    },
    std::collections::BTreeMap,
};

pub const DEFAULT_TRANSFER_LAMPORTS: u64 = 1_000_000;

type SignaturesMutation = Box<dyn FnOnce(&v1::Message, &mut Vec<AuthoritySignature>)>;

enum Authority {
    Signed(Box<Keypair>),
    Unsigned(Address),
}

impl Authority {
    fn pubkey(&self) -> Address {
        match self {
            Self::Signed(kp) => kp.pubkey(),
            Self::Unsigned(addr) => *addr,
        }
    }
}

fn funded_account() -> Account {
    Account {
        lamports: 100_000_000,
        ..Account::default()
    }
}

/// Builds and runs an Ed25519 `Execute` instruction in Mollusk.
pub struct ExecuteBuilder<'a> {
    mollusk: Mollusk,
    authorities: Vec<Authority>,
    payload_ixs: Option<Vec<Instruction>>,
    recipient: Address,
    signatures_mutations: Vec<SignaturesMutation>,
    account_overrides: Vec<(Address, Account)>,
    checks: Vec<Check<'a>>,
}

impl Default for ExecuteBuilder<'_> {
    fn default() -> Self {
        Self {
            mollusk: init_mollusk(),
            authorities: vec![],
            payload_ixs: None,
            recipient: Address::new_unique(),
            signatures_mutations: vec![],
            account_overrides: vec![],
            checks: vec![],
        }
    }
}

impl<'a> ExecuteBuilder<'a> {
    pub fn authority(mut self, authority: Keypair) -> Self {
        self.authorities
            .push(Authority::Signed(Box::new(authority)));
        self
    }

    pub fn unsigned_authority(mut self, authority: Address) -> Self {
        self.authorities.push(Authority::Unsigned(authority));
        self
    }

    pub fn payload_ixs(mut self, ixs: Vec<Instruction>) -> Self {
        self.payload_ixs = Some(ixs);
        self
    }

    pub fn mutate_signatures(
        mut self,
        mutation: impl FnOnce(&v1::Message, &mut Vec<AuthoritySignature>) + 'static,
    ) -> Self {
        self.signatures_mutations.push(Box::new(mutation));
        self
    }

    pub fn funded_account(mut self, address: Address) -> Self {
        self.account_overrides.push((address, funded_account()));
        self
    }

    pub fn check_err(mut self, error: impl Into<ProgramError>) -> Self {
        self.checks.push(Check::err(error.into()));
        self
    }

    pub fn execute(self) -> ExecuteResult {
        let Self {
            mollusk,
            authorities,
            payload_ixs,
            recipient,
            signatures_mutations,
            account_overrides,
            mut checks,
        } = self;

        let authorities = if authorities.is_empty() {
            vec![Authority::Signed(Box::new(Keypair::new()))]
        } else {
            authorities
        };
        let authority_pubkeys = authorities
            .iter()
            .map(Authority::pubkey)
            .collect::<Vec<_>>();
        let programmatic_signer = ProgrammaticSigner::derive_address(&id(), &authority_pubkeys[0]);
        let (nonce_address, initial_nonce_account) =
            initialize_nonce_account(&mollusk, &programmatic_signer);
        let expected_nonce = decode_state(&initial_nonce_account).nonce;

        let payload = payload_ixs.unwrap_or_else(|| {
            vec![transfer(
                &programmatic_signer,
                &recipient,
                DEFAULT_TRANSFER_LAMPORTS,
            )]
        });
        let message = execution_message(
            &id(),
            &nonce_address,
            &programmatic_signer,
            expected_nonce,
            &payload,
            &authority_pubkeys,
        )
        .unwrap();

        let signing_keypairs = authorities
            .iter()
            .filter_map(|authority| match authority {
                Authority::Signed(kp) => Some(kp.as_ref()),
                Authority::Unsigned(_) => None,
            })
            .collect::<Vec<_>>();
        let ix = if signatures_mutations.is_empty() {
            sign_and_execute(&message, &signing_keypairs).unwrap()
        } else {
            let mut signatures = sign_execution_message(&message, &signing_keypairs).unwrap();
            for mutation in signatures_mutations {
                mutation(&message, &mut signatures);
            }
            execute(&id(), signatures, vec![], &message)
        };

        let mut accounts_by_address = BTreeMap::from([
            (programmatic_signer, funded_account()),
            mollusk_svm::program::keyed_account_for_system_program(),
            mollusk.sysvars.keyed_account_for_slot_hashes_sysvar(),
            (
                id(),
                mollusk_svm::program::create_program_account_loader_v3(&id()),
            ),
            (nonce_address, initial_nonce_account),
        ]);
        accounts_by_address.extend(account_overrides);

        let accounts: Vec<(Address, Account)> = ix
            .accounts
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
            .collect();

        if checks.is_empty() {
            checks.push(Check::success());
        }

        let raw = mollusk.process_and_validate_instruction(&ix, &accounts, &checks);

        ExecuteResult {
            recipient,
            nonce_address,
            message,
            raw,
        }
    }
}

pub struct ExecuteResult {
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

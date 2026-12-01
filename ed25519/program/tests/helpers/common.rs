use {
    mollusk_svm::{Mollusk, result::Check},
    solana_account::Account,
    solana_address::Address,
    solana_rent::Rent,
    spl_ed25519_programmatic_signer_interface::id,
    spl_programmatic_signer_core::{instruction::initialize_nonce, state::Nonce},
};

pub fn init_mollusk() -> Mollusk {
    Mollusk::new(&id(), "spl_ed25519_programmatic_signer_program")
}

pub fn decode_state(account: &Account) -> Nonce {
    Nonce::view(&account.data).unwrap().clone()
}

pub fn initialize_nonce_account(mollusk: &Mollusk, authority: &Address) -> (Address, Account) {
    let nonce_address = Address::new_unique();
    let nonce_account = Account {
        lamports: Rent::default().minimum_balance(Nonce::LEN),
        data: vec![0; Nonce::LEN],
        owner: id(),
        ..Account::default()
    };
    let instruction = initialize_nonce(&id(), &nonce_address, authority);
    let result = mollusk.process_and_validate_instruction(
        &instruction,
        &[
            (nonce_address, nonce_account),
            (*authority, Account::default()),
            mollusk.sysvars.keyed_account_for_slot_hashes_sysvar(),
        ],
        &[Check::success()],
    );

    (
        nonce_address,
        result.get_account(&nonce_address).unwrap().clone(),
    )
}

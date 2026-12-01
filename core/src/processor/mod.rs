mod execute;
mod nonce;

use {
    crate::{error::Error, instruction::Instruction, scheme::SignatureScheme},
    execute::process_execute,
    nonce::{WithdrawAmount, process_initialize_nonce, process_withdraw_nonce},
    pinocchio::{AccountView, Address, ProgramResult},
};

/// Entrypoint processor for an SPL Programmatic Signer program implementing [`SignatureScheme`].
#[inline(always)]
pub fn process_instruction<S: SignatureScheme>(
    program_id: &Address,
    accounts: &mut [AccountView],
    instruction_data: &[u8],
) -> ProgramResult {
    match Instruction::<S::Signature>::try_from_bytes(instruction_data)? {
        Instruction::InitializeNonce => process_initialize_nonce(program_id, accounts),
        Instruction::WithdrawNonce { lamports } => {
            process_withdraw_nonce(program_id, accounts, WithdrawAmount::Lamports(lamports))
        }
        Instruction::CloseNonce => {
            process_withdraw_nonce(program_id, accounts, WithdrawAmount::All)
        }
        Instruction::Execute {
            signatures,
            relay_signers,
            header,
            expected_nonce,
            instructions,
        } => process_execute::<S>(
            program_id,
            accounts,
            header,
            expected_nonce,
            instructions,
            &signatures,
            &relay_signers,
        ),
        Instruction::ConsumeNonce => Err(Error::ConsumeNonceNotCallable.into()),
    }
}

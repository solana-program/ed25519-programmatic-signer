#![no_std]

#[cfg(feature = "client")]
extern crate alloc;

pub mod instruction;
#[cfg(feature = "client")]
pub mod signing;

solana_address::declare_id!("EdSigVfK1DkeMrjFNDMjwfQaJPhPTtX7jW8uPv3oKEgN");

#[cfg(feature = "codama")]
codama_macros::codama_program!(name = "ed25519ProgrammaticSigner");

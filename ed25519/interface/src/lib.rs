#![no_std]

#[cfg(feature = "client")]
extern crate alloc;

pub mod instruction;
#[cfg(feature = "client")]
pub mod signing;

solana_address::declare_id!("Ed255nx6SsXdu34c2k3tJV8qcitpg2CHbW1bmPNLpsDm");

#[cfg(feature = "codama")]
codama_macros::codama_program!(name = "ed25519ProgrammaticSigner");

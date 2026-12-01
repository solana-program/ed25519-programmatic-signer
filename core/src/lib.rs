#![no_std]

#[cfg_attr(feature = "program", macro_use)]
extern crate alloc;

pub mod error;
pub mod instruction;
pub mod pda;
pub mod state;

#[cfg(feature = "client")]
pub mod message;

#[cfg(feature = "program")]
mod processor;
#[cfg(feature = "program")]
pub mod scheme;

#[cfg(feature = "program")]
pub use processor::process_instruction;

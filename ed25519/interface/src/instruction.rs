#[cfg(feature = "codama")]
use codama_macros::codama;
use solana_signature::Signature;
pub use spl_programmatic_signer_core::instruction::{AccountIndex, is_allowed_self_instruction};

/// Ed25519 message signature from an authority in [`Instruction::Execute`].
#[cfg_attr(
    feature = "codama",
    codama(export(CodamaType)),
    codama(type = struct(
        field("account_index", number(u8)),
        field("signature", fixed_size(bytes, 64)),
    ))
)]
pub type AuthoritySignature =
    spl_programmatic_signer_core::instruction::AuthoritySignature<Signature>;

/// Instructions supported by the SPL Ed25519 Programmatic Signer program.
pub type Instruction = spl_programmatic_signer_core::instruction::Instruction<Signature>;

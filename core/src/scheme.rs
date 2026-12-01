use {
    solana_address::Address,
    solana_program_error::ProgramResult,
    wincode::{SchemaRead, config::DefaultConfig},
};

/// Signature scheme used by `process_instruction` to verify authority message signatures.
pub trait SignatureScheme {
    /// Message signature type verified by [`verify`](Self::verify).
    type Signature: for<'de> SchemaRead<'de, DefaultConfig, Dst = Self::Signature>;

    /// Verifies `signature` for `authority` over the serialized `v1::Message` bytes.
    fn verify(
        authority: &Address,
        signature: &Self::Signature,
        message_bytes: &[u8],
    ) -> ProgramResult;
}

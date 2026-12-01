use {
    pinocchio::{Address, ProgramResult},
    solana_hash::Hash,
    solana_sha256_hasher::hashv,
    spl_programmatic_signer_core::{error::Error, scheme::SignatureScheme},
};

pub struct MockScheme;

impl SignatureScheme for MockScheme {
    type Signature = Hash;

    /// Verifies a `Hash` signature equal to `SHA-256(authority || message_bytes)`.
    fn verify(
        authority: &Address,
        signature: &Self::Signature,
        message_bytes: &[u8],
    ) -> ProgramResult {
        let expected = hashv(&[authority.as_ref(), message_bytes]);
        (expected == *signature)
            .then_some(())
            .ok_or_else(|| Error::InvalidSignature.into())
    }
}

use {
    pinocchio::{Address, ProgramResult},
    solana_signature::Signature,
    spl_programmatic_signer_core::{error::Error, scheme::SignatureScheme},
};

/// Ed25519 [`SignatureScheme`] that verifies Ed25519 message signatures with strict canonical
/// checks via `brine-ed25519`.
pub struct Ed25519;

impl SignatureScheme for Ed25519 {
    type Signature = Signature;

    fn verify(
        authority: &Address,
        signature: &Self::Signature,
        message_bytes: &[u8],
    ) -> ProgramResult {
        brine_ed25519::verify_strict(authority, signature.as_array(), &[message_bytes])
            .map_err(|_| Error::InvalidSignature.into())
    }
}

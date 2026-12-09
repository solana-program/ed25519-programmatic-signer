use {
    pinocchio::{AccountView, ProgramResult},
    solana_signature::Signature,
    spl_programmatic_signer_core::{error::Error, scheme::SignatureScheme},
};

/// Ed25519 [`SignatureScheme`] that verifies Ed25519 message signatures with strict canonical
/// checks via `brine-ed25519`.
pub struct Ed25519;

impl SignatureScheme for Ed25519 {
    type Signature = Signature;

    fn verify(
        authority: &AccountView,
        signature: &Self::Signature,
        message_bytes: &[u8],
    ) -> ProgramResult {
        // The Ed25519 public key is the authority's address, so the account itself is not read
        brine_ed25519::verify_strict(authority.address(), signature.as_array(), &[message_bytes])
            .map_err(|_| Error::InvalidSignature.into())
    }
}

use {
    pinocchio::{Address, ProgramResult},
    spl_programmatic_signer_core::scheme::SignatureScheme,
};

pub struct UnimplementedScheme;

impl SignatureScheme for UnimplementedScheme {
    type Signature = ();

    fn verify(
        _authority: &Address,
        _signature: &Self::Signature,
        _message_bytes: &[u8],
    ) -> ProgramResult {
        unimplemented!()
    }
}

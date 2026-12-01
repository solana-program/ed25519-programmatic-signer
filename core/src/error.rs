#[cfg(feature = "codama")]
use codama_macros::CodamaErrors;
use {core::fmt, solana_program_error::ProgramError};

/// Errors that may be returned by an SPL Programmatic Signer program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
#[cfg_attr(feature = "codama", derive(CodamaErrors))]
pub enum Error {
    /// The nonce account is uninitialized or malformed.
    #[cfg_attr(
        feature = "codama",
        codama(error(message = "The nonce account is uninitialized or malformed"))
    )]
    InvalidNonceAccount = 0,
    /// The stored authority does not match the passed authority account.
    #[cfg_attr(
        feature = "codama",
        codama(error(
            message = "The stored authority does not match the passed authority account"
        ))
    )]
    AuthorityMismatch = 1,
    /// The stored nonce does not match the nonce supplied by the caller.
    #[cfg_attr(
        feature = "codama",
        codama(error(
            message = "The stored nonce does not match the nonce supplied by the caller"
        ))
    )]
    NonceMismatch = 2,
    /// A nonce account cannot be closed during the same slot it was initialized in.
    #[cfg_attr(
        feature = "codama",
        codama(error(
            message = "A nonce account cannot be closed during the same slot it was initialized in"
        ))
    )]
    CloseSameSlot = 3,
    /// The nonce consumption marker instruction cannot be invoked directly.
    #[cfg_attr(
        feature = "codama",
        codama(error(
            message = "The nonce consumption marker instruction cannot be invoked directly"
        ))
    )]
    ConsumeNonceNotCallable = 4,
    /// The execution message failed validation or contains duplicate keys.
    #[cfg_attr(
        feature = "codama",
        codama(error(
            message = "The execution message failed validation or contains duplicate keys"
        ))
    )]
    InvalidMessage = 5,
    /// The first instruction of the execution message is not a valid nonce consumption marker.
    #[cfg_attr(
        feature = "codama",
        codama(error(
            message = "The first instruction of the execution message is not a valid nonce \
                       consumption marker"
        ))
    )]
    InvalidConsumeNonceInstruction = 6,
    /// The execution message contains a disallowed self-invocation of the signer program.
    #[cfg_attr(
        feature = "codama",
        codama(error(
            message = "The execution message contains a disallowed self-invocation of the signer \
                       program"
        ))
    )]
    DisallowedSelfInvocation = 7,
    /// An authority signature or relay signer references an out-of-range or duplicate account index.
    #[cfg_attr(
        feature = "codama",
        codama(
            error(
                message = "An authority signature or relay signer references an out-of-range or \
                           duplicate account index"
            )
        )
    )]
    InvalidAccountIndex = 8,
    /// An authority signature failed verification.
    #[cfg_attr(
        feature = "codama",
        codama(error(message = "An authority signature failed verification"))
    )]
    InvalidSignature = 9,
}

impl From<Error> for ProgramError {
    fn from(error: Error) -> Self {
        ProgramError::Custom(error as u32)
    }
}

/// Errors returned when decoding nonce account data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The account data is correctly sized but contains the all-zero, uninitialized state.
    Uninitialized,
    /// The account data is malformed or contains trailing bytes.
    InvalidData,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uninitialized => formatter.write_str(
                "The account data is correctly sized but contains the all-zero, uninitialized \
                 state.",
            ),
            Self::InvalidData => {
                formatter.write_str("The account data is malformed or contains trailing bytes.")
            }
        }
    }
}

impl core::error::Error for DecodeError {}

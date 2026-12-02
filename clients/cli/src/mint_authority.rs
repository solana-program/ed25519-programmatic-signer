//! The authorities of a Token or Token-2022 mint, including those of Token-2022 extensions.

use {
    anyhow::{Context, Result},
    clap::ValueEnum,
    solana_address::Address,
    spl_token_2022_interface::{
        extension::{
            BaseStateWithExtensions, ExtensionType, StateWithExtensions,
            confidential_transfer::ConfidentialTransferMint,
            confidential_transfer_fee::ConfidentialTransferFeeConfig,
            group_member_pointer::GroupMemberPointer, group_pointer::GroupPointer,
            interest_bearing_mint::InterestBearingConfig, metadata_pointer::MetadataPointer,
            mint_close_authority::MintCloseAuthority, pausable::PausableConfig,
            permanent_delegate::PermanentDelegate, permissioned_burn::PermissionedBurnConfig,
            scaled_ui_amount::ScaledUiAmountConfig, transfer_fee::TransferFeeConfig,
            transfer_hook::TransferHook,
        },
        instruction::AuthorityType as TokenAuthorityType,
        state::Mint,
    },
    spl_token_group_interface::state::TokenGroup,
    spl_token_metadata_interface::state::TokenMetadata,
    std::collections::BTreeMap,
};

/// An authority of a mint. All but `Mint` and `Freeze` belong to a Token-2022 extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub(crate) enum AuthorityType {
    Mint,
    Freeze,
    TransferFeeConfig,
    WithheldWithdraw,
    CloseMint,
    InterestRate,
    PermanentDelegate,
    ConfidentialTransferMint,
    TransferHookProgramId,
    ConfidentialTransferFeeConfig,
    MetadataPointer,
    GroupPointer,
    GroupMemberPointer,
    ScaledUiAmount,
    Pause,
    PermissionedBurn,
    /// The update authority of token metadata stored in the mint.
    MetadataUpdate,
    /// The update authority of a token group stored in the mint.
    GroupUpdate,
}

impl AuthorityType {
    /// The name of this authority type, as accepted by `--authority-type`.
    pub(crate) fn name(self) -> &'static str {
        self.to_possible_value()
            .expect("no AuthorityType variant is skipped")
            .get_name()
    }

    /// The Token-2022 extension holding this authority. `None` for the mint and freeze
    /// authorities, which every mint has.
    pub(crate) fn extension(self) -> Option<ExtensionType> {
        match self {
            Self::Mint | Self::Freeze => None,
            Self::TransferFeeConfig | Self::WithheldWithdraw => {
                Some(ExtensionType::TransferFeeConfig)
            }
            Self::CloseMint => Some(ExtensionType::MintCloseAuthority),
            Self::InterestRate => Some(ExtensionType::InterestBearingConfig),
            Self::PermanentDelegate => Some(ExtensionType::PermanentDelegate),
            Self::ConfidentialTransferMint => Some(ExtensionType::ConfidentialTransferMint),
            Self::TransferHookProgramId => Some(ExtensionType::TransferHook),
            Self::ConfidentialTransferFeeConfig => {
                Some(ExtensionType::ConfidentialTransferFeeConfig)
            }
            Self::MetadataPointer => Some(ExtensionType::MetadataPointer),
            Self::GroupPointer => Some(ExtensionType::GroupPointer),
            Self::GroupMemberPointer => Some(ExtensionType::GroupMemberPointer),
            Self::ScaledUiAmount => Some(ExtensionType::ScaledUiAmount),
            Self::Pause => Some(ExtensionType::Pausable),
            Self::PermissionedBurn => Some(ExtensionType::PermissionedBurn),
            Self::MetadataUpdate => Some(ExtensionType::TokenMetadata),
            Self::GroupUpdate => Some(ExtensionType::TokenGroup),
        }
    }

    /// The `SetAuthority` authority type that changes this authority. `None` for the metadata and
    /// group update authorities, which have their own instructions.
    pub(crate) fn token_authority_type(self) -> Option<TokenAuthorityType> {
        Some(match self {
            Self::Mint => TokenAuthorityType::MintTokens,
            Self::Freeze => TokenAuthorityType::FreezeAccount,
            Self::TransferFeeConfig => TokenAuthorityType::TransferFeeConfig,
            Self::WithheldWithdraw => TokenAuthorityType::WithheldWithdraw,
            Self::CloseMint => TokenAuthorityType::CloseMint,
            Self::InterestRate => TokenAuthorityType::InterestRate,
            Self::PermanentDelegate => TokenAuthorityType::PermanentDelegate,
            Self::ConfidentialTransferMint => TokenAuthorityType::ConfidentialTransferMint,
            Self::TransferHookProgramId => TokenAuthorityType::TransferHookProgramId,
            Self::ConfidentialTransferFeeConfig => {
                TokenAuthorityType::ConfidentialTransferFeeConfig
            }
            Self::MetadataPointer => TokenAuthorityType::MetadataPointer,
            Self::GroupPointer => TokenAuthorityType::GroupPointer,
            Self::GroupMemberPointer => TokenAuthorityType::GroupMemberPointer,
            Self::ScaledUiAmount => TokenAuthorityType::ScaledUiAmount,
            Self::Pause => TokenAuthorityType::Pause,
            Self::PermissionedBurn => TokenAuthorityType::PermissionedBurn,
            Self::MetadataUpdate | Self::GroupUpdate => return None,
        })
    }
}

/// Every authority a mint has, keyed by type: its mint and freeze authorities, and the
/// authorities of its Token-2022 extensions. An authority is `None` if it is not set. Authorities
/// of extensions the mint lacks are left out. Works for both Token and Token-2022 mints. Fails if
/// the data is not a mint or any of its extensions is malformed.
pub(crate) fn authorities(data: &[u8]) -> Result<BTreeMap<AuthorityType, Option<Address>>> {
    let state = StateWithExtensions::<Mint>::unpack(data)?;
    let mut authorities = BTreeMap::from([
        (AuthorityType::Mint, state.base.mint_authority.into()),
        (AuthorityType::Freeze, state.base.freeze_authority.into()),
    ]);
    // Only read extensions the mint has: Token-2022 can't tell a missing extension from a
    // malformed one when reading it.
    let extension_types = state
        .get_extension_types()
        .context("malformed mint extensions")?;
    for extension_type in extension_types {
        let extension_authorities = || -> Result<Vec<(AuthorityType, Option<Address>)>> {
            Ok(match extension_type {
                ExtensionType::TransferFeeConfig => {
                    let extension = state.get_extension::<TransferFeeConfig>()?;
                    vec![
                        (
                            AuthorityType::TransferFeeConfig,
                            extension.transfer_fee_config_authority.into(),
                        ),
                        (
                            AuthorityType::WithheldWithdraw,
                            extension.withdraw_withheld_authority.into(),
                        ),
                    ]
                }
                ExtensionType::MintCloseAuthority => vec![(
                    AuthorityType::CloseMint,
                    state
                        .get_extension::<MintCloseAuthority>()?
                        .close_authority
                        .into(),
                )],
                ExtensionType::InterestBearingConfig => vec![(
                    AuthorityType::InterestRate,
                    state
                        .get_extension::<InterestBearingConfig>()?
                        .rate_authority
                        .into(),
                )],
                ExtensionType::PermanentDelegate => vec![(
                    AuthorityType::PermanentDelegate,
                    state.get_extension::<PermanentDelegate>()?.delegate.into(),
                )],
                ExtensionType::ConfidentialTransferMint => vec![(
                    AuthorityType::ConfidentialTransferMint,
                    state
                        .get_extension::<ConfidentialTransferMint>()?
                        .authority
                        .into(),
                )],
                ExtensionType::TransferHook => vec![(
                    AuthorityType::TransferHookProgramId,
                    state.get_extension::<TransferHook>()?.authority.into(),
                )],
                ExtensionType::ConfidentialTransferFeeConfig => vec![(
                    AuthorityType::ConfidentialTransferFeeConfig,
                    state
                        .get_extension::<ConfidentialTransferFeeConfig>()?
                        .authority
                        .into(),
                )],
                ExtensionType::MetadataPointer => vec![(
                    AuthorityType::MetadataPointer,
                    state.get_extension::<MetadataPointer>()?.authority.into(),
                )],
                ExtensionType::GroupPointer => vec![(
                    AuthorityType::GroupPointer,
                    state.get_extension::<GroupPointer>()?.authority.into(),
                )],
                ExtensionType::GroupMemberPointer => vec![(
                    AuthorityType::GroupMemberPointer,
                    state
                        .get_extension::<GroupMemberPointer>()?
                        .authority
                        .into(),
                )],
                ExtensionType::ScaledUiAmount => vec![(
                    AuthorityType::ScaledUiAmount,
                    state
                        .get_extension::<ScaledUiAmountConfig>()?
                        .authority
                        .into(),
                )],
                ExtensionType::Pausable => vec![(
                    AuthorityType::Pause,
                    state.get_extension::<PausableConfig>()?.authority.into(),
                )],
                ExtensionType::PermissionedBurn => vec![(
                    AuthorityType::PermissionedBurn,
                    state
                        .get_extension::<PermissionedBurnConfig>()?
                        .authority
                        .into(),
                )],
                ExtensionType::TokenMetadata => vec![(
                    AuthorityType::MetadataUpdate,
                    state
                        .get_variable_len_extension::<TokenMetadata>()?
                        .update_authority
                        .into(),
                )],
                ExtensionType::TokenGroup => vec![(
                    AuthorityType::GroupUpdate,
                    state.get_extension::<TokenGroup>()?.update_authority.into(),
                )],
                // Extensions without an authority.
                _ => vec![],
            })
        };
        authorities.extend(
            extension_authorities()
                .with_context(|| format!("malformed {extension_type:?} extension"))?,
        );
    }
    Ok(authorities)
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        spl_token_2022_interface::extension::{BaseStateWithExtensionsMut, StateWithExtensionsMut},
    };

    const MINT_AUTHORITY: Address = Address::new_from_array([1; 32]);
    const CLOSE_AUTHORITY: Address = Address::new_from_array([2; 32]);

    /// A Token-2022 mint whose only extension is a `MintCloseAuthority` held by `CLOSE_AUTHORITY`.
    fn mint_with_close_authority() -> Vec<u8> {
        let mut data = vec![
            0;
            ExtensionType::try_calculate_account_len::<Mint>(&[
                ExtensionType::MintCloseAuthority
            ])
            .unwrap()
        ];
        let mut state = StateWithExtensionsMut::<Mint>::unpack_uninitialized(&mut data).unwrap();
        state.base = Mint {
            mint_authority: Some(MINT_AUTHORITY).into(),
            is_initialized: true,
            ..Mint::default()
        };
        state.pack_base();
        state.init_account_type().unwrap();
        state
            .init_extension::<MintCloseAuthority>(true)
            .unwrap()
            .close_authority = Some(CLOSE_AUTHORITY).try_into().unwrap();
        data
    }

    #[test]
    fn reads_present_extension_authorities() {
        let authorities = authorities(&mint_with_close_authority()).unwrap();
        assert_eq!(
            authorities,
            BTreeMap::from([
                (AuthorityType::Mint, Some(MINT_AUTHORITY)),
                (AuthorityType::Freeze, None),
                (AuthorityType::CloseMint, Some(CLOSE_AUTHORITY)),
            ])
        );
    }

    /// Offset of the first TLV entry's length: after the mint padded to a token account's length
    /// (165), the account type byte, and the 2-byte extension type.
    const LENGTH_OFFSET: usize = 165 + 1 + 2;

    #[test]
    fn rejects_malformed_extension_layout() {
        let mut data = mint_with_close_authority();
        // The next TLV entry would start inside the close authority's value.
        data[LENGTH_OFFSET..LENGTH_OFFSET + 2].copy_from_slice(&1u16.to_le_bytes());
        let error = authorities(&data).unwrap_err();
        assert!(
            error.to_string().contains("malformed mint extensions"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn rejects_malformed_extension() {
        let mut data = mint_with_close_authority();
        // A well-formed layout, but the `MintCloseAuthority` value is empty.
        data[LENGTH_OFFSET..LENGTH_OFFSET + 2].copy_from_slice(&0u16.to_le_bytes());
        data[LENGTH_OFFSET + 2..].fill(0);
        let error = authorities(&data).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("malformed MintCloseAuthority extension"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn rejects_non_mint() {
        assert!(authorities(&[0; 10]).is_err());
    }
}

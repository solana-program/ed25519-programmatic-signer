use {
    crate::output::OutputFormat,
    anyhow::{Result, ensure},
    clap::Args,
    serde::Serialize,
    solana_address::Address,
    spl_programmatic_signer_core::pda::ProgrammaticSigner,
    std::fmt,
};

#[derive(Debug, Args)]
pub(crate) struct AddressCommand {
    /// Cold authority address used to derive the programmatic signer.
    pub(crate) authority: Address,
}

pub(crate) fn run(command: AddressCommand, output: OutputFormat) -> Result<String> {
    ensure!(
        command.authority.is_on_curve(),
        "authority {} is not an on-curve address. Pass the authority pubkey, not its programmatic \
         signer",
        command.authority
    );
    let signer_program = spl_ed25519_programmatic_signer_interface::id();
    let programmatic_signer =
        ProgrammaticSigner::derive_address(&signer_program, &command.authority);
    output.render(&AddressOutput {
        authority: command.authority.to_string(),
        programmatic_signer: programmatic_signer.to_string(),
        signer_program: signer_program.to_string(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AddressOutput {
    authority: String,
    programmatic_signer: String,
    signer_program: String,
}

impl fmt::Display for AddressOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.programmatic_signer.fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use {super::*, serde_json::Value};

    #[test]
    fn derives_programmatic_signer_display_and_json() {
        let authority = Address::new_from_array([1; 32]);
        assert!(authority.is_on_curve());
        let expected = ProgrammaticSigner::derive_address(
            &spl_ed25519_programmatic_signer_interface::id(),
            &authority,
        );

        let display = run(AddressCommand { authority }, OutputFormat::Display).unwrap();
        assert_eq!(display, expected.to_string());

        let json = run(AddressCommand { authority }, OutputFormat::JsonCompact).unwrap();
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "authority": authority.to_string(),
                "programmaticSigner": expected.to_string(),
                "signerProgram": spl_ed25519_programmatic_signer_interface::id().to_string(),
            })
        );
    }

    #[test]
    fn rejects_off_curve_authority() {
        let authority = Address::new_from_array([1; 32]);
        let pda = ProgrammaticSigner::derive_address(
            &spl_ed25519_programmatic_signer_interface::id(),
            &authority,
        );
        assert!(!pda.is_on_curve());
        let error = run(AddressCommand { authority: pda }, OutputFormat::Display).unwrap_err();
        assert!(
            error.to_string().contains("is not an on-curve address"),
            "{error}"
        );
    }
}

# Ed25519 Programmatic Signer

Long-lived authorizations for Solana. Sign now, submit later.

Solana's blockhash expiration window can make offline signing and collecting multiple approvals difficult. Programmatic
Signer lets authorities sign long-lived messages off-chain, which a relayer can submit later. The program verifies the
signatures, advances a nonce to prevent replays, and invokes the approved instructions via CPI with signer privilege
granted to PDAs derived from the authority's keys. These PDAs hold funds or serve as authorities for token, stake, and
other accounts.

> [!WARNING]
> Deployed on Devnet only and not yet fully audited. The crates on crates.io are name placeholders and the npm package
> is not yet published.

- **Ed25519 Programmatic Signer:** `EdSigVfK1DkeMrjFNDMjwfQaJPhPTtX7jW8uPv3oKEgN`

## Documentation

See the [Programmatic Signer documentation](https://www.solana-program.com/docs/programmatic-signer) for setup, usage,
migration, and client guides.

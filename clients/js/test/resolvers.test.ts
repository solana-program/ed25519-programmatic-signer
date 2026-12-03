import { LOADER_V3_PROGRAM_ADDRESS } from '@solana-program/loader-v3';
import {
    AccountRole,
    createNoopSigner,
    getAddressDecoder,
    getAddressEncoder,
    type Address,
    type HasAddress,
} from '@solana/kit';
import { describe, expect, it } from 'vitest';

import {
    ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS,
    Ed25519ProgrammaticSignerInstruction,
    getAuthoritySignatureCodec,
    getExecuteInstruction,
    identifyEd25519ProgrammaticSignerInstruction,
    parseExecuteInstruction,
} from '../src';

const addressDecoder = getAddressDecoder();
const addressEncoder = getAddressEncoder();
const getTestAddress = (byte: number) => addressDecoder.decode(new Uint8Array(32).fill(byte));

const EXPECTED_NONCE = getTestAddress(10);
const TEST_ACCOUNTS = {
    pdaSigner: getTestAddress(11),
    coldAuthority: getTestAddress(12),
    nonceAccount: getTestAddress(13),
    invokedProgram: getTestAddress(14),
    writable: getTestAddress(15),
    readonly: getTestAddress(16),
    signerProgram: ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS,
} as const;
const DEFAULT_KEYS: readonly Address[] = [
    TEST_ACCOUNTS.pdaSigner,
    TEST_ACCOUNTS.coldAuthority,
    TEST_ACCOUNTS.nonceAccount,
    TEST_ACCOUNTS.invokedProgram,
    TEST_ACCOUNTS.writable,
    TEST_ACCOUNTS.readonly,
    TEST_ACCOUNTS.signerProgram,
];

const getExecuteAccounts = (
    config: Readonly<{
        accountKeys?: readonly (Address | HasAddress)[];
        includeLoader?: boolean;
        payloadAccounts?: readonly number[];
        programIdIndexes?: readonly number[];
        relaySigners?: readonly number[];
    }> = {},
) => {
    const accountKeys =
        config.accountKeys ??
        DEFAULT_KEYS.map((key, index) => (config.includeLoader && index === 5 ? LOADER_V3_PROGRAM_ADDRESS : key));
    const programIdIndexes = config.programIdIndexes ?? [3];
    const payloadAccounts = config.payloadAccounts ?? [0, 4, 5];
    const instruction = getExecuteInstruction({
        accountKeys: [...accountKeys],
        expectedNonce: EXPECTED_NONCE,
        header: {
            numReadonlySignedAccounts: 1,
            numReadonlyUnsignedAccounts: 2,
            numRequiredSignatures: 2,
        },
        instructions: [
            { accounts: [0, 2], data: new Uint8Array([4]), programIdIndex: 6 },
            ...programIdIndexes.map(programIdIndex => ({
                accounts: [...payloadAccounts],
                data: new Uint8Array([7]),
                programIdIndex,
            })),
        ],
        relaySigners: [...(config.relaySigners ?? [])],
        signatures: [{ accountIndex: 1, signature: { __kind: 'Ed25519', fields: [new Uint8Array(64)] } }],
    });
    expect(instruction.programAddress).toBe(ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS);
    return instruction.accounts;
};

describe('execute remaining account resolver', () => {
    it('resolves account order and writable roles without marking relay signers', () => {
        expect(getExecuteAccounts()).toEqual([
            { address: TEST_ACCOUNTS.pdaSigner, role: AccountRole.WRITABLE },
            { address: TEST_ACCOUNTS.coldAuthority, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.nonceAccount, role: AccountRole.WRITABLE },
            { address: TEST_ACCOUNTS.invokedProgram, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.writable, role: AccountRole.WRITABLE },
            { address: TEST_ACCOUNTS.readonly, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.signerProgram, role: AccountRole.READONLY },
        ]);
    });

    it('marks writable and readonly relaySigners as outer transaction signers', () => {
        const accounts = getExecuteAccounts({ relaySigners: [0, 1] });
        expect(accounts.slice(0, 2)).toEqual([
            { address: TEST_ACCOUNTS.pdaSigner, role: AccountRole.WRITABLE_SIGNER },
            { address: TEST_ACCOUNTS.coldAuthority, role: AccountRole.READONLY_SIGNER },
        ]);
    });

    it('preserves TransactionSigner objects for relaySigners and strips them for non-relay signers', () => {
        const pdaNoopSigner = createNoopSigner(TEST_ACCOUNTS.pdaSigner);
        const coldNoopSigner = createNoopSigner(TEST_ACCOUNTS.coldAuthority);
        const accounts = getExecuteAccounts({
            accountKeys: [pdaNoopSigner, coldNoopSigner, ...DEFAULT_KEYS.slice(2)],
            relaySigners: [1],
        });

        expect(accounts[0]).toEqual({ address: TEST_ACCOUNTS.pdaSigner, role: AccountRole.WRITABLE });
        expect(accounts[1]).toEqual({
            address: TEST_ACCOUNTS.coldAuthority,
            role: AccountRole.READONLY_SIGNER,
            signer: coldNoopSigner,
        });
    });

    it('downgrades writable accounts unused by ConsumeNonce nonce slot or payload instructions', () => {
        // Cancellation message: only ConsumeNonce at instructions[0] with no payload instructions
        const accounts = getExecuteAccounts({ programIdIndexes: [] });
        expect(accounts).toEqual([
            { address: TEST_ACCOUNTS.pdaSigner, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.coldAuthority, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.nonceAccount, role: AccountRole.WRITABLE },
            { address: TEST_ACCOUNTS.invokedProgram, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.writable, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.readonly, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.signerProgram, role: AccountRole.READONLY },
        ]);
    });

    it('keeps an invoked program writable when loader v3 is present and payload uses it', () => {
        const accounts = getExecuteAccounts({
            includeLoader: true,
            payloadAccounts: [0, 3, 4, 5],
        });
        expect(accounts.slice(3, 6)).toEqual([
            { address: TEST_ACCOUNTS.invokedProgram, role: AccountRole.WRITABLE },
            { address: TEST_ACCOUNTS.writable, role: AccountRole.WRITABLE },
            { address: LOADER_V3_PROGRAM_ADDRESS, role: AccountRole.READONLY },
        ]);
    });

    it('demotes every program account used by multiple instructions', () => {
        const accounts = getExecuteAccounts({ programIdIndexes: [4, 3] });
        expect(accounts.slice(3, 5)).toEqual([
            { address: TEST_ACCOUNTS.invokedProgram, role: AccountRole.READONLY },
            { address: TEST_ACCOUNTS.writable, role: AccountRole.READONLY },
        ]);
    });

    it.each([
        [
            'numRequiredSignatures exceeds accounts',
            { numReadonlySignedAccounts: 0, numReadonlyUnsignedAccounts: 1, numRequiredSignatures: 2 },
        ],
        [
            'numRequiredSignatures is zero',
            { numReadonlySignedAccounts: 0, numReadonlyUnsignedAccounts: 0, numRequiredSignatures: 0 },
        ],
        [
            'all signers readonly',
            { numReadonlySignedAccounts: 1, numReadonlyUnsignedAccounts: 0, numRequiredSignatures: 1 },
        ],
        [
            'signed plus readonly unsigned exceeds accounts',
            { numReadonlySignedAccounts: 0, numReadonlyUnsignedAccounts: 1, numRequiredSignatures: 1 },
        ],
        [
            'negative header count',
            { numReadonlySignedAccounts: -1, numReadonlyUnsignedAccounts: 0, numRequiredSignatures: 1 },
        ],
    ])('rejects invalid header counts: %s', (_label, header) => {
        expect(() =>
            getExecuteInstruction({
                accountKeys: [TEST_ACCOUNTS.pdaSigner],
                expectedNonce: EXPECTED_NONCE,
                header,
                instructions: [],
                relaySigners: [],
                signatures: [],
            }),
        ).toThrow('Invalid message header for the supplied account keys');
    });

    it.each([
        ['unsigned account index', [2], 'Invalid relay signer index 2 for the supplied message header'],
        ['negative index', [-1], 'Invalid relay signer index -1 for the supplied message header'],
        ['non-integer index', [0.5], 'Invalid relay signer index 0.5 for the supplied message header'],
        ['duplicate index', [1, 1], 'Duplicate relay signer index 1'],
    ])('rejects invalid relaySigners: %s', (_label, relaySigners, expectedError) => {
        expect(() => getExecuteAccounts({ relaySigners })).toThrow(expectedError);
    });

    it('rejects out-of-range instruction program and account indices', () => {
        expect(() => getExecuteAccounts({ programIdIndexes: [7] })).toThrow(
            'Invalid programIdIndex 7 for the supplied account keys',
        );
        expect(() => getExecuteAccounts({ payloadAccounts: [0, 9] })).toThrow(
            'Invalid instruction account index 9 for the supplied account keys',
        );
    });
});

describe('execute wire format', () => {
    it('encodes AuthoritySignature with accountIndex and tagged 64-byte Ed25519 signature', () => {
        const codec = getAuthoritySignatureCodec();
        const sigA = { __kind: 'Ed25519' as const, fields: [new Uint8Array(64).fill(3)] as const };

        const encoded = codec.encode({ accountIndex: 2, signature: sigA });
        expect(encoded.length).toBe(66);
        expect(encoded[0]).toBe(2);
        expect(encoded[1]).toBe(0);
        expect(codec.decode(encoded)).toEqual({ accountIndex: 2, signature: sigA });
    });

    it('matches the Rust Execute wire format including ShortU16 lengths', () => {
        const sigBytes = new Uint8Array(64).fill(9);
        const sig = { __kind: 'Ed25519' as const, fields: [sigBytes] as const };
        const largeData = new Uint8Array(130).fill(0xab);
        const expectedNonceBytes = addressEncoder.encode(EXPECTED_NONCE);

        const instruction = getExecuteInstruction({
            accountKeys: [...DEFAULT_KEYS],
            expectedNonce: EXPECTED_NONCE,
            header: {
                numReadonlySignedAccounts: 1,
                numReadonlyUnsignedAccounts: 2,
                numRequiredSignatures: 2,
            },
            instructions: [
                { accounts: [0, 2], data: new Uint8Array([4]), programIdIndex: 6 },
                { accounts: [0, 4], data: largeData, programIdIndex: 3 },
            ],
            relaySigners: [1],
            signatures: [{ accountIndex: 1, signature: sig }],
        });

        const expectedBytes = new Uint8Array([
            3, // Execute discriminator
            1, // signatures len (u8)
            1, // signatures[0].accountIndex
            0, // signatures[0].signature scheme tag (Ed25519)
            ...sigBytes,
            1, // relaySigners len (u8)
            1, // relaySigners[0]
            2, // header.numRequiredSignatures
            1, // header.numReadonlySignedAccounts
            2, // header.numReadonlyUnsignedAccounts
            ...expectedNonceBytes,
            2, // instructions len (u8)
            6, // instructions[0].programIdIndex
            2, // instructions[0].accounts len (ShortU16 < 128)
            0,
            2,
            1, // instructions[0].data len (ShortU16 < 128)
            4,
            3, // instructions[1].programIdIndex
            2, // instructions[1].accounts len (ShortU16 < 128)
            0,
            4,
            0x82,
            0x01, // instructions[1].data len = 130 (ShortU16 >= 128)
            ...largeData,
        ]);

        expect(instruction.data).toEqual(expectedBytes);
        expect(identifyEd25519ProgrammaticSignerInstruction(instruction.data)).toBe(
            Ed25519ProgrammaticSignerInstruction.Execute,
        );
        expect(parseExecuteInstruction(instruction).data).toEqual({
            discriminator: 3,
            expectedNonce: EXPECTED_NONCE,
            header: {
                numReadonlySignedAccounts: 1,
                numReadonlyUnsignedAccounts: 2,
                numRequiredSignatures: 2,
            },
            instructions: [
                { accounts: [0, 2], data: new Uint8Array([4]), programIdIndex: 6 },
                { accounts: [0, 4], data: largeData, programIdIndex: 3 },
            ],
            relaySigners: [1],
            signatures: [{ accountIndex: 1, signature: sig }],
        });
    });
});

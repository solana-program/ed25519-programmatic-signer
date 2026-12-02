import { AccountRole, address as toAddress, createNoopSigner, getAddressDecoder, type AccountMeta } from '@solana/kit';
import { describe, expect, it } from 'vitest';

import {
    ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS,
    Ed25519ProgrammaticSignerInstruction,
    getCloseNonceInstruction,
    getCloseNonceInstructionDataCodec,
    getConsumeNonceInstruction,
    getConsumeNonceInstructionDataCodec,
    getInitializeNonceInstruction,
    getInitializeNonceInstructionDataCodec,
    getNonceSize,
    getWithdrawNonceInstruction,
    getWithdrawNonceInstructionDataCodec,
    identifyEd25519ProgrammaticSignerInstruction,
    parseCloseNonceInstruction,
    parseConsumeNonceInstruction,
    parseInitializeNonceInstruction,
    parseWithdrawNonceInstruction,
} from '../src';

const accountRoles = (instruction: Readonly<{ accounts: readonly AccountMeta[] }>) =>
    instruction.accounts.map(({ address, role }) => ({ address, role }));

describe('nonce instructions', () => {
    it('exports the fixed 72-byte Nonce account size', () => {
        expect(getNonceSize()).toBe(72);
    });

    it.each([
        [
            'initializeNonce',
            getInitializeNonceInstructionDataCodec().encode({}),
            getInitializeNonceInstructionDataCodec().decode(new Uint8Array([0])),
            [0],
            { discriminator: 0 },
            Ed25519ProgrammaticSignerInstruction.InitializeNonce,
        ],
        [
            'withdrawNonce',
            getWithdrawNonceInstructionDataCodec().encode({ lamports: 0x0807060504030201n }),
            getWithdrawNonceInstructionDataCodec().decode(new Uint8Array([1, 1, 2, 3, 4, 5, 6, 7, 8])),
            [1, 1, 2, 3, 4, 5, 6, 7, 8],
            { discriminator: 1, lamports: 0x0807060504030201n },
            Ed25519ProgrammaticSignerInstruction.WithdrawNonce,
        ],
        [
            'closeNonce',
            getCloseNonceInstructionDataCodec().encode({}),
            getCloseNonceInstructionDataCodec().decode(new Uint8Array([2])),
            [2],
            { discriminator: 2 },
            Ed25519ProgrammaticSignerInstruction.CloseNonce,
        ],
        [
            'consumeNonce',
            getConsumeNonceInstructionDataCodec().encode({}),
            getConsumeNonceInstructionDataCodec().decode(new Uint8Array([4])),
            [4],
            { discriminator: 4 },
            Ed25519ProgrammaticSignerInstruction.ConsumeNonce,
        ],
    ])('matches the Rust wire format for %s', (_name, bytes, decoded, expectedBytes, expectedData, expectedKind) => {
        expect(Array.from(bytes)).toEqual(expectedBytes);
        expect(decoded).toEqual(expectedData);
        expect(identifyEd25519ProgrammaticSignerInstruction(bytes)).toBe(expectedKind);
    });

    it('builds account roles for initializeNonce, consumeNonce, withdrawNonce, and closeNonce', () => {
        const decoder = getAddressDecoder();
        const authority = createNoopSigner(decoder.decode(new Uint8Array(32).fill(1)));
        const nonceAccount = decoder.decode(new Uint8Array(32).fill(2));
        const destination = decoder.decode(new Uint8Array(32).fill(3));

        const initialize = getInitializeNonceInstruction({ authority: authority.address, nonceAccount });
        expect(initialize.programAddress).toBe(ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS);
        expect(accountRoles(initialize)).toEqual([
            { address: nonceAccount, role: AccountRole.WRITABLE },
            { address: authority.address, role: AccountRole.READONLY },
            { address: toAddress('SysvarS1otHashes111111111111111111111111111'), role: AccountRole.READONLY },
        ]);
        expect(parseInitializeNonceInstruction(initialize).data).toEqual({ discriminator: 0 });

        const consume = getConsumeNonceInstruction({ authority, nonceAccount });
        expect(consume.programAddress).toBe(ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS);
        expect(accountRoles(consume)).toEqual([
            { address: authority.address, role: AccountRole.READONLY_SIGNER },
            { address: nonceAccount, role: AccountRole.WRITABLE },
        ]);
        expect(parseConsumeNonceInstruction(consume).data).toEqual({ discriminator: 4 });

        const expectedWithdrawAccounts = [
            { address: authority.address, role: AccountRole.READONLY_SIGNER },
            { address: nonceAccount, role: AccountRole.WRITABLE },
            { address: destination, role: AccountRole.WRITABLE },
        ];

        const withdraw = getWithdrawNonceInstruction({ authority, nonceAccount, destination, lamports: 100 });
        expect(withdraw.programAddress).toBe(ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS);
        expect(accountRoles(withdraw)).toEqual(expectedWithdrawAccounts);
        expect(parseWithdrawNonceInstruction(withdraw).data).toEqual({ discriminator: 1, lamports: 100n });

        const close = getCloseNonceInstruction({ authority, nonceAccount, destination });
        expect(close.programAddress).toBe(ED25519_PROGRAMMATIC_SIGNER_PROGRAM_ADDRESS);
        expect(accountRoles(close)).toEqual(expectedWithdrawAccounts);
        expect(parseCloseNonceInstruction(close).data).toEqual({ discriminator: 2 });
    });
});

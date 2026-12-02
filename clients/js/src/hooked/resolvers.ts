import { LOADER_V3_PROGRAM_ADDRESS } from '@solana-program/loader-v3';
import {
    AccountRole,
    isTransactionSigner,
    type AccountMeta,
    type AccountSignerMeta,
    type Address,
    type HasAddress,
} from '@solana/kit';

type MessageHeaderArgs = Readonly<{
    numReadonlySignedAccounts: number;
    numReadonlyUnsignedAccounts: number;
    numRequiredSignatures: number;
}>;

type CompiledInstructionRef = Readonly<{
    accounts: readonly number[];
    programIdIndex: number;
}>;

type ExecuteAccountsResolverScope = Readonly<{
    args: Readonly<{
        accountKeys: readonly (Address | HasAddress)[];
        header: MessageHeaderArgs;
        instructions: readonly CompiledInstructionRef[];
        relaySigners: readonly number[];
    }>;
}>;

const isValidIndex = (index: number, max: number) => Number.isInteger(index) && index >= 0 && index < max;

/**
 * Builds the outer `Execute` account metas in signed v1 message order (mirroring `core/src/instruction.rs`).
 *
 * Skips write locks on accounts unused by `ConsumeNonce` (`instructions[0].accounts[1]`) or payload
 * instructions (`instructions[1..]`). Only `relaySigners` become outer signers (preserving any
 * `TransactionSigner` passed in `accountKeys`). Authorities sign offchain instead.
 */
export const resolveExecutionMessageAccounts = (
    scope: ExecuteAccountsResolverScope,
): (AccountMeta | AccountSignerMeta)[] => {
    const { accountKeys, header, instructions, relaySigners } = scope.args;
    const { numRequiredSignatures, numReadonlySignedAccounts, numReadonlyUnsignedAccounts } = header;
    const numAccounts = accountKeys.length;
    if (
        !Number.isInteger(numRequiredSignatures) ||
        !Number.isInteger(numReadonlySignedAccounts) ||
        !Number.isInteger(numReadonlyUnsignedAccounts) ||
        numRequiredSignatures < 1 ||
        numReadonlySignedAccounts < 0 ||
        numReadonlyUnsignedAccounts < 0 ||
        numReadonlySignedAccounts >= numRequiredSignatures ||
        numRequiredSignatures + numReadonlyUnsignedAccounts > numAccounts
    ) {
        throw new Error('Invalid message header for the supplied account keys');
    }

    const relaySignerIndexes = new Set<number>();
    for (const index of relaySigners) {
        if (!isValidIndex(index, numRequiredSignatures)) {
            throw new Error(`Invalid relay signer index ${index} for the supplied message header`);
        }
        if (relaySignerIndexes.has(index)) {
            throw new Error(`Duplicate relay signer index ${index}`);
        }
        relaySignerIndexes.add(index);
    }

    // `instructions[0]` is `ConsumeNonce`, whose second account is the nonce account.
    const programAccountIndexes = new Set<number>();
    const usedByNonceOrPayload = new Set<number>();
    for (const [instructionIndex, instruction] of instructions.entries()) {
        if (!isValidIndex(instruction.programIdIndex, numAccounts)) {
            throw new Error(`Invalid programIdIndex ${instruction.programIdIndex} for the supplied account keys`);
        }
        programAccountIndexes.add(instruction.programIdIndex);
        for (const [position, accountIndex] of instruction.accounts.entries()) {
            if (!isValidIndex(accountIndex, numAccounts)) {
                throw new Error(`Invalid instruction account index ${accountIndex} for the supplied account keys`);
            }
            if (instructionIndex > 0 || position === 1) {
                usedByNonceOrPayload.add(accountIndex);
            }
        }
    }

    const addresses = accountKeys.map(key => (typeof key === 'string' ? key : key.address));
    const writableSignerEnd = numRequiredSignatures - numReadonlySignedAccounts;
    const writableUnsignedEnd = numAccounts - numReadonlyUnsignedAccounts;
    // Program accounts are normally readonly, but must remain writable when the upgradeable loader may upgrade one.
    const hasUpgradeableLoader = addresses.includes(LOADER_V3_PROGRAM_ADDRESS);

    return accountKeys.map((key, index) => {
        const address = addresses[index];
        const isWritableByHeader =
            index < writableSignerEnd || (index >= numRequiredSignatures && index < writableUnsignedEnd);
        const isDemotedProgram = programAccountIndexes.has(index) && !hasUpgradeableLoader;
        const isWritable = isWritableByHeader && !isDemotedProgram && usedByNonceOrPayload.has(index);

        if (relaySignerIndexes.has(index)) {
            const role = isWritable ? AccountRole.WRITABLE_SIGNER : AccountRole.READONLY_SIGNER;
            return typeof key !== 'string' && isTransactionSigner(key)
                ? { address, role, signer: key }
                : { address, role };
        }

        return {
            address,
            role: isWritable ? AccountRole.WRITABLE : AccountRole.READONLY,
        };
    });
};

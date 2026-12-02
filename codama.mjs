import {
    argumentValueNode,
    arrayTypeNode,
    assertIsNode,
    definedTypeLinkNode,
    instructionAccountDisplayNode,
    instructionRemainingAccountsNode,
    numberTypeNode,
    prefixedCountNode,
    programNode,
    publicKeyTypeNode,
    remainderCountNode,
    resolverValueNode,
    rootNode,
    rootNodeVisitor,
} from 'codama';
import { readFileSync } from 'node:fs';

// Adds `accountKeys` to `getExecuteInstruction` for the account resolver without serializing it into instruction data
const accountKeysArgument = {
    docs: ["One address for each key in the signed v1 message's account-key list, in message header order."],
    type: arrayTypeNode(publicKeyTypeNode(), remainderCountNode()),
};

// Wires up the JS account resolver in clients/js/src/hooked/resolvers.ts (not expressible in codama-macros)
const executeRemainingAccounts = instructionRemainingAccountsNode(
    resolverValueNode('resolveExecutionMessageAccounts', {
        dependsOn: [
            argumentValueNode('header'),
            argumentValueNode('instructions'),
            argumentValueNode('accountKeys'),
            argumentValueNode('relaySigners'),
        ],
        docs: "Preserves each signed message account's writable role and marks listed relay signers as transaction signers.",
    }),
    {
        display: instructionAccountDisplayNode({ label: 'Execution message accounts' }),
        docs: "One account for each key in the signed v1 message's static account-key list, in the same order.",
        isOptional: false,
        isSigner: 'either',
    },
);

// Replaces core's generic raw-bytes signatures arg with the concrete Ed25519 Vec<AuthoritySignature>
const signaturesArgType = arrayTypeNode(
    definedTypeLinkNode('authoritySignature'),
    prefixedCountNode(numberTypeNode('u8')),
);

const MERGED_FIELDS = ['accounts', 'constants', 'definedTypes', 'docs', 'errors', 'events', 'instructions', 'pdas'];

// codama-rs scans one crate at a time, so merge shared core/ definitions into the ed25519 program IDL
export const mergeCoreIdlVisitor = coreIdlPath =>
    rootNodeVisitor(root => {
        const core = JSON.parse(readFileSync(new URL(coreIdlPath, import.meta.url), 'utf8'));
        assertIsNode(core, 'rootNode');
        const merged = Object.fromEntries(
            MERGED_FIELDS.map(field => [field, [...(core.program[field] ?? []), ...(root.program[field] ?? [])]]),
        );
        return rootNode(programNode({ ...root.program, ...merged }), root.additionalPrograms);
    });

export default {
    idl: 'target/codama-idl/ed25519-interface.json',
    before: [
        {
            from: './codama.mjs#mergeCoreIdlVisitor',
            args: ['target/codama-idl/core.json'],
        },
        {
            from: 'codama#updateInstructionsVisitor',
            args: [
                {
                    execute: {
                        arguments: {
                            accountKeys: accountKeysArgument,
                            signatures: { type: signaturesArgType },
                        },
                        remainingAccounts: [executeRemainingAccounts],
                    },
                },
            ],
        },
        { from: 'codama#setFixedAccountSizesVisitor' },
    ],
    scripts: {
        idl: { from: '@codama/renderers-core#writeIdlVisitor', args: ['idl.json'] },
        js: {
            from: '@codama/renderers-js',
            args: [
                'clients/js',
                {
                    kitImportStrategy: 'rootOnly',
                    syncPackageJson: true,
                    prettierOptions: {
                        arrowParens: 'avoid',
                        printWidth: 120,
                        singleQuote: true,
                        tabWidth: 4,
                        trailingComma: 'all',
                    },
                },
            ],
        },
    },
};

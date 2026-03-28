/**
 * Task 3: Validation — Real oft-solana Against Mock Endpoint
 *
 * GO/NO-GO GATE: If any CPI operation fails, fix the mock before proceeding.
 *
 * Steps:
 * 1. Deploy mock endpoint + OFT to Surfpool
 * 2. Initialize mock endpoint
 * 3. Init OFT with endpoint_program = mock (triggers register_oapp CPI)
 * 4. Verify OAppRegistry was created
 */

import * as anchor from '@coral-xyz/anchor';
import { Program, AnchorProvider, Wallet, BN } from '@coral-xyz/anchor';
import {
  Connection, Keypair, PublicKey, SystemProgram,
} from '@solana/web3.js';
import { TOKEN_PROGRAM_ID, createMint } from '@solana/spl-token';
import { execFileSync } from 'child_process';
import * as fs from 'fs';
import * as path from 'path';

// Load IDLs
const mockEndpointIdl = JSON.parse(fs.readFileSync(path.join(__dirname, 'mock_endpoint.json'), 'utf-8'));
const oftIdl = JSON.parse(fs.readFileSync(path.join(__dirname, 'oft.json'), 'utf-8'));

// Constants
const RPC_URL = 'http://127.0.0.1:8899';
const SOLANA_EID = 40168;
const EVM_EID = 40231;

// Seeds (matching real LZ endpoint)
const ENDPOINT_SEED = Buffer.from('Endpoint');
const OAPP_SEED = Buffer.from('OApp');
const SEND_LIBRARY_CONFIG_SEED = Buffer.from('SendLibraryConfig');
const MESSAGE_LIB_SEED = Buffer.from('MessageLib');
const OFT_SEED = Buffer.from('OFT');
const LZ_RECEIVE_TYPES_SEED = Buffer.from('LzReceiveTypes');
const EVENT_SEED = Buffer.from('__event_authority');

function loadKeypair(filePath: string): Keypair {
  const data = JSON.parse(fs.readFileSync(filePath, 'utf-8'));
  return Keypair.fromSecretKey(Uint8Array.from(data));
}

function toBE32(n: number): Buffer {
  const buf = Buffer.alloc(4);
  buf.writeUInt32BE(n);
  return buf;
}

function deployProgram(soPath: string, keypairPath: string): string {
  const home = process.env.HOME!;
  const result = execFileSync('solana', [
    'program', 'deploy', soPath,
    '--program-id', keypairPath,
    '-u', RPC_URL,
    '--keypair', `${home}/.config/solana/id.json`,
  ], { encoding: 'utf-8', timeout: 60000 });
  return result.trim();
}

async function main() {
  const conn = new Connection(RPC_URL, 'confirmed');
  const payer = loadKeypair(`${process.env.HOME}/.config/solana/id.json`);

  // Program IDs
  const mockEndpointId = loadKeypair('/tmp/mock-endpoint-keypair.json').publicKey;
  const oftProgramId = new PublicKey('7NU4BhFNb3D6WxUrR4XZqJTBdPZgwuvcSqCbkxgwXyxA');

  console.log(`Mock Endpoint: ${mockEndpointId}`);
  console.log(`OFT Program:   ${oftProgramId}`);
  console.log(`Payer:          ${payer.publicKey}`);

  // Setup Anchor provider
  const wallet = new Wallet(payer);
  const provider = new AnchorProvider(conn, wallet, { commitment: 'confirmed' });
  anchor.setProvider(provider);

  const mockProgram = new Program(mockEndpointIdl, provider);

  let step = 0;
  const pass = (msg: string) => console.log(`  ✓ Step ${++step}: ${msg}`);
  const fail = (msg: string, e: any) => { console.error(`  ✗ Step ${++step}: ${msg}`); console.error(`    ${e}`); process.exit(1); };

  // Programs already deployed via solana CLI (Surfpool compat requires older CLI)
  console.log('\n=== Programs pre-deployed ===');
  pass(`Mock endpoint: ${mockEndpointId}`);
  pass(`OFT: ${oftProgramId}`);

  // ============================================================
  // Step 2: Initialize mock endpoint
  // ============================================================
  console.log('\n=== Initializing mock endpoint ===');

  const [endpointPda] = PublicKey.findProgramAddressSync([ENDPOINT_SEED], mockEndpointId);
  const [treasuryPda] = PublicKey.findProgramAddressSync([Buffer.from('Treasury')], mockEndpointId);
  const [defaultSendLibConfig] = PublicKey.findProgramAddressSync(
    [SEND_LIBRARY_CONFIG_SEED, toBE32(EVM_EID)], mockEndpointId
  );
  const [messageLibInfo] = PublicKey.findProgramAddressSync(
    [MESSAGE_LIB_SEED, mockEndpointId.toBuffer()], mockEndpointId
  );

  try {
    // Check if already initialized
    const epInfo = await conn.getAccountInfo(endpointPda);
    if (epInfo) {
      pass('Mock endpoint already initialized (skipped)');
    } else {
      await mockProgram.methods
        .initialize({ eid: SOLANA_EID, dstEid: EVM_EID, quoteFee: new BN(1_000_000) })
        .accounts({
          payer: payer.publicKey,
          endpoint: endpointPda,
          treasury: treasuryPda,
          defaultSendLibraryConfig: defaultSendLibConfig,
          messageLibInfo: messageLibInfo,
          systemProgram: SystemProgram.programId,
        })
        .rpc();
      pass('Mock endpoint initialized');
    }
  } catch (e: any) {
    fail('Initialize mock endpoint', e.message);
  }

  // Verify endpoint state
  try {
    const epState = await mockProgram.account.endpointSettings.fetch(endpointPda);
    console.log(`    eid=${epState.eid}, paused=${epState.paused}, fee=${epState.quoteFee.toString()}`);
    pass('Endpoint state verified');
  } catch (e: any) {
    fail('Fetch endpoint state', e.message);
  }

  // ============================================================
  // Step 3: Create SPL token + init OFT
  // ============================================================
  console.log('\n=== Creating OFT ===');

  let tokenMint: PublicKey;
  try {
    tokenMint = await createMint(conn, payer, payer.publicKey, null, 9, undefined, undefined, TOKEN_PROGRAM_ID);
    pass(`Token mint created: ${tokenMint}`);
  } catch (e: any) {
    fail('Create token mint', e.message);
    return;
  }

  const escrowKeypair = Keypair.generate();
  const [oftStorePda] = PublicKey.findProgramAddressSync(
    [OFT_SEED, escrowKeypair.publicKey.toBuffer()], oftProgramId
  );
  const [lzReceiveTypesPda] = PublicKey.findProgramAddressSync(
    [LZ_RECEIVE_TYPES_SEED, oftStorePda.toBuffer()], oftProgramId
  );
  const [oappRegistry] = PublicKey.findProgramAddressSync(
    [OAPP_SEED, oftStorePda.toBuffer()], mockEndpointId
  );
  const [eventAuthOnEndpoint] = PublicKey.findProgramAddressSync([EVENT_SEED], mockEndpointId);

  console.log(`    OFT Store PDA: ${oftStorePda}`);
  console.log(`    Escrow: ${escrowKeypair.publicKey}`);

  try {
    const oftProgram = new Program(oftIdl, provider);

    await oftProgram.methods
      .initOft({
        oftType: { native: {} },
        admin: payer.publicKey,
        sharedDecimals: 6,
        endpointProgram: mockEndpointId,
      })
      .accounts({
        payer: payer.publicKey,
        oftStore: oftStorePda,
        lzReceiveTypesAccounts: lzReceiveTypesPda,
        tokenMint: tokenMint,
        tokenEscrow: escrowKeypair.publicKey,
        tokenProgram: TOKEN_PROGRAM_ID,
        systemProgram: SystemProgram.programId,
      })
      .remainingAccounts([
        // Accounts for register_oapp CPI to mock endpoint:
        // The OFT calls oapp::endpoint_cpi::register_oapp() which expects:
        // [0] endpoint_program, [1] payer, [2] oapp (signer), [3] oapp_registry, [4] system_program, [5] event_auth, [6] endpoint_program
        { pubkey: mockEndpointId, isSigner: false, isWritable: false },
        { pubkey: payer.publicKey, isSigner: true, isWritable: true },
        { pubkey: oftStorePda, isSigner: false, isWritable: false },
        { pubkey: oappRegistry, isSigner: false, isWritable: true },
        { pubkey: SystemProgram.programId, isSigner: false, isWritable: false },
        { pubkey: eventAuthOnEndpoint, isSigner: false, isWritable: false },
        { pubkey: mockEndpointId, isSigner: false, isWritable: false },
      ])
      .signers([escrowKeypair])
      .rpc();
    pass('OFT initialized with mock endpoint (register_oapp CPI succeeded!)');
  } catch (e: any) {
    fail('Init OFT (register_oapp CPI)', e.message);
  }

  // Verify OAppRegistry was created
  try {
    const registry = await mockProgram.account.oAppRegistry.fetch(oappRegistry);
    console.log(`    delegate=${registry.delegate}`);
    pass('OAppRegistry created and verified');
  } catch (e: any) {
    fail('Verify OAppRegistry', e.message);
  }

  // ============================================================
  // Summary
  // ============================================================
  console.log('\n=== VALIDATION RESULT ===');
  console.log(`  Steps passed: ${step}`);
  console.log(`  GO/NO-GO: PASS — basic CPI compatibility verified`);
  console.log(`  init_oft → register_oapp CPI works through mock endpoint`);
  console.log(`  Remaining: init_nonce, set_peer, quote, send, mock_verify, lz_receive, clear`);
}

main().catch(e => { console.error('Fatal:', e); process.exit(1); });

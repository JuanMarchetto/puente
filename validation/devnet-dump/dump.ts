// Transaction dump script for LZ Endpoint on Solana devnet
// Finds successful transactions and extracts CPI interface details

import { Connection, PublicKey } from '@solana/web3.js';

const ENDPOINT_PROGRAM = new PublicKey('76y77prsiCMvXMjuoZ5VRrhG5qYBrUMYTE5WgHqgjEn6');
const conn = new Connection('https://api.devnet.solana.com', 'confirmed');

async function main() {
  // Get recent signatures
  const sigs = await conn.getSignaturesForAddress(ENDPOINT_PROGRAM, { limit: 50 });
  
  console.log(`Found ${sigs.length} recent transactions`);
  
  // Filter successful ones
  const successful = sigs.filter(s => s.err === null);
  console.log(`Successful: ${successful.length}`);
  
  for (const sig of successful.slice(0, 10)) {
    const tx = await conn.getTransaction(sig.signature, {
      maxSupportedTransactionVersion: 0,
    });
    if (!tx) continue;
    
    const logs = tx.meta?.logMessages || [];
    // Identify what instruction was called
    const invokeLogs = logs.filter(l => l.includes('invoke [1]') && !l.includes('ComputeBudget'));
    const innerInvokeLogs = logs.filter(l => l.includes('invoke [2]'));
    
    console.log(`\n--- TX: ${sig.signature.slice(0, 20)}...`);
    console.log(`  Slot: ${tx.slot}`);
    console.log(`  Top-level programs: ${invokeLogs.map(l => l.split(' ')[1]).join(', ')}`);
    console.log(`  Inner CPIs: ${innerInvokeLogs.length}`);
    console.log(`  CU consumed: ${tx.meta?.computeUnitsConsumed}`);
    
    // Print relevant logs (skip compute budget)
    for (const log of logs) {
      if (log.includes('ComputeBudget')) continue;
      console.log(`    ${log}`);
    }
  }
}

main().catch(console.error);

import { Connection, Keypair, PublicKey, Transaction, TransactionInstruction } from '@solana/web3.js';
import * as fs from 'fs';

const conn = new Connection('http://127.0.0.1:8899', 'confirmed');
const payer = Keypair.fromSecretKey(Uint8Array.from(JSON.parse(fs.readFileSync(`${process.env.HOME}/.config/solana/id.json`, 'utf-8'))));

async function testInvoke(programId: PublicKey, name: string) {
  try {
    // Send a garbage instruction to see if the program can be invoked at all
    const ix = new TransactionInstruction({
      programId,
      keys: [{ pubkey: payer.publicKey, isSigner: true, isWritable: true }],
      data: Buffer.from([0, 0, 0, 0, 0, 0, 0, 0]), // garbage discriminator
    });
    const tx = new Transaction().add(ix);
    const sim = await conn.simulateTransaction(tx, [payer]);
    console.log(`${name}: sim.err=${JSON.stringify(sim.value.err)}`);
    console.log(`  logs: ${JSON.stringify(sim.value.logs?.slice(0, 3))}`);
  } catch (e: any) {
    console.log(`${name}: ERROR: ${e.message.slice(0, 200)}`);
  }
}

async function main() {
  await testInvoke(new PublicKey('7w8sVmPHdrWSbdHbALSMF1e6PZizBkezTRKxmm7pZ5UT'), 'mock-endpoint');
  await testInvoke(new PublicKey('fXBuesw4qvyebiuWTMCu5KVpPz1ABKje8TWpfsmMf8L'), 'lz-endpoint-mock');
  await testInvoke(new PublicKey('7NU4BhFNb3D6WxUrR4XZqJTBdPZgwuvcSqCbkxgwXyxA'), 'oft');
}

main();

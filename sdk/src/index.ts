/**
 * puente-sdk — TypeScript SDK for local cross-chain testing with Puente.
 *
 * @example
 * ```ts
 * import { PuenteEnv } from 'puente-sdk';
 *
 * const env = await PuenteEnv.create();
 * env.relay.when('ethereum').thenFail('peer_mismatch');
 * // ... run your test ...
 * await env.expect.delivered(msgId);
 * await env.destroy();
 * ```
 */

export { PuenteEnv } from './env.js';
export type { PuenteEnvOptions, ConnectionInfo } from './env.js';
export { RelayControl } from './relay.js';
export type { FailureReason, TrapBuilder, RelayEvent } from './relay.js';
export { Assertions } from './assertions.js';
export { RpcClient } from './rpc.js';

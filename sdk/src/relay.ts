/**
 * Relay control — builder API for failure injection and message management.
 */

import type { RpcClient } from './rpc.js';

export type FailureReason =
  | 'verification_rejected'
  | 'insufficient_gas'
  | 'peer_mismatch'
  | 'replay_rejected'
  | 'bridge_paused'
  | 'rate_limited';

export interface TrapBuilder {
  thenFail(reason: FailureReason): Promise<void>;
  thenDrop(): Promise<void>;
  thenPause(): Promise<void>;
  thenResume(): Promise<void>;
  thenDeliverViaRogue(): Promise<void>;
  thenForgeOrigin(fakeSender: string): Promise<void>;
  thenFailCompose(): Promise<void>;
}

export interface RelayEvent {
  type: 'delivered' | 'failed' | 'detected' | 'events_lost';
  messageId?: string;
  txHash?: string;
  reason?: string;
  count?: number;
}

export class RelayControl {
  constructor(private rpc: RpcClient) {}

  /** Pre-declare a failure trap on a destination chain. Target = destination chain name or '*'. */
  when(target: string): TrapBuilder {
    return this._createBuilder(target, false);
  }

  /** One-shot trap that auto-clears after first match. */
  once(target: string): TrapBuilder {
    return this._createBuilder(target, true);
  }

  private _createBuilder(target: string, oneShot: boolean): TrapBuilder {
    const rpc = this.rpc;
    return {
      async thenFail(reason: FailureReason) {
        await rpc.call('relay_when', { target, action: { fail_with: reason }, one_shot: oneShot });
      },
      async thenDrop() {
        await rpc.call('relay_when', { target, action: 'drop', one_shot: oneShot });
      },
      async thenPause() {
        await rpc.call('relay_when', { target, action: 'pause', one_shot: oneShot });
      },
      async thenResume() {
        await rpc.call('relay_when', { target, action: 'resume', one_shot: oneShot });
      },
      async thenDeliverViaRogue() {
        await rpc.call('relay_when', { target, action: 'deliver_via_rogue', one_shot: oneShot });
      },
      async thenForgeOrigin(fakeSender: string) {
        await rpc.call('relay_when', { target, action: { forge_origin: fakeSender }, one_shot: oneShot });
      },
      async thenFailCompose() {
        await rpc.call('relay_when', { target, action: 'fail_compose', one_shot: oneShot });
      },
    };
  }

  async clearTraps(): Promise<void> {
    await this.rpc.call('relay_clearTraps');
  }

  async status(): Promise<unknown> {
    return this.rpc.call('relay_status');
  }

  async deliverNext(): Promise<unknown> {
    return this.rpc.call('relay_deliverNext');
  }

  async deliverAll(): Promise<unknown> {
    return this.rpc.call('relay_deliverAll');
  }

  async pendingMessages(): Promise<unknown[]> {
    return this.rpc.call('relay_pendingMessages') as Promise<unknown[]>;
  }

  async messageStatus(messageId: string): Promise<unknown> {
    return this.rpc.call('relay_messageStatus', { message_id: messageId });
  }

  on(event: 'delivered' | 'failed' | 'detected', cb: (e: RelayEvent) => void): () => void {
    return this.rpc.on(`relay_${event}`, (params) => cb(params as RelayEvent));
  }
}

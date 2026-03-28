/**
 * Test assertions for message delivery verification.
 */

import type { RpcClient } from './rpc.js';

export class Assertions {
  constructor(private rpc: RpcClient) {}

  /** Assert a message was delivered within timeout. */
  async delivered(messageId: string, options: { timeout?: number } = {}): Promise<void> {
    const timeoutMs = options.timeout ?? 10000;
    const start = Date.now();

    while (Date.now() - start < timeoutMs) {
      const status = (await this.rpc.call('relay_messageStatus', { message_id: messageId })) as {
        status?: string;
      } | null;

      if (status?.status === 'Delivered') return;
      if (status?.status?.startsWith('Failed')) {
        throw new Error(`Message ${messageId} failed: ${status.status}`);
      }

      await new Promise((r) => setTimeout(r, 500));
    }

    throw new Error(`Message ${messageId} not delivered within ${timeoutMs}ms`);
  }

  /** Assert a message delivery failed with a specific reason. */
  async failed(messageId: string, expectedReason?: string): Promise<void> {
    const status = (await this.rpc.call('relay_messageStatus', { message_id: messageId })) as {
      status?: string;
      error?: string;
    } | null;

    if (!status?.status?.startsWith('Failed')) {
      throw new Error(`Expected message ${messageId} to be failed, got: ${status?.status}`);
    }

    if (expectedReason && !status.error?.includes(expectedReason)) {
      throw new Error(
        `Expected failure reason "${expectedReason}", got: "${status.error}"`
      );
    }
  }
}

/**
 * JSON-RPC 2.0 client over WebSocket for communicating with the puente relay.
 */

import WebSocket from 'ws';

export interface RpcRequest {
  jsonrpc: '2.0';
  id: number;
  method: string;
  params?: unknown;
}

export interface RpcResponse {
  jsonrpc: '2.0';
  id: number;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
}

export interface RpcNotification {
  jsonrpc: '2.0';
  method: string;
  params?: unknown;
}

export class RpcClient {
  private ws: WebSocket | null = null;
  private nextId = 1;
  private pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();
  private eventHandlers = new Map<string, Set<(params: unknown) => void>>();

  constructor(private url: string) {}

  async connect(retries = 5, intervalMs = 200): Promise<void> {
    for (let i = 0; i < retries; i++) {
      try {
        await this._connect();
        return;
      } catch {
        if (i < retries - 1) {
          await new Promise((r) => setTimeout(r, intervalMs));
        }
      }
    }
    throw new Error(`Failed to connect to ${this.url} after ${retries} attempts`);
  }

  private _connect(): Promise<void> {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(this.url);
      ws.on('open', () => {
        this.ws = ws;
        resolve();
      });
      ws.on('error', reject);
      ws.on('message', (data) => this._onMessage(data.toString()));
      ws.on('close', () => {
        this.ws = null;
      });
    });
  }

  private _onMessage(raw: string): void {
    const msg = JSON.parse(raw);

    // Response to a request
    if ('id' in msg && this.pending.has(msg.id)) {
      const { resolve, reject } = this.pending.get(msg.id)!;
      this.pending.delete(msg.id);
      if (msg.error) {
        reject(new Error(`RPC error ${msg.error.code}: ${msg.error.message}`));
      } else {
        resolve(msg.result);
      }
      return;
    }

    // Server notification (subscription event)
    if ('method' in msg && !('id' in msg)) {
      const handlers = this.eventHandlers.get(msg.method);
      if (handlers) {
        for (const handler of handlers) {
          handler(msg.params);
        }
      }
    }
  }

  async call<T = unknown>(method: string, params?: unknown): Promise<T> {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new Error('Not connected');
    }

    const id = this.nextId++;
    const request: RpcRequest = { jsonrpc: '2.0', id, method, params };

    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
      });
      this.ws!.send(JSON.stringify(request));
    });
  }

  on(method: string, handler: (params: unknown) => void): () => void {
    if (!this.eventHandlers.has(method)) {
      this.eventHandlers.set(method, new Set());
    }
    this.eventHandlers.get(method)!.add(handler);
    return () => this.eventHandlers.get(method)?.delete(handler);
  }

  async close(): Promise<void> {
    if (this.ws) {
      this.ws.close();
      this.ws = null;
    }
  }

  get connected(): boolean {
    return this.ws?.readyState === WebSocket.OPEN;
  }
}

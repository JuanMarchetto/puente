/**
 * PuenteEnv — the main SDK entry point.
 *
 * - PuenteEnv.create() — tries attach first, spawns if not running (recommended)
 * - PuenteEnv.attach({ ws }) — explicit attach-only
 * - PuenteEnv.start() — explicit spawn-only
 */

import { spawn, type ChildProcess } from 'node:child_process';
import { RpcClient } from './rpc.js';
import { RelayControl } from './relay.js';
import { Assertions } from './assertions.js';

export interface PuenteEnvOptions {
  /** WebSocket URL for the relay API. Default: ws://127.0.0.1:9876 */
  wsUrl?: string;
  /** Path to puente.toml config file. Default: puente.toml */
  configPath?: string;
  /** Auto-clear traps in afterEach (for test frameworks). Default: false */
  autoCleanTraps?: boolean;
}

export interface ConnectionInfo {
  surfpool_rpc: string;
  surfpool_ws: string;
  anvil_rpc: string;
  anvil_ws: string;
  ws_api: string;
  mock_endpoint: string;
  rogue_endpoint?: string;
  solana_eid: number;
  evm_eid: number;
  puente_version: string;
  started_at: string;
}

export class PuenteEnv {
  readonly relay: RelayControl;
  readonly expect: Assertions;
  private rpc: RpcClient;
  private process: ChildProcess | null = null;

  private constructor(rpc: RpcClient) {
    this.rpc = rpc;
    this.relay = new RelayControl(rpc);
    this.expect = new Assertions(rpc);
  }

  /**
   * Recommended API. Tries to attach to a running instance first,
   * falls through to spawn if not running.
   */
  static async create(options: PuenteEnvOptions = {}): Promise<PuenteEnv> {
    const wsUrl = options.wsUrl ?? 'ws://127.0.0.1:9876';

    // Try attach first
    try {
      return await PuenteEnv.attach({ wsUrl });
    } catch {
      // Fall through to start
    }

    return PuenteEnv.start(options);
  }

  /** Explicit attach-only. Fails if relay is not running. */
  static async attach(options: { wsUrl?: string } = {}): Promise<PuenteEnv> {
    const wsUrl = options.wsUrl ?? 'ws://127.0.0.1:9876';
    const rpc = new RpcClient(wsUrl);
    await rpc.connect(3, 200);
    const env = new PuenteEnv(rpc);

    console.log('[puente-sdk] Attached to running instance');
    return env;
  }

  /** Explicit spawn-only. Fails if already running. */
  static async start(options: PuenteEnvOptions = {}): Promise<PuenteEnv> {
    const wsUrl = options.wsUrl ?? 'ws://127.0.0.1:9876';
    const configPath = options.configPath ?? 'puente.toml';

    console.log('[puente-sdk] Starting puente...');
    console.log('[puente-sdk] ⚠ SECURITY NOTICE: This is a local mock. DVN verification NOT tested.');

    // Spawn puente CLI
    const child = spawn('puente', ['up', '--config', configPath], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });

    // Wait for PUENTE_READY signal
    await new Promise<void>((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error('puente startup timeout (30s)')), 30000);

      child.stdout?.on('data', (data: Buffer) => {
        const text = data.toString();
        if (text.includes('PUENTE_READY')) {
          clearTimeout(timeout);
          resolve();
        }
      });

      child.on('error', (err) => {
        clearTimeout(timeout);
        reject(new Error(`Failed to spawn puente: ${err.message}`));
      });

      child.on('exit', (code) => {
        clearTimeout(timeout);
        if (code !== null && code !== 0) {
          reject(new Error(`puente exited with code ${code}`));
        }
      });
    });

    // Connect RPC
    const rpc = new RpcClient(wsUrl);
    await rpc.connect(5, 200);
    const env = new PuenteEnv(rpc);
    env.process = child;

    console.log('[puente-sdk] Environment ready');
    return env;
  }

  /** Reset chain state + relay state. For test isolation. */
  async reset(): Promise<void> {
    await this.rpc.call('env_reset');
  }

  /** Snapshot chain state. For test isolation. */
  async snapshot(): Promise<void> {
    await this.rpc.call('env_snapshot');
  }

  /** Health check. */
  async health(): Promise<unknown> {
    return this.rpc.call('puente_health');
  }

  /** Shutdown the environment. */
  async destroy(): Promise<void> {
    await this.rpc.close();
    if (this.process) {
      this.process.kill('SIGTERM');
      this.process = null;
    }
  }
}

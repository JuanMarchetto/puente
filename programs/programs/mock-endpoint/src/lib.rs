pub mod instructions;
pub mod state;

use anchor_lang::prelude::*;
use instructions::*;

// This ID is generated from the keypair at target/deploy/mock_endpoint-keypair.json.
// After cloning, run: anchor keys sync && anchor build
// Or: anchor build (generates new keypair), then anchor keys sync, then anchor build again.
// Puente reads the actual deployed program ID at runtime, so any ID works locally.
declare_id!("9SLgeXuCP8wegAgBrD7gGiw6Dxm2oazG4NBTfjGg9TpF");

#[program]
pub mod mock_endpoint {
    use super::*;

    /// Bootstrap mock endpoint: EndpointSettings, Treasury, SendLibraryConfig, MessageLibInfo.
    pub fn initialize(mut ctx: Context<Initialize>, params: InitializeParams) -> Result<()> {
        Initialize::apply(&mut ctx, &params)
    }

    /// Register OApp — create OAppRegistry PDA.
    pub fn register_oapp(
        mut ctx: Context<RegisterOApp>,
        params: RegisterOAppParams,
    ) -> Result<()> {
        RegisterOApp::apply(&mut ctx, &params)
    }

    /// Create Nonce PDA for a pathway. Must be called before send().
    pub fn init_nonce(mut ctx: Context<InitNonce>, params: InitNonceParams) -> Result<()> {
        InitNonce::apply(&mut ctx, &params)
    }

    /// Create per-OApp SendLibraryConfig. Must be called before send/quote.
    pub fn init_send_library(
        mut ctx: Context<InitSendLibrary>,
        params: InitSendLibraryParams,
    ) -> Result<()> {
        InitSendLibrary::apply(&mut ctx, &params)
    }

    /// Send cross-chain message. CPI-compatible with real endpoint.
    pub fn send(mut ctx: Context<Send>, params: SendParams) -> Result<MessagingReceipt> {
        Send::apply(&mut ctx, &params)
    }

    /// Quote send fee. CPI-compatible with real endpoint.
    pub fn quote(ctx: Context<Quote>, params: QuoteParams) -> Result<send::MessagingFee> {
        Quote::apply(&ctx, &params)
    }

    /// MOCK-ONLY: Create PayloadHash and increment inbound_nonce.
    pub fn mock_verify(mut ctx: Context<MockVerify>, params: MockVerifyParams) -> Result<()> {
        MockVerify::apply(&mut ctx, &params)
    }

    /// Clear verified payload. CPI-compatible — called by OApp in lz_receive.
    pub fn clear(mut ctx: Context<Clear>, params: ClearParams) -> Result<[u8; 32]> {
        Clear::apply(&mut ctx, &params)
    }

    /// Create ComposedMessageHash PDA. CPI-compatible.
    pub fn send_compose(
        mut ctx: Context<SendCompose>,
        params: SendComposeParams,
    ) -> Result<()> {
        SendCompose::apply(&mut ctx, &params)
    }

    /// Mark compose as received. CPI-compatible.
    pub fn clear_compose(
        mut ctx: Context<ClearCompose>,
        params: ClearComposeParams,
    ) -> Result<()> {
        ClearCompose::apply(&mut ctx, &params)
    }

    /// Accept set_config CPI — no-op internally.
    pub fn set_config(ctx: Context<SetConfig>, params: SetConfigParams) -> Result<()> {
        SetConfig::apply(&ctx, &params)
    }

    /// Update OApp delegate.
    pub fn set_delegate(
        mut ctx: Context<SetDelegate>,
        params: SetDelegateParams,
    ) -> Result<()> {
        SetDelegate::apply(&mut ctx, &params)
    }

    /// Pause the endpoint.
    pub fn pause(mut ctx: Context<Pause>) -> Result<()> {
        Pause::apply_pause(&mut ctx)
    }

    /// Unpause the endpoint.
    pub fn unpause(mut ctx: Context<Pause>) -> Result<()> {
        Pause::apply_unpause(&mut ctx)
    }
}

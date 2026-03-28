use anchor_lang::prelude::*;
use crate::state::*;

/// Create Nonce + PendingInboundNonce PDAs for a pathway.
/// The real endpoint creates both in init_nonce. The mock must also create
/// PendingInboundNonce because get_accounts_for_clear() derives and passes it.
#[derive(Accounts)]
#[instruction(params: InitNonceParams)]
pub struct InitNonce<'info> {
    #[account(mut)]
    pub delegate: Signer<'info>,

    #[account(
        seeds = [OAPP_SEED, params.local_oapp.as_ref()],
        bump = oapp_registry.bump,
        has_one = delegate,
    )]
    pub oapp_registry: Account<'info, OAppRegistry>,

    #[account(
        init,
        payer = delegate,
        space = 8 + Nonce::INIT_SPACE,
        seeds = [
            NONCE_SEED,
            params.local_oapp.as_ref(),
            &params.remote_eid.to_be_bytes(),
            &params.remote_oapp[..],
        ],
        bump,
    )]
    pub nonce: Account<'info, Nonce>,

    /// PendingInboundNonce — required by get_accounts_for_clear().
    /// The mock doesn't use it (sequential nonce only), but it must exist on-chain.
    #[account(
        init,
        payer = delegate,
        space = 8 + PendingInboundNonce::INIT_SPACE,
        seeds = [
            PENDING_NONCE_SEED,
            params.local_oapp.as_ref(),
            &params.remote_eid.to_be_bytes(),
            &params.remote_oapp[..],
        ],
        bump,
    )]
    pub pending_inbound_nonce: Account<'info, PendingInboundNonce>,

    pub system_program: Program<'info, System>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct InitNonceParams {
    pub local_oapp: Pubkey,
    pub remote_eid: u32,
    pub remote_oapp: [u8; 32],
}

impl InitNonce<'_> {
    pub fn apply(ctx: &mut Context<InitNonce>, _params: &InitNonceParams) -> Result<()> {
        let nonce = &mut ctx.accounts.nonce;
        nonce.bump = ctx.bumps.nonce;
        nonce.outbound_nonce = 0;
        nonce.inbound_nonce = 0;

        let pending = &mut ctx.accounts.pending_inbound_nonce;
        pending.bump = ctx.bumps.pending_inbound_nonce;

        msg!("Nonce + PendingInboundNonce initialized");
        Ok(())
    }
}

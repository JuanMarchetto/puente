use anchor_lang::prelude::*;
use crate::state::*;

/// Create per-OApp SendLibraryConfig PDA.
/// Must be called after register_oapp and before send/quote.
/// The OFT SDK calls this during setup (init_send_library on the real endpoint).
#[derive(Accounts)]
#[instruction(params: InitSendLibraryParams)]
pub struct InitSendLibrary<'info> {
    #[account(mut)]
    pub delegate: Signer<'info>,

    #[account(
        seeds = [OAPP_SEED, params.oapp.as_ref()],
        bump = oapp_registry.bump,
        has_one = delegate,
    )]
    pub oapp_registry: Account<'info, OAppRegistry>,

    #[account(
        init,
        payer = delegate,
        space = 8 + SendLibraryConfig::INIT_SPACE,
        seeds = [SEND_LIBRARY_CONFIG_SEED, params.oapp.as_ref(), &params.dst_eid.to_be_bytes()],
        bump,
    )]
    pub send_library_config: Account<'info, SendLibraryConfig>,

    pub system_program: Program<'info, System>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct InitSendLibraryParams {
    pub oapp: Pubkey,
    pub dst_eid: u32,
}

impl InitSendLibrary<'_> {
    pub fn apply(ctx: &mut Context<InitSendLibrary>, _params: &InitSendLibraryParams) -> Result<()> {
        let config = &mut ctx.accounts.send_library_config;
        config.message_lib = crate::ID; // mock endpoint is its own messagelib
        config.bump = ctx.bumps.send_library_config;
        msg!("per-OApp SendLibraryConfig created");
        Ok(())
    }
}

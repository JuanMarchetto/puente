use anchor_lang::prelude::*;
use crate::state::*;

/// Register an OApp. Creates OAppRegistry PDA + per-OApp SendLibraryConfig.
/// Account layout matches real endpoint's RegisterOApp for CPI compatibility.
#[event_cpi]
#[derive(Accounts)]
#[instruction(params: RegisterOAppParams)]
pub struct RegisterOApp<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,

    /// The OApp's PDA (must sign).
    pub oapp: Signer<'info>,

    #[account(
        init,
        payer = payer,
        space = 8 + OAppRegistry::INIT_SPACE,
        seeds = [OAPP_SEED, oapp.key().as_ref()],
        bump,
    )]
    pub oapp_registry: Account<'info, OAppRegistry>,

    pub system_program: Program<'info, System>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct RegisterOAppParams {
    pub delegate: Pubkey,
}

impl RegisterOApp<'_> {
    pub fn apply(ctx: &mut Context<RegisterOApp>, params: &RegisterOAppParams) -> Result<()> {
        let registry = &mut ctx.accounts.oapp_registry;
        registry.delegate = params.delegate;
        registry.bump = ctx.bumps.oapp_registry;

        msg!("OApp registered: {}", ctx.accounts.oapp.key());
        Ok(())
    }
}

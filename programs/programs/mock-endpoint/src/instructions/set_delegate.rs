use anchor_lang::prelude::*;
use crate::state::*;

/// Update delegate on OAppRegistry. Matches real endpoint's SetDelegate.
#[event_cpi]
#[derive(Accounts)]
pub struct SetDelegate<'info> {
    pub oapp: Signer<'info>,

    #[account(
        mut,
        seeds = [OAPP_SEED, oapp.key().as_ref()],
        bump = oapp_registry.bump,
    )]
    pub oapp_registry: Account<'info, OAppRegistry>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct SetDelegateParams {
    pub delegate: Pubkey,
}

impl SetDelegate<'_> {
    pub fn apply(ctx: &mut Context<SetDelegate>, params: &SetDelegateParams) -> Result<()> {
        ctx.accounts.oapp_registry.delegate = params.delegate;
        msg!("set_delegate: {}", params.delegate);
        Ok(())
    }
}

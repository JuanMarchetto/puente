use anchor_lang::prelude::*;
use crate::state::*;

#[derive(Accounts)]
pub struct Pause<'info> {
    pub admin: Signer<'info>,

    #[account(
        mut,
        seeds = [ENDPOINT_SEED],
        bump = endpoint.bump,
        constraint = endpoint.admin == admin.key(),
    )]
    pub endpoint: Account<'info, EndpointSettings>,
}

impl Pause<'_> {
    pub fn apply_pause(ctx: &mut Context<Pause>) -> Result<()> {
        ctx.accounts.endpoint.paused = true;
        msg!("endpoint paused");
        Ok(())
    }

    pub fn apply_unpause(ctx: &mut Context<Pause>) -> Result<()> {
        ctx.accounts.endpoint.paused = false;
        msg!("endpoint unpaused");
        Ok(())
    }
}

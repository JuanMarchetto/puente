use anchor_lang::prelude::*;
use solana_keccak_hasher::hash as keccak_hash;
use crate::state::*;
use crate::instructions::send::MockEndpointError;

/// Set received=true on ComposedMessageHash. Does NOT close the account.
/// Account layout matches real endpoint's ClearCompose for CPI compatibility.
#[event_cpi]
#[derive(Accounts)]
#[instruction(params: ClearComposeParams)]
pub struct ClearCompose<'info> {
    /// Compose recipient (must sign).
    pub to: Signer<'info>,

    #[account(
        mut,
        seeds = [
            COMPOSED_MESSAGE_HASH_SEED,
            &params.from.to_bytes(),
            to.key().as_ref(),
            &params.guid[..],
            &params.index.to_be_bytes(),
            &keccak_hash(&params.message).to_bytes(),
        ],
        bump = compose_message.bump,
        constraint = !compose_message.received @ MockEndpointError::ComposeAlreadyReceived,
    )]
    pub compose_message: Account<'info, ComposeMessageState>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct ClearComposeParams {
    pub from: Pubkey,
    pub guid: [u8; 32],
    pub index: u16,
    pub message: Vec<u8>,
}

impl ClearCompose<'_> {
    pub fn apply(ctx: &mut Context<ClearCompose>, _params: &ClearComposeParams) -> Result<()> {
        ctx.accounts.compose_message.received = true;
        msg!("clear_compose: marked as received");
        Ok(())
    }
}

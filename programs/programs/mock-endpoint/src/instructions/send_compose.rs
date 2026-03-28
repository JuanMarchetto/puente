use anchor_lang::prelude::*;
use solana_keccak_hasher::hash as keccak_hash;
use crate::state::*;

/// Create ComposedMessageHash PDA. Called by OApp inside lz_receive after clear.
/// Account layout matches real endpoint's SendCompose for CPI compatibility.
#[event_cpi]
#[derive(Accounts)]
#[instruction(params: SendComposeParams)]
pub struct SendCompose<'info> {
    /// OApp PDA (from).
    pub from: Signer<'info>,

    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        init,
        payer = payer,
        space = 8 + ComposeMessageState::INIT_SPACE,
        seeds = [
            COMPOSED_MESSAGE_HASH_SEED,
            from.key().as_ref(),
            &params.to.to_bytes(),
            &params.guid[..],
            &params.index.to_be_bytes(),
            &keccak_hash(&params.message).to_bytes(),
        ],
        bump,
    )]
    pub compose_message: Account<'info, ComposeMessageState>,

    pub system_program: Program<'info, System>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct SendComposeParams {
    pub to: Pubkey,
    pub guid: [u8; 32],
    pub index: u16,
    pub message: Vec<u8>,
}

impl SendCompose<'_> {
    pub fn apply(ctx: &mut Context<SendCompose>, _params: &SendComposeParams) -> Result<()> {
        ctx.accounts.compose_message.received = false;
        ctx.accounts.compose_message.bump = ctx.bumps.compose_message;

        msg!("send_compose: composed message hash created");
        Ok(())
    }
}

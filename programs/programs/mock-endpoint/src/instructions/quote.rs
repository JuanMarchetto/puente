use anchor_lang::prelude::*;
use crate::state::*;
use crate::instructions::send::MessagingFee;

/// Quote a send fee. Account layout matches real endpoint's Quote.
/// Returns configurable fee from EndpointSettings.
#[derive(Accounts)]
#[instruction(params: QuoteParams)]
pub struct Quote<'info> {
    /// CHECK: Messagelib program — accepted but ignored.
    pub send_library_program: UncheckedAccount<'info>,

    /// CHECK: SendLibraryConfig PDA — must exist.
    #[account(
        seeds = [SEND_LIBRARY_CONFIG_SEED, params.sender.as_ref(), &params.dst_eid.to_be_bytes()],
        bump,
    )]
    pub send_library_config: UncheckedAccount<'info>,

    /// CHECK: DefaultSendLibraryConfig PDA — must exist.
    #[account(
        seeds = [SEND_LIBRARY_CONFIG_SEED, &params.dst_eid.to_be_bytes()],
        bump,
    )]
    pub default_send_library_config: UncheckedAccount<'info>,

    /// CHECK: MessageLibInfo PDA — must exist.
    pub send_library_info: UncheckedAccount<'info>,

    #[account(seeds = [ENDPOINT_SEED], bump = endpoint.bump)]
    pub endpoint: Account<'info, EndpointSettings>,

    /// CHECK: Nonce PDA — must exist.
    #[account(
        seeds = [
            NONCE_SEED,
            params.sender.as_ref(),
            &params.dst_eid.to_be_bytes(),
            &params.receiver[..],
        ],
        bump,
    )]
    pub nonce: UncheckedAccount<'info>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct QuoteParams {
    pub sender: Pubkey,
    pub dst_eid: u32,
    pub receiver: [u8; 32],
    pub message: Vec<u8>,
    pub options: Vec<u8>,
    pub pay_in_lz_token: bool,
}

impl Quote<'_> {
    pub fn apply(ctx: &Context<Quote>, _params: &QuoteParams) -> Result<MessagingFee> {
        Ok(MessagingFee {
            native_fee: ctx.accounts.endpoint.quote_fee,
            lz_token_fee: 0,
        })
    }
}

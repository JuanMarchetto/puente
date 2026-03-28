use anchor_lang::prelude::*;
use crate::state::*;

/// Bootstrap the mock endpoint: create EndpointSettings, Treasury,
/// SendLibraryConfig, DefaultSendLibraryConfig, MessageLibInfo.
/// These PDAs must exist so the OFT SDK can resolve accounts for send/quote.
#[derive(Accounts)]
#[instruction(params: InitializeParams)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        init,
        payer = payer,
        space = 8 + EndpointSettings::INIT_SPACE,
        seeds = [ENDPOINT_SEED],
        bump,
    )]
    pub endpoint: Account<'info, EndpointSettings>,

    /// Treasury PDA that receives native fees from send().
    /// CHECK: Just a PDA to hold SOL.
    #[account(
        mut,
        seeds = [TREASURY_SEED],
        bump,
    )]
    pub treasury: SystemAccount<'info>,

    /// SendLibraryConfig for (sender=self, dst_eid). Created as default.
    /// NOTE: This is a default config; per-oapp configs are created during register.
    #[account(
        init,
        payer = payer,
        space = 8 + SendLibraryConfig::INIT_SPACE,
        seeds = [SEND_LIBRARY_CONFIG_SEED, &params.dst_eid.to_be_bytes()],
        bump,
    )]
    pub default_send_library_config: Account<'info, SendLibraryConfig>,

    /// MessageLibInfo — mock endpoint is its own messagelib.
    #[account(
        init,
        payer = payer,
        space = 8 + MessageLibInfo::INIT_SPACE,
        seeds = [MESSAGE_LIB_SEED, crate::ID.as_ref()],
        bump,
    )]
    pub message_lib_info: Account<'info, MessageLibInfo>,

    pub system_program: Program<'info, System>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct InitializeParams {
    pub eid: u32,
    /// Destination EID for creating the default send library config.
    pub dst_eid: u32,
    pub quote_fee: u64,
}

impl Initialize<'_> {
    pub fn apply(ctx: &mut Context<Initialize>, params: &InitializeParams) -> Result<()> {
        // EndpointSettings
        let endpoint = &mut ctx.accounts.endpoint;
        endpoint.eid = params.eid;
        endpoint.bump = ctx.bumps.endpoint;
        endpoint.admin = ctx.accounts.payer.key();
        endpoint.paused = false;
        endpoint.quote_fee = params.quote_fee;

        // DefaultSendLibraryConfig — points to mock endpoint itself
        let config = &mut ctx.accounts.default_send_library_config;
        config.message_lib = crate::ID;
        config.bump = ctx.bumps.default_send_library_config;

        // MessageLibInfo — mock is SendAndReceive type
        let lib_info = &mut ctx.accounts.message_lib_info;
        lib_info.message_lib_type = 2; // SendAndReceive
        lib_info.bump = ctx.bumps.message_lib_info;
        // message_lib_bump: PDA of [MESSAGE_LIB_SEED] on the messagelib program.
        // Since mock IS the messagelib, this is the same PDA.
        lib_info.message_lib_bump = ctx.bumps.message_lib_info;

        msg!("Mock endpoint initialized: eid={}, fee={}", params.eid, params.quote_fee);
        Ok(())
    }
}

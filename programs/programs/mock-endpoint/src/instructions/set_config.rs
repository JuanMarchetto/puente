use anchor_lang::prelude::*;
use crate::state::*;

/// Accept set_config CPI with real interface. No-op internally.
#[derive(Accounts)]
#[instruction(params: SetConfigParams)]
pub struct SetConfig<'info> {
    pub signer: Signer<'info>,

    #[account(
        seeds = [OAPP_SEED, params.oapp.as_ref()],
        bump = oapp_registry.bump,
        constraint = signer.key() == params.oapp
            || signer.key() == oapp_registry.delegate,
    )]
    pub oapp_registry: Account<'info, OAppRegistry>,

    /// CHECK: MessageLibInfo PDA — accepted but not validated.
    pub message_lib_info: UncheckedAccount<'info>,

    /// CHECK: MessageLib PDA on messagelib program — accepted but not validated.
    pub message_lib: UncheckedAccount<'info>,

    /// CHECK: MessageLib program — accepted but not validated.
    pub message_lib_program: UncheckedAccount<'info>,
}

/// Matches real messagelib_interface::SetConfigParams Borsh layout.
#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct SetConfigParams {
    pub oapp: Pubkey,
    pub eid: u32,
    pub config_type: u32,
    pub config: Vec<u8>,
}

impl SetConfig<'_> {
    pub fn apply(_ctx: &Context<SetConfig>, _params: &SetConfigParams) -> Result<()> {
        msg!("set_config: no-op in mock");
        Ok(())
    }
}

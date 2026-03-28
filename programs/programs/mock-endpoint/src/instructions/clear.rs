use anchor_lang::prelude::*;
use crate::state::*;
use crate::instructions::mock_verify::compute_payload_hash;
use crate::instructions::send::MockEndpointError;

/// Clear a verified payload. Called by OApp inside lz_receive via one-way CPI.
///
/// Account layout MUST match get_accounts_for_clear() which returns 8 accounts:
/// [0] endpoint_program  → CPI program_id
/// [1] receiver (signer) → Clear.signer
/// [2] oapp_registry     → Clear.oapp_registry
/// [3] nonce             → Clear.nonce
/// [4] payload_hash      → Clear.payload_hash
/// [5] endpoint          → Clear.endpoint
/// [6] event_authority   → #[event_cpi]
/// [7] endpoint_program  → #[event_cpi]
#[event_cpi]
#[derive(Accounts)]
#[instruction(params: ClearParams)]
pub struct Clear<'info> {
    /// OApp PDA or delegate.
    pub signer: Signer<'info>,

    #[account(
        seeds = [OAPP_SEED, params.receiver.as_ref()],
        bump = oapp_registry.bump,
        constraint = signer.key() == params.receiver
            || signer.key() == oapp_registry.delegate,
    )]
    pub oapp_registry: Account<'info, OAppRegistry>,

    #[account(
        seeds = [
            NONCE_SEED,
            params.receiver.as_ref(),
            &params.src_eid.to_be_bytes(),
            &params.sender[..],
        ],
        bump = nonce.bump,
        constraint = params.nonce <= nonce.inbound_nonce,
    )]
    pub nonce: Account<'info, Nonce>,

    /// Close PayloadHash and return lamports to endpoint PDA.
    /// NOTE: No pending_inbound_nonce here. The real Clear struct does NOT have it.
    /// get_accounts_for_clear() returns 8 accounts: [program, signer, oapp_registry,
    /// nonce, payload_hash, endpoint, event_auth, program]. Position 4 = payload_hash.
    #[account(
        mut,
        seeds = [
            PAYLOAD_HASH_SEED,
            params.receiver.as_ref(),
            &params.src_eid.to_be_bytes(),
            &params.sender[..],
            &params.nonce.to_be_bytes(),
        ],
        bump = payload_hash.bump,
        close = endpoint,
    )]
    pub payload_hash: Account<'info, PayloadHash>,

    #[account(
        mut,
        seeds = [ENDPOINT_SEED],
        bump = endpoint.bump,
    )]
    pub endpoint: Account<'info, EndpointSettings>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct ClearParams {
    pub receiver: Pubkey,
    pub src_eid: u32,
    pub sender: [u8; 32],
    pub nonce: u64,
    pub guid: [u8; 32],
    pub message: Vec<u8>,
}

impl Clear<'_> {
    pub fn apply(ctx: &mut Context<Clear>, params: &ClearParams) -> Result<[u8; 32]> {
        require!(!ctx.accounts.endpoint.paused, MockEndpointError::Paused);

        let expected_hash = compute_payload_hash(&params.guid, &params.message);
        require!(
            ctx.accounts.payload_hash.hash == expected_hash,
            MockEndpointError::InvalidPayloadHash,
        );

        msg!("clear: nonce={}, receiver={}", params.nonce, params.receiver);
        Ok(expected_hash)
    }
}

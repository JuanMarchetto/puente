use anchor_lang::prelude::*;
use solana_keccak_hasher::hash as keccak_hash;
use crate::state::*;

/// MOCK-ONLY: Create PayloadHash PDA and increment inbound_nonce.
/// Combines real init_verify + verify into one step.
/// Called by the relay before invoking OApp's lz_receive.
#[derive(Accounts)]
#[instruction(params: MockVerifyParams)]
pub struct MockVerify<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        mut,
        seeds = [
            NONCE_SEED,
            params.receiver.as_ref(),
            &params.src_eid.to_be_bytes(),
            &params.sender[..],
        ],
        bump = nonce.bump,
    )]
    pub nonce: Account<'info, Nonce>,

    #[account(
        init,
        payer = payer,
        space = 8 + PayloadHash::INIT_SPACE,
        seeds = [
            PAYLOAD_HASH_SEED,
            params.receiver.as_ref(),
            &params.src_eid.to_be_bytes(),
            &params.sender[..],
            &params.nonce.to_be_bytes(),
        ],
        bump,
    )]
    pub payload_hash: Account<'info, PayloadHash>,

    #[account(
        mut,
        seeds = [ENDPOINT_SEED],
        bump = endpoint.bump,
    )]
    pub endpoint: Account<'info, EndpointSettings>,

    pub system_program: Program<'info, System>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct MockVerifyParams {
    pub src_eid: u32,
    pub sender: [u8; 32],
    pub receiver: Pubkey,
    pub nonce: u64,
    pub guid: [u8; 32],
    pub message: Vec<u8>,
}

impl MockVerify<'_> {
    pub fn apply(ctx: &mut Context<MockVerify>, params: &MockVerifyParams) -> Result<()> {
        // Enforce sequential nonce
        let expected_nonce = ctx.accounts.nonce.inbound_nonce + 1;
        require!(
            params.nonce == expected_nonce,
            crate::instructions::send::MockEndpointError::NonceMismatch,
        );

        // Increment inbound nonce
        ctx.accounts.nonce.inbound_nonce = params.nonce;

        // Set payload hash = keccak256(guid || message)
        let hash = compute_payload_hash(&params.guid, &params.message);
        ctx.accounts.payload_hash.hash = hash;
        ctx.accounts.payload_hash.bump = ctx.bumps.payload_hash;

        msg!(
            "mock_verify: nonce={}, receiver={}",
            params.nonce,
            params.receiver,
        );
        Ok(())
    }
}

/// keccak256(guid || message) — matches real endpoint's hash_payload().
pub fn compute_payload_hash(guid: &[u8; 32], message: &[u8]) -> [u8; 32] {
    let mut data = Vec::with_capacity(32 + message.len());
    data.extend_from_slice(guid);
    data.extend_from_slice(message);
    keccak_hash(&data).to_bytes()
}

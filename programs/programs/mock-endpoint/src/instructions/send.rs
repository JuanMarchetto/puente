use anchor_lang::prelude::*;
use solana_keccak_hasher::hash as keccak_hash;
use crate::state::*;

/// Send a cross-chain message. Account layout matches real endpoint's Send
/// for CPI compatibility. Messagelib accounts are accepted but ignored.
#[event_cpi]
#[derive(Accounts)]
#[instruction(params: SendParams)]
pub struct Send<'info> {
    /// OApp PDA that signs the send.
    pub sender: Signer<'info>,

    /// CHECK: Messagelib program — accepted but ignored by mock.
    pub send_library_program: UncheckedAccount<'info>,

    /// CHECK: SendLibraryConfig PDA — must exist for account resolution.
    #[account(
        seeds = [SEND_LIBRARY_CONFIG_SEED, sender.key().as_ref(), &params.dst_eid.to_be_bytes()],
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

    #[account(
        mut,
        seeds = [
            NONCE_SEED,
            sender.key().as_ref(),
            &params.dst_eid.to_be_bytes(),
            &params.receiver[..],
        ],
        bump = nonce.bump,
    )]
    pub nonce: Account<'info, Nonce>,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize)]
pub struct SendParams {
    pub dst_eid: u32,
    pub receiver: [u8; 32],
    pub message: Vec<u8>,
    pub options: Vec<u8>,
    pub native_fee: u64,
    pub lz_token_fee: u64,
}

/// Return type matching real endpoint's MessagingReceipt.
#[derive(Clone, AnchorSerialize, AnchorDeserialize, Default)]
pub struct MessagingReceipt {
    pub guid: [u8; 32],
    pub nonce: u64,
    pub fee: MessagingFee,
}

#[derive(Clone, AnchorSerialize, AnchorDeserialize, Default)]
pub struct MessagingFee {
    pub native_fee: u64,
    pub lz_token_fee: u64,
}

impl Send<'_> {
    pub fn apply(ctx: &mut Context<Send>, params: &SendParams) -> Result<MessagingReceipt> {
        require!(!ctx.accounts.endpoint.paused, MockEndpointError::Paused);

        // Increment nonce
        ctx.accounts.nonce.outbound_nonce += 1;
        let nonce_val = ctx.accounts.nonce.outbound_nonce;

        // Compute GUID (same formula as real endpoint)
        let guid = compute_guid(
            nonce_val,
            ctx.accounts.endpoint.eid,
            ctx.accounts.sender.key(),
            params.dst_eid,
            params.receiver,
        );

        // NOTE: Fee transfer omitted in mock for simplicity.
        // In production, fees flow through the MessageLib.
        // The mock logs the fee amount for CU reporting.

        let fee = MessagingFee {
            native_fee: params.native_fee,
            lz_token_fee: 0,
        };

        // Emit PacketSent event via emit_cpi! for relay detection.
        // The real endpoint also uses emit_cpi! — there is no on-chain Outbox state.
        // The relay monitors transaction logs for this event.
        emit_cpi!(PacketSent {
            nonce: nonce_val,
            src_eid: ctx.accounts.endpoint.eid,
            sender: ctx.accounts.sender.key(),
            dst_eid: params.dst_eid,
            receiver: params.receiver,
            guid,
            message: params.message.clone(),
            options: params.options.clone(),
            native_fee: params.native_fee,
        });

        Ok(MessagingReceipt {
            guid,
            nonce: nonce_val,
            fee,
        })
    }
}

/// Compute GUID exactly as real endpoint does.
/// keccak256(nonce_BE || src_eid_BE || sender || dst_eid_BE || receiver)
pub fn compute_guid(
    nonce: u64,
    src_eid: u32,
    sender: Pubkey,
    dst_eid: u32,
    receiver: [u8; 32],
) -> [u8; 32] {
    let mut data = Vec::with_capacity(8 + 4 + 32 + 4 + 32);
    data.extend_from_slice(&nonce.to_be_bytes());
    data.extend_from_slice(&src_eid.to_be_bytes());
    data.extend_from_slice(&sender.to_bytes());
    data.extend_from_slice(&dst_eid.to_be_bytes());
    data.extend_from_slice(&receiver);
    keccak_hash(&data).to_bytes()
}

/// Emitted by send() for relay detection. Matches real endpoint's PacketSentEvent structure.
#[event]
pub struct PacketSent {
    pub nonce: u64,
    pub src_eid: u32,
    pub sender: Pubkey,
    pub dst_eid: u32,
    pub receiver: [u8; 32],
    pub guid: [u8; 32],
    pub message: Vec<u8>,
    pub options: Vec<u8>,
    pub native_fee: u64,
}

#[error_code]
pub enum MockEndpointError {
    #[msg("Bridge is paused")]
    Paused,
    #[msg("Invalid payload hash")]
    InvalidPayloadHash,
    #[msg("Nonce mismatch — expected sequential delivery")]
    NonceMismatch,
    #[msg("Compose already received")]
    ComposeAlreadyReceived,
}

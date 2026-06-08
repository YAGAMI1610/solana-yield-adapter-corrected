// programs/dispatcher/src/lib.rs
//
// Core Dispatcher Program
//
// Entry point for all yield adapter interactions.  The dispatcher:
//   1. Looks up the requested adapter in the on-chain registry.
//   2. Verifies the adapter is active (not paused/removed).
//   3. Forwards a standardised CPI call to the adapter program.
//   4. Reads back the AdapterResult from CPI return-data.
//   5. Emits a standardised event and stores a per-user position record.
//
// Security properties
//   • Every adapter program ID is verified against the registry PDA.
//   • Reentrancy guard via `in_flight` flag on DispatcherState.
//   • All PDAs validated with explicit seeds + bumps.
//   • No mutable state is left partially-written on error (Anchor reverts).

use anchor_lang::prelude::*;
use anchor_spl::token::{Token, TokenAccount, Mint};
use yield_adapter_interface::{
    AdapterResult, AdapterError, AdapterStatus,
    REGISTRY_AUTHORITY_SEED, ADAPTER_META_SEED, DISPATCHER_STATE_SEED,
};
use registry::AdapterMeta;

declare_id!("9AaCxTV5xrrJUfnn9Sbrx2VExY9Wk2LiGT6oQS5a2URQ");

// ─────────────────────────────────────────────────────────────
//  Adapter CPI discriminators
//  (first 8 bytes of sha256("global:<method_name>") per Anchor convention)
// ─────────────────────────────────────────────────────────────

const ADAPTER_DEPOSIT_DISCRIMINATOR:      [u8; 8] = [242, 35, 198, 137, 82, 225, 242, 182];
const ADAPTER_WITHDRAW_DISCRIMINATOR:     [u8; 8] = [183, 18, 70, 156, 148, 109, 161, 34];
const ADAPTER_CURRENT_VALUE_DISCRIMINATOR:[u8; 8] = [99, 39, 161, 200, 4, 59, 91, 77];

// ─────────────────────────────────────────────────────────────
//  Program
// ─────────────────────────────────────────────────────────────

#[program]
pub mod dispatcher {
    use super::*;

    /// Initialise the dispatcher singleton.  Called once after deployment.
    pub fn initialize(ctx: Context<InitializeDispatcher>) -> Result<()> {
        let state = &mut ctx.accounts.dispatcher_state;
        state.governance       = ctx.accounts.governance.key();
        state.registry_program = ctx.accounts.registry_program.key();
        state.paused           = false;
        state.in_flight        = false;
        state.total_deposits   = 0;
        state.total_withdrawals = 0;
        state.bump             = ctx.bumps.dispatcher_state;
        emit!(DispatcherInitialised {
            governance:       state.governance,
            registry_program: state.registry_program,
            timestamp:        Clock::get()?.unix_timestamp,
        });
        Ok(())
    }

    pub fn pause(ctx: Context<GovernanceOnly>) -> Result<()> {
        ctx.accounts.dispatcher_state.paused = true;
        Ok(())
    }

    pub fn resume(ctx: Context<GovernanceOnly>) -> Result<()> {
        ctx.accounts.dispatcher_state.paused = false;
        Ok(())
    }

    pub fn deposit<'info>(
        ctx: Context<'_, '_, '_, 'info, Dispatch<'info>>,
        amount: u64,
        min_shares_out: u64,
    ) -> Result<()> {
        require!(amount > 0, AdapterError::ZeroDepositAmount);
        require!(!ctx.accounts.dispatcher_state.paused, AdapterError::DispatcherPaused);
        require!(!ctx.accounts.dispatcher_state.in_flight, AdapterError::Reentrancy);

        validate_adapter(&ctx.accounts.adapter_meta)?;
        let meta = &ctx.accounts.adapter_meta;
        require!(meta.status == AdapterStatus::Active, AdapterError::AdapterPaused);

        ctx.accounts.dispatcher_state.in_flight = true;

        let result = dispatch_deposit_cpi(&ctx, amount, min_shares_out)?;

        require!(result.shares_amount >= min_shares_out, AdapterError::SlippageExceeded);

        if !ctx.accounts.user_position.initialised {
            ctx.accounts.user_position.owner       = ctx.accounts.user.key();
            ctx.accounts.user_position.adapter     = meta.program_id;
            ctx.accounts.user_position.mint        = meta.underlying_mint;
            ctx.accounts.user_position.initialised = true;
        }

        let new_shares = ctx.accounts.user_position.shares_held
            .checked_add(result.shares_amount)
            .ok_or(AdapterError::MathOverflow)?;
        ctx.accounts.user_position.shares_held = new_shares;
        ctx.accounts.user_position.last_deposit_ts = Clock::get()?.unix_timestamp;

        let new_total = ctx.accounts.dispatcher_state.total_deposits
            .checked_add(amount)
            .ok_or(AdapterError::MathOverflow)?;
        ctx.accounts.dispatcher_state.total_deposits = new_total;
        ctx.accounts.dispatcher_state.in_flight = false;

        emit!(DepositCompleted {
            user:          ctx.accounts.user.key(),
            adapter:       meta.program_id,
            amount_in:     amount,
            shares_out:    result.shares_amount,
            current_value: result.current_value,
            timestamp:     result.timestamp,
        });
        Ok(())
    }

    pub fn withdraw<'info>(
        ctx: Context<'_, '_, '_, 'info, Dispatch<'info>>,
        shares: u64,
        min_underlying_out: u64,
    ) -> Result<()> {
        require!(shares > 0, AdapterError::ZeroWithdrawalAmount);
        require!(!ctx.accounts.dispatcher_state.paused, AdapterError::DispatcherPaused);
        require!(!ctx.accounts.dispatcher_state.in_flight, AdapterError::Reentrancy);

        validate_adapter(&ctx.accounts.adapter_meta)?;
        let meta = &ctx.accounts.adapter_meta;
        require!(meta.status != AdapterStatus::Removed, AdapterError::AdapterRemoved);

        require!(ctx.accounts.user_position.initialised, AdapterError::PositionNotInitialised);
        require!(ctx.accounts.user_position.shares_held >= shares, AdapterError::InsufficientShares);

        ctx.accounts.dispatcher_state.in_flight = true;

        let result = dispatch_withdraw_cpi(&ctx, shares, min_underlying_out)?;

        require!(result.underlying_amount >= min_underlying_out, AdapterError::SlippageExceeded);

        let new_shares = ctx.accounts.user_position.shares_held
            .checked_sub(shares)
            .ok_or(AdapterError::InsufficientShares)?;
        ctx.accounts.user_position.shares_held = new_shares;
        ctx.accounts.user_position.last_withdraw_ts = Clock::get()?.unix_timestamp;

        let new_total = ctx.accounts.dispatcher_state.total_withdrawals
            .checked_add(result.underlying_amount)
            .ok_or(AdapterError::MathOverflow)?;
        ctx.accounts.dispatcher_state.total_withdrawals = new_total;
        ctx.accounts.dispatcher_state.in_flight = false;

        emit!(WithdrawalCompleted {
            user:           ctx.accounts.user.key(),
            adapter:        meta.program_id,
            shares_in:      shares,
            underlying_out: result.underlying_amount,
            current_value:  result.current_value,
            timestamp:      result.timestamp,
        });
        Ok(())
    }

    pub fn current_value<'info>(
        ctx: Context<'_, '_, '_, 'info, DispatchQuery<'info>>,
        shares: u64,
    ) -> Result<AdapterResult> {
        validate_adapter(&ctx.accounts.adapter_meta)?;
        let meta = &ctx.accounts.adapter_meta;
        require!(meta.status != AdapterStatus::Removed, AdapterError::AdapterRemoved);
        let result = dispatch_current_value_cpi(&ctx, shares)?;
        Ok(result)
    }
}


fn validate_adapter(adapter_meta: &AdapterMeta) -> Result<()> {
    require!(adapter_meta.status != AdapterStatus::Removed, AdapterError::AdapterRemoved);
    Ok(())
}

// ─────────────────────────────────────────────────────────────
//  CPI dispatch helpers
//
//  Each adapter program exposes the same instruction interface (discriminator
//  + serialised arguments).  We construct the instruction data manually here
//  because we cannot import each adapter as a typed CPI dependency without
//  creating circular dependency chains.
// ─────────────────────────────────────────────────────────────

fn dispatch_deposit_cpi<'info>(
    ctx: &Context<'_, '_, '_, 'info, Dispatch<'info>>,
    amount: u64,
    min_shares_out: u64,
) -> Result<AdapterResult> {
    let adapter_program = &ctx.accounts.adapter_program;

    // Instruction data: discriminator ++ amount ++ min_shares_out
    let mut data = ADAPTER_DEPOSIT_DISCRIMINATOR.to_vec();
    data.extend_from_slice(&amount.to_le_bytes());
    data.extend_from_slice(&min_shares_out.to_le_bytes());

    let accounts = build_cpi_account_metas(ctx);

    let ix = solana_program::instruction::Instruction {
        program_id: adapter_program.key(),
        accounts,
        data,
    };

    let account_infos = ctx.remaining_accounts.to_vec();
    solana_program::program::invoke(&ix, &account_infos)
        .map_err(|_| AdapterError::AdapterCpiFailed)?;

    read_adapter_return_data()
}

fn dispatch_withdraw_cpi<'info>(
    ctx: &Context<'_, '_, '_, 'info, Dispatch<'info>>,
    shares: u64,
    min_underlying_out: u64,
) -> Result<AdapterResult> {
    let adapter_program = &ctx.accounts.adapter_program;

    let mut data = ADAPTER_WITHDRAW_DISCRIMINATOR.to_vec();
    data.extend_from_slice(&shares.to_le_bytes());
    data.extend_from_slice(&min_underlying_out.to_le_bytes());

    let accounts = build_cpi_account_metas(ctx);

    let ix = solana_program::instruction::Instruction {
        program_id: adapter_program.key(),
        accounts,
        data,
    };

    let account_infos = ctx.remaining_accounts.to_vec();
    solana_program::program::invoke(&ix, &account_infos)
        .map_err(|_| AdapterError::AdapterCpiFailed)?;

    read_adapter_return_data()
}

fn dispatch_current_value_cpi<'info>(
    ctx: &Context<'_, '_, '_, 'info, DispatchQuery<'info>>,
    shares: u64,
) -> Result<AdapterResult> {
    let adapter_program = &ctx.accounts.adapter_program;

    let mut data = ADAPTER_CURRENT_VALUE_DISCRIMINATOR.to_vec();
    data.extend_from_slice(&shares.to_le_bytes());

    // For read-only queries we pass minimal accounts
    let accounts: Vec<solana_program::instruction::AccountMeta> = ctx
        .remaining_accounts
        .iter()
        .map(|a| {
            if a.is_writable {
                solana_program::instruction::AccountMeta::new(a.key(), a.is_signer)
            } else {
                solana_program::instruction::AccountMeta::new_readonly(a.key(), a.is_signer)
            }
        })
        .collect();

    let ix = solana_program::instruction::Instruction {
        program_id: adapter_program.key(),
        accounts,
        data,
    };

    solana_program::program::invoke(&ix, ctx.remaining_accounts)
        .map_err(|_| AdapterError::AdapterCpiFailed)?;

    read_adapter_return_data()
}

fn build_cpi_account_metas<'info>(ctx: &Context<'_, '_, '_, 'info, Dispatch<'info>>)
    -> Vec<solana_program::instruction::AccountMeta>
{
    ctx.remaining_accounts
        .iter()
        .map(|a| {
            if a.is_writable {
                solana_program::instruction::AccountMeta::new(a.key(), a.is_signer)
            } else {
                solana_program::instruction::AccountMeta::new_readonly(a.key(), a.is_signer)
            }
        })
        .collect()
}

fn read_adapter_return_data() -> Result<AdapterResult> {
    let (prog_id, data) = solana_program::program::get_return_data()
        .ok_or(AdapterError::InvalidReturnData)?;
    // We don't enforce which program set the return data here since
    // CPI already guarantees the program invoked is the adapter.
    let _ = prog_id;
    AdapterResult::try_from_return_data(&data)
}

// ─────────────────────────────────────────────────────────────
//  Account structs
// ─────────────────────────────────────────────────────────────

#[account]
#[derive(Default)]
pub struct DispatcherState {
    pub governance:         Pubkey,
    pub registry_program:   Pubkey,
    /// Emergency pause flag.
    pub paused:             bool,
    /// Reentrancy guard – set true while a CPI is in flight.
    pub in_flight:          bool,
    /// Cumulative tokens deposited (informational).
    pub total_deposits:     u64,
    /// Cumulative tokens withdrawn (informational).
    pub total_withdrawals:  u64,
    pub bump:               u8,
    pub _padding:           [u8; 6],
}

impl DispatcherState {
    pub const LEN: usize = 8 + 32 + 32 + 1 + 1 + 8 + 8 + 1 + 6;
}

/// Tracks a user's aggregate position within a single adapter.
#[account]
#[derive(Default)]
pub struct UserPosition {
    pub owner:            Pubkey,
    pub adapter:          Pubkey,
    pub mint:             Pubkey,
    /// Total shares/LP tokens held.
    pub shares_held:      u64,
    pub last_deposit_ts:  i64,
    pub last_withdraw_ts: i64,
    pub initialised:      bool,
    pub bump:             u8,
    pub _padding:         [u8; 6],
}

impl UserPosition {
    pub const LEN: usize = 8 + 32 + 32 + 32 + 8 + 8 + 8 + 1 + 1 + 6;
}

// ─────────────────────────────────────────────────────────────
//  Contexts
// ─────────────────────────────────────────────────────────────

#[derive(Accounts)]
pub struct InitializeDispatcher<'info> {
    #[account(
        init,
        payer  = governance,
        space  = DispatcherState::LEN,
        seeds  = [DISPATCHER_STATE_SEED],
        bump,
    )]
    pub dispatcher_state: Account<'info, DispatcherState>,

    #[account(mut)]
    pub governance: Signer<'info>,

    /// CHECK: Just storing the program ID for validation.
    pub registry_program: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct GovernanceOnly<'info> {
    #[account(
        mut,
        seeds  = [DISPATCHER_STATE_SEED],
        bump   = dispatcher_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub dispatcher_state: Account<'info, DispatcherState>,
    pub governance: Signer<'info>,
}

/// Context for state-changing dispatch operations (deposit / withdraw).
#[derive(Accounts)]
pub struct Dispatch<'info> {
    #[account(
        mut,
        seeds = [DISPATCHER_STATE_SEED],
        bump  = dispatcher_state.bump,
    )]
    pub dispatcher_state: Account<'info, DispatcherState>,

    /// Adapter metadata from the registry – validated via PDA seeds.
    #[account(
        seeds  = [ADAPTER_META_SEED, adapter_program.key().as_ref()],
        bump   = adapter_meta.bump,
        seeds::program = dispatcher_state.registry_program,
        constraint = adapter_meta.program_id == adapter_program.key()
            @ AdapterError::AdapterProgramMismatch,
    )]
    pub adapter_meta: Account<'info, AdapterMeta>,

    /// CHECK: The adapter program; ID verified against adapter_meta.
    pub adapter_program: UncheckedAccount<'info>,

    /// Per-user position account.
    #[account(
        init_if_needed,
        payer  = user,
        space  = UserPosition::LEN,
        seeds  = [b"user_position", user.key().as_ref(), adapter_program.key().as_ref()],
        bump,
    )]
    pub user_position: Account<'info, UserPosition>,

    /// User's source / destination token account.
    #[account(
        mut,
        constraint = user_token_account.owner == user.key() @ AdapterError::InvalidAccountOwner,
        constraint = user_token_account.mint  == adapter_meta.underlying_mint @ AdapterError::TokenMintMismatch,
    )]
    pub user_token_account: Account<'info, TokenAccount>,

    #[account(mut)]
    pub user: Signer<'info>,

    pub token_program:  Program<'info, Token>,
    pub system_program: Program<'info, System>,

    // Adapter-specific accounts passed as remaining_accounts.
}

/// Context for read-only current_value queries.
#[derive(Accounts)]
pub struct DispatchQuery<'info> {
    #[account(
        seeds = [DISPATCHER_STATE_SEED],
        bump  = dispatcher_state.bump,
    )]
    pub dispatcher_state: Account<'info, DispatcherState>,

    #[account(
        seeds  = [ADAPTER_META_SEED, adapter_program.key().as_ref()],
        bump   = adapter_meta.bump,
        seeds::program = dispatcher_state.registry_program,
        constraint = adapter_meta.program_id == adapter_program.key()
            @ AdapterError::AdapterProgramMismatch,
    )]
    pub adapter_meta: Account<'info, AdapterMeta>,

    /// CHECK: Adapter program ID verified against adapter_meta.
    pub adapter_program: UncheckedAccount<'info>,

    pub user: Signer<'info>,
}

// ─────────────────────────────────────────────────────────────
//  Events
// ─────────────────────────────────────────────────────────────

#[event]
pub struct DispatcherInitialised {
    pub governance:       Pubkey,
    pub registry_program: Pubkey,
    pub timestamp:        i64,
}

#[event]
pub struct DispatcherPaused  { pub timestamp: i64 }
#[event]
pub struct DispatcherResumed { pub timestamp: i64 }

#[event]
pub struct DepositCompleted {
    pub user:          Pubkey,
    pub adapter:       Pubkey,
    pub amount_in:     u64,
    pub shares_out:    u64,
    pub current_value: u64,
    pub timestamp:     i64,
}

#[event]
pub struct WithdrawalCompleted {
    pub user:           Pubkey,
    pub adapter:        Pubkey,
    pub shares_in:      u64,
    pub underlying_out: u64,
    pub current_value:  u64,
    pub timestamp:      i64,
}

#[event]
pub struct ValueQueried {
    pub user:          Pubkey,
    pub adapter:       Pubkey,
    pub shares:        u64,
    pub current_value: u64,
    pub timestamp:     i64,
}

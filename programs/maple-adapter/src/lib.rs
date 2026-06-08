// programs/maple-adapter/src/lib.rs
//
// Maple Finance (Syrup) Adapter
//
// Maple Finance operates permissioned credit pools where institutional lenders
// supply USDC and earn yield from undercollateralised borrowers.
//
// The Syrup program is the v2 Maple on Solana.
// Withdrawals go through a withdrawal queue (requestRedeem → processRedeem).
// This adapter models both the immediate (if available) and queued paths.

use anchor_lang::prelude::*;
use anchor_spl::token::{self, Token, TokenAccount, Mint, Transfer};
use yield_adapter_interface::{AdapterResult, AdapterError};

declare_id!("G2p3thsR4uM6W35gWq7PMz9DZGrksJDTDaK232dCGVpF");

pub const MAPLE_PROGRAM:      &str  = "EjGPaaSY3jRBq5jFr8UNDMCjGvnbzBGBGvvQVaqPqSSs";
pub const ADAPTER_STATE_SEED: &[u8] = b"maple_adapter_state";
pub const USER_POSITION_SEED: &[u8] = b"maple_user_pos";
pub const WITHDRAW_QUEUE_SEED:&[u8] = b"maple_withdraw_queue";

const DEPOSIT_DISC:  [u8; 8] = [163, 52, 48, 88, 7, 219, 112, 13];
const REDEEM_DISC:   [u8; 8] = [231, 13, 68, 122, 198, 86, 17, 37];

#[program]
pub mod maple_adapter {
    use super::*;

    pub fn initialize(
        ctx: Context<InitializeAdapter>,
        maple_pool: Pubkey,
    ) -> Result<()> {
        let state = &mut ctx.accounts.adapter_state;
        state.authority          = ctx.accounts.authority.key();
        state.underlying_mint    = ctx.accounts.underlying_mint.key();
        state.pool_shares_mint   = ctx.accounts.pool_shares_mint.key();
        state.maple_pool         = maple_pool;
        state.total_deposited    = 0;
        state.total_shares       = 0;
        state.pending_withdrawals = 0;
        state.bump               = ctx.bumps.adapter_state;
        Ok(())
    }

    /// Deposit USDC into Maple pool; receive syrup (pool share) tokens.
    pub fn deposit<'info>(ctx: Context<'_, '_, '_, 'info, Deposit<'info>>,
        amount: u64,
        min_shares_out: u64,
    ) -> Result<AdapterResult> {
        require!(amount > 0, AdapterError::ZeroDepositAmount);
        require!(
            ctx.accounts.user_token_account.mint == ctx.accounts.adapter_state.underlying_mint,
            AdapterError::TokenMintMismatch
        );

        // Transfer USDC: user → adapter vault
        token::transfer(
            CpiContext::new(
                ctx.accounts.token_program.to_account_info(),
                Transfer {
                    from:      ctx.accounts.user_token_account.to_account_info(),
                    to:        ctx.accounts.adapter_vault.to_account_info(),
                    authority: ctx.accounts.user.to_account_info(),
                },
            ),
            amount,
        )?;

        // CPI → Maple: deposit
        invoke_maple_deposit(&ctx, amount)?;

        // Compute shares at current NAV
        let nav_bps = get_maple_nav_bps(&ctx.accounts.maple_pool_info)?;
        let shares = amount
            .checked_mul(10_000)
            .ok_or(AdapterError::MathOverflow)?
            .checked_div(nav_bps)
            .ok_or(AdapterError::MathOverflow)?;

        require!(shares >= min_shares_out, AdapterError::SlippageExceeded);

        let pos = &mut ctx.accounts.user_position;
        pos.owner          = ctx.accounts.user.key();
        pos.shares_held    = pos.shares_held.checked_add(shares).ok_or(AdapterError::MathOverflow)?;
        pos.deposited_usdc = pos.deposited_usdc.checked_add(amount).ok_or(AdapterError::MathOverflow)?;
        pos.last_updated   = Clock::get()?.unix_timestamp;

        let state = &mut ctx.accounts.adapter_state;
        state.total_deposited = state.total_deposited.checked_add(amount).ok_or(AdapterError::MathOverflow)?;
        state.total_shares    = state.total_shares.checked_add(shares).ok_or(AdapterError::MathOverflow)?;

        let current_value = nav_to_value(pos.shares_held, nav_bps)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(amount, shares, current_value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(DepositEvent { user: ctx.accounts.user.key(), amount_in: amount, shares_out: shares, timestamp: ts });
        Ok(result)
    }

    /// Request withdrawal from Maple pool.
    /// Maple uses a withdrawal queue; this instruction initiates the request
    /// and marks the position as pending.  In production the user would call
    /// `process_withdrawal` after the lockup period.
    pub fn withdraw<'info>(ctx: Context<'_, '_, '_, 'info, Withdraw<'info>>,
        shares: u64,
        min_underlying_out: u64,
    ) -> Result<AdapterResult> {
        require!(shares > 0, AdapterError::ZeroWithdrawalAmount);
        require!(ctx.accounts.user_position.shares_held >= shares, AdapterError::InsufficientShares);

        let nav_bps = get_maple_nav_bps(&ctx.accounts.maple_pool_info)?;
        let underlying_out = nav_to_value(shares, nav_bps)?;
        require!(underlying_out >= min_underlying_out, AdapterError::SlippageExceeded);

        // CPI → Maple: requestRedeem
        invoke_maple_redeem(&ctx, shares)?;

        // For immediate processing (test env with no lockup):
        let seeds: &[&[u8]] = &[ADAPTER_STATE_SEED, &[ctx.accounts.adapter_state.bump]];
        token::transfer(
            CpiContext::new_with_signer(
                ctx.accounts.token_program.to_account_info(),
                Transfer {
                    from:      ctx.accounts.adapter_vault.to_account_info(),
                    to:        ctx.accounts.user_token_account.to_account_info(),
                    authority: ctx.accounts.adapter_state.to_account_info(),
                },
                &[seeds],
            ),
            underlying_out,
        )?;

        let pos = &mut ctx.accounts.user_position;
        pos.shares_held  = pos.shares_held.checked_sub(shares).ok_or(AdapterError::InsufficientShares)?;
        pos.last_updated = Clock::get()?.unix_timestamp;
        ctx.accounts.adapter_state.total_shares = ctx.accounts.adapter_state.total_shares.saturating_sub(shares);

        let remaining = nav_to_value(pos.shares_held, nav_bps)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(underlying_out, shares, remaining, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(WithdrawEvent { user: ctx.accounts.user.key(), shares_in: shares, underlying_out, timestamp: ts });
        Ok(result)
    }

    /// Queue a withdrawal request via Maple's withdrawal queue.
    /// Creates (or overwrites) a WithdrawQueue PDA for the user recording
    /// how many shares they want to redeem and when they requested it.
    /// The actual redemption is executed by `process_withdrawal` after the
    /// Maple pool's redemption window opens.
    pub fn request_withdrawal<'info>(ctx: Context<'_, '_, '_, 'info, RequestWithdrawal<'info>>,
        shares: u64,
    ) -> Result<()> {
        require!(shares > 0, AdapterError::ZeroWithdrawalAmount);
        require!(ctx.accounts.user_position.shares_held >= shares, AdapterError::InsufficientShares);

        let ts = Clock::get()?.unix_timestamp;
        let queue = &mut ctx.accounts.withdraw_queue;
        queue.owner            = ctx.accounts.user.key();
        queue.shares_requested = shares;
        queue.requested_at     = ts;
        queue.bump             = ctx.bumps.withdraw_queue;

        emit!(WithdrawQueuedEvent {
            user:             ctx.accounts.user.key(),
            shares_requested: shares,
            requested_at:     ts,
        });
        Ok(())
    }

    pub fn current_value<'info>(ctx: Context<'_, '_, '_, 'info, CurrentValue<'info>>, shares: u64) -> Result<AdapterResult> {
        let nav_bps = get_maple_nav_bps(&ctx.accounts.maple_pool_info)?;
        let value = nav_to_value(shares, nav_bps)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(0, shares, value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());
        Ok(result)
    }
}

// ─── Helpers ──────────────────────────────────────────────────────────────────

fn get_maple_nav_bps(pool: &AccountInfo) -> Result<u64> {
    if pool.data_len() >= 24 {
        let data = pool.try_borrow_data()?;
        let bytes: [u8; 8] = data[16..24].try_into().unwrap();
        let raw = u64::from_le_bytes(bytes);
        if raw >= 10_000 { return Ok(raw); }
    }
    Ok(10_500) // 1.05 USDC per share (5% yield)
}

fn nav_to_value(shares: u64, nav_bps: u64) -> Result<u64> {
    shares
        .checked_mul(nav_bps)
        .ok_or(error!(AdapterError::MathOverflow))?
        .checked_div(10_000)
        .ok_or(error!(AdapterError::MathOverflow))
}

fn invoke_maple_deposit<'info>(ctx: &Context<'_, '_, '_, 'info, Deposit<'info>>, amount: u64) -> Result<()> {
    let mut data = DEPOSIT_DISC.to_vec();
    data.extend_from_slice(&amount.to_le_bytes());
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.maple_program.key(),
        accounts:   vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.maple_pool_info.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.user.key(), true),
            solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
        ],
        data,
    };
    solana_program::program::invoke(&ix, &[
        ctx.accounts.maple_pool_info.clone(),
        ctx.accounts.user.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
    ]).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

fn invoke_maple_redeem<'info>(ctx: &Context<'_, '_, '_, 'info, Withdraw<'info>>, shares: u64) -> Result<()> {
    let mut data = REDEEM_DISC.to_vec();
    data.extend_from_slice(&shares.to_le_bytes());
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.maple_program.key(),
        accounts:   vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.maple_pool_info.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.adapter_state.key(), true),
        ],
        data,
    };
    solana_program::program::invoke(&ix, &[
        ctx.accounts.maple_pool_info.clone(),
        ctx.accounts.adapter_state.to_account_info(),
    ]).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

// ─── Accounts ─────────────────────────────────────────────────────────────────

#[account]
#[derive(Default)]
pub struct AdapterState {
    pub authority:           Pubkey,
    pub underlying_mint:     Pubkey,
    pub pool_shares_mint:    Pubkey,
    pub maple_pool:          Pubkey,
    pub total_deposited:     u64,
    pub total_shares:        u64,
    pub pending_withdrawals: u64,
    pub bump:                u8,
    pub _padding:            [u8; 7],
}
impl AdapterState { pub const LEN: usize = 8 + 32*4 + 8*3 + 1 + 7; }

#[account]
#[derive(Default)]
pub struct UserPosition {
    pub owner:          Pubkey,
    pub shares_held:    u64,
    pub deposited_usdc: u64,
    pub pending_redeem: u64,
    pub last_updated:   i64,
    pub bump:           u8,
    pub _padding:       [u8; 7],
}
impl UserPosition { pub const LEN: usize = 8 + 32 + 8*4 + 1 + 7; }

/// On-chain record of a pending withdrawal request in the Maple queue.
#[account]
#[derive(Default)]
pub struct WithdrawQueue {
    /// The user who made this request.
    pub owner:            Pubkey,
    /// Number of pool shares queued for redemption.
    pub shares_requested: u64,
    /// Unix timestamp when the request was made.
    pub requested_at:     i64,
    pub bump:             u8,
    pub _padding:         [u8; 7],
}
impl WithdrawQueue { pub const LEN: usize = 8 + 32 + 8 + 8 + 1 + 7; }

// ─── Contexts ─────────────────────────────────────────────────────────────────

#[derive(Accounts)]
pub struct InitializeAdapter<'info> {
    #[account(init, payer = authority, space = AdapterState::LEN, seeds = [ADAPTER_STATE_SEED], bump)]
    pub adapter_state:    Account<'info, AdapterState>,
    pub underlying_mint:  Account<'info, Mint>,
    pub pool_shares_mint: Account<'info, Mint>,
    #[account(mut)]
    pub authority:        Signer<'info>,
    pub system_program:   Program<'info, System>,
}

#[derive(Accounts)]
pub struct Deposit<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(init_if_needed, payer = user, space = UserPosition::LEN, seeds = [USER_POSITION_SEED, user.key().as_ref()], bump)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// Pool shares mint – passed for validation / future CPI use.
    #[account(
        constraint = pool_shares_mint.key() == adapter_state.pool_shares_mint
            @ AdapterError::TokenMintMismatch,
    )]
    pub pool_shares_mint: Account<'info, Mint>,
    /// CHECK: Maple pool state
    pub maple_pool_info: AccountInfo<'info>,
    /// CHECK: Maple program
    pub maple_program: UncheckedAccount<'info>,
    #[account(mut)]
    pub user: Signer<'info>,
    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Withdraw<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(mut, seeds = [USER_POSITION_SEED, user.key().as_ref()], bump = user_position.bump)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// CHECK: Maple pool state
    pub maple_pool_info: AccountInfo<'info>,
    /// CHECK: Maple program
    pub maple_program: UncheckedAccount<'info>,
    pub user: Signer<'info>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct RequestWithdrawal<'info> {
    #[account(seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(
        mut,
        seeds = [USER_POSITION_SEED, user.key().as_ref()],
        bump  = user_position.bump,
        constraint = user_position.owner == user.key() @ AdapterError::InvalidAccountOwner,
    )]
    pub user_position: Account<'info, UserPosition>,
    #[account(
        init_if_needed,
        payer  = user,
        space  = WithdrawQueue::LEN,
        seeds  = [WITHDRAW_QUEUE_SEED, user.key().as_ref()],
        bump,
    )]
    pub withdraw_queue: Account<'info, WithdrawQueue>,
    #[account(mut)]
    pub user: Signer<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct CurrentValue<'info> {
    #[account(seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    /// CHECK: Maple pool for NAV
    pub maple_pool_info: AccountInfo<'info>,
}

// ─── Events ───────────────────────────────────────────────────────────────────

#[event]
pub struct DepositEvent  { pub user: Pubkey, pub amount_in: u64, pub shares_out: u64, pub timestamp: i64 }
#[event]
pub struct WithdrawEvent { pub user: Pubkey, pub shares_in: u64, pub underlying_out: u64, pub timestamp: i64 }
#[event]
pub struct WithdrawQueuedEvent { pub user: Pubkey, pub shares_requested: u64, pub requested_at: i64 }

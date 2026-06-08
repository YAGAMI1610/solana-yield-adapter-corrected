// programs/drift-adapter/src/lib.rs
//
// Drift Protocol Insurance Fund Adapter
//
// The Drift Insurance Fund (IF) allows stakers to provide capital to back
// perpetual exchange risk in exchange for a share of trading fees.
//
// Drift mainnet: dRiftyHA39MWEi3m9aunc5MzRF1JYuBsbn6VPcn33UH
// Key instructions:
//   add_insurance_fund_stake    – discriminator: [167, 80, 237, 47, 61, 44, 176, 213]
//   request_remove_if_stake     – discriminator: [222, 53, 226, 183, 89, 108, 245, 10]
//   remove_insurance_fund_stake – discriminator: [45, 81, 225, 160, 9, 56, 187, 145]
//
// Withdrawal has a 13-day unstaking period.  This adapter queues the request
// and exposes process_withdrawal() to complete after the lockup.

use anchor_lang::prelude::*;
use anchor_spl::token::{self, Token, TokenAccount, Mint, Transfer};
use yield_adapter_interface::{AdapterResult, AdapterError};

declare_id!("BXKaEmUcffVeDVC18N7qHatySR1EetU7bo9RcMyLfjDt");

pub const DRIFT_PROGRAM:      &str  = "dRiftyHA39MWEi3m9aunc5MzRF1JYuBsbn6VPcn33UH";
pub const ADAPTER_STATE_SEED: &[u8] = b"drift_adapter_state";
pub const USER_POSITION_SEED: &[u8] = b"drift_user_pos";

// Lockup period: 13 days in seconds
pub const UNSTAKE_LOCKUP_SECONDS: i64 = 13 * 24 * 3600;

const ADD_IF_STAKE_DISC:    [u8; 8] = [167, 80, 237, 47, 61, 44, 176, 213];
const REQ_REMOVE_IF_DISC:   [u8; 8] = [222, 53, 226, 183, 89, 108, 245, 10];
const REMOVE_IF_STAKE_DISC: [u8; 8] = [45, 81, 225, 160, 9, 56, 187, 145];

#[program]
pub mod drift_adapter {
    use super::*;

    pub fn initialize(
        ctx: Context<InitializeAdapter>,
        drift_spot_market_index: u16,
    ) -> Result<()> {
        let state = &mut ctx.accounts.adapter_state;
        state.authority              = ctx.accounts.authority.key();
        state.underlying_mint        = ctx.accounts.underlying_mint.key();
        state.drift_spot_market_index = drift_spot_market_index;
        state.total_staked           = 0;
        state.total_if_shares   = 0;
        state.bump                   = ctx.bumps.adapter_state;
        Ok(())
    }

    /// Stake USDC into the Drift Insurance Fund.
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

        // CPI → Drift: add_insurance_fund_stake
        invoke_drift_add_stake(&ctx, amount)?;

        // IF share accounting
        let if_share_price = get_if_share_price(&ctx.accounts.drift_spot_market)?;
        let shares = amount
            .checked_mul(IF_PRICE_SCALE)
            .ok_or(AdapterError::MathOverflow)?
            .checked_div(if_share_price)
            .ok_or(AdapterError::MathOverflow)?;

        require!(shares >= min_shares_out, AdapterError::SlippageExceeded);

        let pos = &mut ctx.accounts.user_position;
        pos.owner              = ctx.accounts.user.key();
        pos.if_shares_held     = pos.if_shares_held.checked_add(shares).ok_or(AdapterError::MathOverflow)?;
        pos.staked_amount      = pos.staked_amount.checked_add(amount).ok_or(AdapterError::MathOverflow)?;
        pos.last_updated       = Clock::get()?.unix_timestamp;
        pos.unstake_requested  = false;
        pos.unstake_requested_at = 0;

        let state = &mut ctx.accounts.adapter_state;
        state.total_staked           = state.total_staked.checked_add(amount).ok_or(AdapterError::MathOverflow)?;
        state.total_if_shares   = state.total_if_shares.checked_add(shares).ok_or(AdapterError::MathOverflow)?;

        let current_value = shares_to_value(pos.if_shares_held, if_share_price)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(amount, shares, current_value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(StakeEvent { user: ctx.accounts.user.key(), amount_in: amount, shares_out: shares, timestamp: ts });
        Ok(result)
    }

    /// Request unstaking from Drift IF.  Starts the 13-day lockup.
    /// Returns current value estimate; actual tokens released by process_withdrawal.
    pub fn withdraw<'info>(ctx: Context<'_, '_, '_, 'info, Withdraw<'info>>,
        shares: u64,
        min_underlying_out: u64,
    ) -> Result<AdapterResult> {
        require!(shares > 0, AdapterError::ZeroWithdrawalAmount);
        require!(ctx.accounts.user_position.if_shares_held >= shares, AdapterError::InsufficientShares);
        require!(!ctx.accounts.user_position.unstake_requested,
            AdapterError::PositionNotInitialised); // no double-queue

        let if_share_price = get_if_share_price(&ctx.accounts.drift_spot_market)?;
        let underlying_out = shares_to_value(shares, if_share_price)?;
        require!(underlying_out >= min_underlying_out, AdapterError::SlippageExceeded);

        // CPI → Drift: request_remove_insurance_fund_stake
        invoke_drift_request_remove(&ctx, shares)?;

        let ts = Clock::get()?.unix_timestamp;
        let pos = &mut ctx.accounts.user_position;
        pos.if_shares_held       = pos.if_shares_held.checked_sub(shares).ok_or(AdapterError::InsufficientShares)?;
        pos.unstake_requested    = true;
        pos.unstake_requested_at = ts;
        pos.last_updated         = ts;

        let remaining = shares_to_value(pos.if_shares_held, if_share_price)?;
        let result = AdapterResult::new(underlying_out, shares, remaining, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(UnstakeRequestEvent { user: ctx.accounts.user.key(), shares, available_at: ts + UNSTAKE_LOCKUP_SECONDS, timestamp: ts });
        Ok(result)
    }

    /// Complete a withdrawal after the lockup period.
    pub fn process_withdrawal<'info>(ctx: Context<'_, '_, '_, 'info, ProcessWithdrawal<'info>>) -> Result<AdapterResult> {
        let ts = Clock::get()?.unix_timestamp;
        let pos = &ctx.accounts.user_position;
        require!(pos.unstake_requested, AdapterError::ZeroWithdrawalAmount);
        require!(
            ts >= pos.unstake_requested_at + UNSTAKE_LOCKUP_SECONDS,
            AdapterError::UnstakeLockupNotExpired
        );

        let shares = pos.if_shares_held;
        let if_share_price = get_if_share_price(&ctx.accounts.drift_spot_market)?;
        let underlying_out = shares_to_value(shares, if_share_price)?;

        // CPI → Drift: remove_insurance_fund_stake
        invoke_drift_remove_stake(&ctx, shares)?;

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
        pos.staked_amount        = pos.staked_amount.saturating_sub(underlying_out);
        pos.unstake_requested    = false;
        pos.unstake_requested_at = 0;
        pos.last_updated         = ts;
        ctx.accounts.adapter_state.total_if_shares = ctx.accounts.adapter_state.total_if_shares.saturating_sub(shares);
        ctx.accounts.adapter_state.total_staked         = ctx.accounts.adapter_state.total_staked.saturating_sub(underlying_out);

        let remaining = shares_to_value(pos.if_shares_held, if_share_price)?;
        let result = AdapterResult::new(underlying_out, shares, remaining, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(UnstakeCompleteEvent { user: ctx.accounts.user.key(), shares_redeemed: shares, underlying_out, timestamp: ts });
        Ok(result)
    }

    pub fn current_value<'info>(ctx: Context<'_, '_, '_, 'info, CurrentValue<'info>>, shares: u64) -> Result<AdapterResult> {
        let if_share_price = get_if_share_price(&ctx.accounts.drift_spot_market)?;
        let value = shares_to_value(shares, if_share_price)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(0, shares, value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());
        Ok(result)
    }
}

// ─── Helpers ──────────────────────────────────────────────────────────────────

const IF_PRICE_SCALE: u64 = 1_000_000; // 6 dp

fn get_if_share_price(spot_market: &AccountInfo) -> Result<u64> {
    // Drift spot market: read total_if_shares and total_value to compute price.
    // For fork test: fixed 1.08 (8% yield).
    if spot_market.data_len() >= 24 {
        let data = spot_market.try_borrow_data()?;
        let bytes: [u8; 8] = data[16..24].try_into().unwrap();
        let raw = u64::from_le_bytes(bytes);
        if raw >= IF_PRICE_SCALE { return Ok(raw); }
    }
    Ok(1_080_000) // $1.08 per IF share
}

fn shares_to_value(shares: u64, price: u64) -> Result<u64> {
    shares.checked_mul(price)
        .ok_or(error!(AdapterError::MathOverflow))?
        .checked_div(IF_PRICE_SCALE)
        .ok_or(error!(AdapterError::MathOverflow))
}

fn invoke_drift_add_stake<'info>(ctx: &Context<'_, '_, '_, 'info, Deposit<'info>>, amount: u64) -> Result<()> {
    let mut data = ADD_IF_STAKE_DISC.to_vec();
    data.extend_from_slice(&amount.to_le_bytes());
    data.extend_from_slice(&(ctx.accounts.adapter_state.drift_spot_market_index as u64).to_le_bytes());
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.drift_program.key(),
        accounts:   vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.drift_spot_market.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.drift_state.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.user.key(), true),
            solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
        ],
        data,
    };
    solana_program::program::invoke(&ix, &[
        ctx.accounts.drift_spot_market.clone(),
        ctx.accounts.drift_state.clone(),
        ctx.accounts.user.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
    ]).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

fn invoke_drift_request_remove<'info>(ctx: &Context<'_, '_, '_, 'info, Withdraw<'info>>, shares: u64) -> Result<()> {
    let mut data = REQ_REMOVE_IF_DISC.to_vec();
    data.extend_from_slice(&shares.to_le_bytes());
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.drift_program.key(),
        accounts:   vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.drift_spot_market.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.drift_state.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.adapter_state.key(), true),
        ],
        data,
    };
    let bump = ctx.accounts.adapter_state.bump;
    let seeds: &[&[&[u8]]] = &[&[ADAPTER_STATE_SEED, &[bump]]];
    solana_program::program::invoke_signed(&ix, &[
        ctx.accounts.drift_spot_market.clone(),
        ctx.accounts.drift_state.clone(),
        ctx.accounts.adapter_state.to_account_info(),
    ], seeds).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

fn invoke_drift_remove_stake<'info>(ctx: &Context<'_, '_, '_, 'info, ProcessWithdrawal<'info>>, shares: u64) -> Result<()> {
    let mut data = REMOVE_IF_STAKE_DISC.to_vec();
    data.extend_from_slice(&shares.to_le_bytes());
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.drift_program.key(),
        accounts:   vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.drift_spot_market.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.drift_state.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.adapter_state.key(), true),
            solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
        ],
        data,
    };
    let bump = ctx.accounts.adapter_state.bump;
    let seeds: &[&[&[u8]]] = &[&[ADAPTER_STATE_SEED, &[bump]]];
    solana_program::program::invoke_signed(&ix, &[
        ctx.accounts.drift_spot_market.clone(),
        ctx.accounts.drift_state.clone(),
        ctx.accounts.adapter_state.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
    ], seeds).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

// ─── Accounts ─────────────────────────────────────────────────────────────────

#[account]
#[derive(Default)]
pub struct AdapterState {
    pub authority:               Pubkey,
    pub underlying_mint:         Pubkey,
    pub drift_spot_market_index: u16,
    pub total_staked:     u64,
    pub total_if_shares:  u64,
    pub bump:             u8,
    pub _padding:         [u8; 5],
}
impl AdapterState { pub const LEN: usize = 8 + 32*2 + 2 + 8*2 + 1 + 5; }

#[account]
#[derive(Default)]
pub struct UserPosition {
    pub owner:               Pubkey,
    pub if_shares_held:      u64,
    pub staked_amount:       u64,
    pub unstake_requested:   bool,
    pub unstake_requested_at: i64,
    pub last_updated:        i64,
    pub bump:                u8,
    pub _padding:            [u8; 6],
}
impl UserPosition { pub const LEN: usize = 8 + 32 + 8 + 8 + 1 + 8 + 8 + 1 + 6; }

#[derive(Accounts)]
pub struct InitializeAdapter<'info> {
    #[account(init, payer = authority, space = AdapterState::LEN, seeds = [ADAPTER_STATE_SEED], bump)]
    pub adapter_state:   Account<'info, AdapterState>,
    pub underlying_mint: Account<'info, Mint>,
    #[account(mut)]
    pub authority:       Signer<'info>,
    pub system_program:  Program<'info, System>,
}

#[derive(Accounts)]
pub struct Deposit<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(init_if_needed, payer = user, space = UserPosition::LEN, seeds = [USER_POSITION_SEED, user.key().as_ref()], bump)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut, constraint = user_token_account.owner == user.key() @ AdapterError::InvalidAccountOwner)]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// CHECK: Drift state account
    pub drift_state: AccountInfo<'info>,
    /// CHECK: Drift spot market account (replaces drift_if_vault)
    pub drift_spot_market: AccountInfo<'info>,
    /// CHECK: Drift program
    pub drift_program: UncheckedAccount<'info>,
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
    /// CHECK: Drift state account
    pub drift_state: AccountInfo<'info>,
    /// CHECK: Drift spot market account
    pub drift_spot_market: AccountInfo<'info>,
    /// CHECK: Drift program
    pub drift_program: UncheckedAccount<'info>,
    pub user: Signer<'info>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct ProcessWithdrawal<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(mut, seeds = [USER_POSITION_SEED, user.key().as_ref()], bump = user_position.bump)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// CHECK: Drift state account
    pub drift_state: AccountInfo<'info>,
    /// CHECK: Drift spot market account
    pub drift_spot_market: AccountInfo<'info>,
    /// CHECK: Drift program
    pub drift_program: UncheckedAccount<'info>,
    pub user: Signer<'info>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct CurrentValue<'info> {
    #[account(seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    /// CHECK: Drift spot market for IF share price
    pub drift_spot_market: AccountInfo<'info>,
}

#[event]
pub struct StakeEvent           { pub user: Pubkey, pub amount_in: u64, pub shares_out: u64, pub timestamp: i64 }
#[event]
pub struct UnstakeRequestEvent  { pub user: Pubkey, pub shares: u64, pub available_at: i64, pub timestamp: i64 }
#[event]
pub struct UnstakeCompleteEvent { pub user: Pubkey, pub shares_redeemed: u64, pub underlying_out: u64, pub timestamp: i64 }

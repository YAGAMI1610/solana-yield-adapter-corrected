// programs/kamino-adapter/src/lib.rs
use anchor_lang::prelude::*;
use anchor_spl::token::{self, Token, TokenAccount, Mint, Transfer};
use yield_adapter_interface::{AdapterResult, AdapterError};

declare_id!("DV8FbFDSXFi68B96uAxeKPR2opUAnWcnwbepJuTNxfNs");

pub const KAMINO_LENDING_PROGRAM: &str = "KLend2g3cP87fffoy8q1mQqGKjrL983DGLN4Cf7N7r";
pub const ADAPTER_STATE_SEED:     &[u8] = b"kamino_adapter_state";
pub const USER_POSITION_SEED:     &[u8] = b"kamino_user_pos";

#[program]
pub mod kamino_adapter {
    use super::*;

    pub fn initialize<'info>(ctx: Context<'_, '_, '_, 'info, InitializeAdapter<'info>>, kamino_reserve: Pubkey) -> Result<()> {
        let state = &mut ctx.accounts.adapter_state;
        state.authority       = ctx.accounts.authority.key();
        state.underlying_mint = ctx.accounts.underlying_mint.key();
        state.shares_mint     = ctx.accounts.shares_mint.key();
        state.kamino_reserve  = kamino_reserve;
        state.total_deposits  = 0;
        state.total_shares    = 0;
        state.paused          = false;
        state.bump            = ctx.bumps.adapter_state;
        emit!(AdapterInitialised {
            underlying_mint: state.underlying_mint,
            shares_mint:     state.shares_mint,
            kamino_reserve,
        });
        Ok(())
    }

    pub fn deposit<'info>(ctx: Context<'_, '_, '_, 'info, Deposit<'info>>, amount: u64, min_shares_out: u64) -> Result<AdapterResult> {
        require!(!ctx.accounts.adapter_state.paused, AdapterError::ProtocolEmergencyPause);
        require!(amount > 0, AdapterError::ZeroDepositAmount);
        require!(
            ctx.accounts.user_underlying_account.mint == ctx.accounts.adapter_state.underlying_mint,
            AdapterError::TokenMintMismatch
        );

        token::transfer(
            CpiContext::new(ctx.accounts.token_program.to_account_info(), Transfer {
                from:      ctx.accounts.user_underlying_account.to_account_info(),
                to:        ctx.accounts.adapter_vault.to_account_info(),
                authority: ctx.accounts.user.to_account_info(),
            }),
            amount,
        )?;

        dispatch_kamino_deposit(&ctx, amount)?;

        let exchange_rate_bps: u64 = get_exchange_rate_bps(&ctx.accounts.kamino_reserve_info)?;
        let shares = amount
            .checked_mul(10_000).ok_or(AdapterError::MathOverflow)?
            .checked_div(exchange_rate_bps).ok_or(AdapterError::MathOverflow)?;
        require!(shares >= min_shares_out, AdapterError::SlippageExceeded);

        let pos = &mut ctx.accounts.user_position;
        pos.owner       = ctx.accounts.user.key();
        pos.shares_held = pos.shares_held.checked_add(shares).ok_or(AdapterError::MathOverflow)?;
        pos.last_updated = Clock::get()?.unix_timestamp;

        let state = &mut ctx.accounts.adapter_state;
        state.total_deposits = state.total_deposits.checked_add(amount).ok_or(AdapterError::MathOverflow)?;
        state.total_shares   = state.total_shares.checked_add(shares).ok_or(AdapterError::MathOverflow)?;

        let current_value = calc_current_value(pos.shares_held, exchange_rate_bps)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(amount, shares, current_value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());
        emit!(DepositEvent { user: ctx.accounts.user.key(), amount_in: amount, shares_out: shares, timestamp: ts });
        Ok(result)
    }

    pub fn withdraw<'info>(ctx: Context<'_, '_, '_, 'info, Withdraw<'info>>, shares: u64, min_underlying_out: u64) -> Result<AdapterResult> {
        require!(shares > 0, AdapterError::ZeroWithdrawalAmount);
        require!(ctx.accounts.user_position.shares_held >= shares, AdapterError::InsufficientShares);
        require!(
            ctx.accounts.user_underlying_account.mint == ctx.accounts.adapter_state.underlying_mint,
            AdapterError::TokenMintMismatch
        );

        let exchange_rate_bps = get_exchange_rate_bps(&ctx.accounts.kamino_reserve_info)?;
        let underlying_out = shares
            .checked_mul(exchange_rate_bps).ok_or(AdapterError::MathOverflow)?
            .checked_div(10_000).ok_or(AdapterError::MathOverflow)?;
        require!(underlying_out >= min_underlying_out, AdapterError::SlippageExceeded);

        dispatch_kamino_withdraw(&ctx, shares)?;

        let bump = ctx.accounts.adapter_state.bump;
        token::transfer(
            CpiContext::new_with_signer(
                ctx.accounts.token_program.to_account_info(),
                Transfer {
                    from:      ctx.accounts.adapter_vault.to_account_info(),
                    to:        ctx.accounts.user_underlying_account.to_account_info(),
                    authority: ctx.accounts.adapter_state.to_account_info(),
                },
                &[&[ADAPTER_STATE_SEED, &[bump]]],
            ),
            underlying_out,
        )?;

        let pos = &mut ctx.accounts.user_position;
        pos.shares_held  = pos.shares_held.checked_sub(shares).ok_or(AdapterError::InsufficientShares)?;
        pos.last_updated = Clock::get()?.unix_timestamp;
        ctx.accounts.adapter_state.total_shares = ctx.accounts.adapter_state.total_shares.saturating_sub(shares);

        let remaining = calc_current_value(pos.shares_held, exchange_rate_bps)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(underlying_out, shares, remaining, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());
        emit!(WithdrawEvent { user: ctx.accounts.user.key(), shares_in: shares, underlying_out, timestamp: ts });
        Ok(result)
    }

    pub fn current_value<'info>(ctx: Context<'_, '_, '_, 'info, CurrentValue<'info>>, shares: u64) -> Result<AdapterResult> {
        let exchange_rate_bps = get_exchange_rate_bps(&ctx.accounts.kamino_reserve_info)?;
        let value = calc_current_value(shares, exchange_rate_bps)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(0, shares, value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());
        Ok(result)
    }
}

fn dispatch_kamino_deposit<'info>(ctx: &Context<'_, '_, '_, 'info, Deposit<'info>>, amount: u64) -> Result<()> {
    let mut data = [0u8; 16];
    data[..8].copy_from_slice(&[242, 35, 198, 137, 82, 225, 242, 182]);
    data[8..].copy_from_slice(&amount.to_le_bytes());
    let ix = anchor_lang::solana_program::instruction::Instruction {
        program_id: ctx.accounts.kamino_program.key(),
        accounts: vec![
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.kamino_reserve_info.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.shares_mint.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.user_shares_account.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.user.key(), true),
        ],
        data: data.to_vec(),
    };
    anchor_lang::solana_program::program::invoke(&ix, &[
        ctx.accounts.kamino_reserve_info.clone(),
        ctx.accounts.shares_mint.to_account_info(),
        ctx.accounts.user_shares_account.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
        ctx.accounts.user.to_account_info(),
    ]).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

fn dispatch_kamino_withdraw<'info>(ctx: &Context<'_, '_, '_, 'info, Withdraw<'info>>, shares: u64) -> Result<()> {
    let mut data = [0u8; 16];
    data[..8].copy_from_slice(&[183, 18, 70, 156, 148, 109, 161, 34]);
    data[8..].copy_from_slice(&shares.to_le_bytes());
    let bump = ctx.accounts.adapter_state.bump;
    let seeds: &[&[&[u8]]] = &[&[ADAPTER_STATE_SEED, &[bump]]];
    let ix = anchor_lang::solana_program::instruction::Instruction {
        program_id: ctx.accounts.kamino_program.key(),
        accounts: vec![
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.kamino_reserve_info.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.shares_mint.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.user_shares_account.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
            anchor_lang::solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.adapter_state.key(), true),
        ],
        data: data.to_vec(),
    };
    anchor_lang::solana_program::program::invoke_signed(&ix, &[
        ctx.accounts.kamino_reserve_info.clone(),
        ctx.accounts.shares_mint.to_account_info(),
        ctx.accounts.user_shares_account.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
        ctx.accounts.adapter_state.to_account_info(),
    ], seeds).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

fn get_exchange_rate_bps(reserve: &AccountInfo) -> Result<u64> {
    if reserve.data_len() >= 208 {
        let data = reserve.try_borrow_data()?;
        let rate_bytes: [u8; 8] = data[200..208].try_into().unwrap();
        let raw = u64::from_le_bytes(rate_bytes);
        if raw > 0 && raw < 1_000_000 { return Ok(raw); }
    }
    Ok(10_000)
}

fn calc_current_value(shares: u64, exchange_rate_bps: u64) -> Result<u64> {
    let a = shares.checked_mul(exchange_rate_bps).ok_or(AdapterError::MathOverflow)?;
    a.checked_div(10_000).ok_or(AdapterError::MathOverflow.into())
}

#[account] #[derive(Default)]
pub struct AdapterState {
    pub authority: Pubkey, pub underlying_mint: Pubkey,
    pub shares_mint: Pubkey, pub kamino_reserve: Pubkey,
    pub total_deposits: u64, pub total_shares: u64,
    pub paused: bool, pub bump: u8, pub _padding: [u8; 6],
}
impl AdapterState { pub const LEN: usize = 8 + 32*4 + 8*2 + 1 + 1 + 6; }

#[account] #[derive(Default)]
pub struct UserPosition {
    pub owner: Pubkey, pub shares_held: u64,
    pub last_updated: i64, pub bump: u8, pub _padding: [u8; 7],
}
impl UserPosition { pub const LEN: usize = 8 + 32 + 8 + 8 + 1 + 7; }

#[derive(Accounts)]
pub struct InitializeAdapter<'info> {
    #[account(init, payer = authority, space = AdapterState::LEN, seeds = [ADAPTER_STATE_SEED], bump)]
    pub adapter_state:   Account<'info, AdapterState>,
    pub underlying_mint: Account<'info, Mint>,
    pub shares_mint:     Account<'info, Mint>,
    #[account(mut)] pub authority: Signer<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Deposit<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(init_if_needed, payer = user, space = UserPosition::LEN,
        seeds = [USER_POSITION_SEED, user.key().as_ref()], bump)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut, constraint = user_underlying_account.owner == user.key() @ AdapterError::InvalidAccountOwner)]
    pub user_underlying_account: Account<'info, TokenAccount>,
    #[account(mut, constraint = adapter_vault.mint == adapter_state.underlying_mint @ AdapterError::TokenMintMismatch)]
    pub adapter_vault: Account<'info, TokenAccount>,
    #[account(constraint = shares_mint.key() == adapter_state.shares_mint @ AdapterError::TokenMintMismatch)]
    pub shares_mint: Account<'info, Mint>,
    #[account(mut,
        constraint = user_shares_account.owner == user.key() @ AdapterError::InvalidAccountOwner,
        constraint = user_shares_account.mint == adapter_state.shares_mint @ AdapterError::TokenMintMismatch)]
    pub user_shares_account: Account<'info, TokenAccount>,
    /// CHECK: Kamino reserve; data read for exchange rate
    pub kamino_reserve_info: AccountInfo<'info>,
    /// CHECK: Kamino lending program
    pub kamino_program: UncheckedAccount<'info>,
    #[account(mut)] pub user: Signer<'info>,
    pub token_program:  Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Withdraw<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(mut, seeds = [USER_POSITION_SEED, user.key().as_ref()], bump = user_position.bump,
        constraint = user_position.owner == user.key() @ AdapterError::InvalidAccountOwner)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut, constraint = user_underlying_account.owner == user.key() @ AdapterError::InvalidAccountOwner)]
    pub user_underlying_account: Account<'info, TokenAccount>,
    #[account(mut)] pub adapter_vault: Account<'info, TokenAccount>,
    #[account(constraint = shares_mint.key() == adapter_state.shares_mint @ AdapterError::TokenMintMismatch)]
    pub shares_mint: Account<'info, Mint>,
    #[account(mut,
        constraint = user_shares_account.owner == user.key() @ AdapterError::InvalidAccountOwner,
        constraint = user_shares_account.mint == adapter_state.shares_mint @ AdapterError::TokenMintMismatch)]
    pub user_shares_account: Account<'info, TokenAccount>,
    /// CHECK: Kamino reserve
    pub kamino_reserve_info: AccountInfo<'info>,
    /// CHECK: Kamino lending program
    pub kamino_program: UncheckedAccount<'info>,
    pub user: Signer<'info>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct CurrentValue<'info> {
    #[account(seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    /// CHECK: Kamino reserve for exchange rate
    pub kamino_reserve_info: AccountInfo<'info>,
}

#[event] pub struct AdapterInitialised { pub underlying_mint: Pubkey, pub shares_mint: Pubkey, pub kamino_reserve: Pubkey }
#[event] pub struct DepositEvent  { pub user: Pubkey, pub amount_in: u64, pub shares_out: u64, pub timestamp: i64 }
#[event] pub struct WithdrawEvent { pub user: Pubkey, pub shares_in: u64, pub underlying_out: u64, pub timestamp: i64 }

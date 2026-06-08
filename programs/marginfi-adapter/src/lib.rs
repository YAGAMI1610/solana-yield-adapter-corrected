// programs/marginfi-adapter/src/lib.rs
//
// MarginFi USDC Lending Adapter
//
// MarginFi mainnet: MFv2hWf31Z9kbCa1snEPdcgp7nZCrq4znRWwomJfQiX
// Key instructions:
//   lending_account_deposit  (discriminator: [171, 94, 235, 103, 82, 64, 212, 140])
//   lending_account_withdraw (discriminator: [36, 72, 74, 19, 210, 210, 192, 192])

use anchor_lang::prelude::*;
use anchor_spl::token::{self, Mint, Token, TokenAccount, Transfer};
use yield_adapter_interface::{AdapterResult, AdapterError};

declare_id!("CF9MeABzWShU3DwFZhqQUujkBkc38BvxSDTUENue1LJG");

pub const MARGINFI_PROGRAM:   &str  = "MFv2hWf31Z9kbCa1snEPdcgp7nZCrq4znRWwomJfQiX";
pub const ADAPTER_STATE_SEED: &[u8] = b"marginfi_adapter_state";
pub const USER_POSITION_SEED: &[u8] = b"marginfi_user_pos";

const DEPOSIT_DISC:  [u8; 8] = [171, 94, 235, 103, 82, 64, 212, 140];
const WITHDRAW_DISC: [u8; 8] = [36, 72, 74, 19, 210, 210, 192, 192];
const WAD: u64 = 1_000_000_000; // MarginFi fixed-point scale

#[program]
pub mod marginfi_adapter {
    use super::*;

    pub fn initialize<'info>(
        ctx: Context<InitializeAdapter>,
        marginfi_group: Pubkey,
        marginfi_bank: Pubkey,
    ) -> Result<()> {
        let state = &mut ctx.accounts.adapter_state;
        state.authority       = ctx.accounts.authority.key();
        state.underlying_mint = ctx.accounts.underlying_mint.key();
        state.marginfi_group  = marginfi_group;
        state.marginfi_bank   = marginfi_bank;
        state.total_deposits  = 0;
        state.total_shares    = 0;
        state.bump            = ctx.bumps.adapter_state;
        Ok(())
    }

    pub fn deposit<'info>(ctx: Context<'_, '_, '_, 'info, Deposit<'info>>,
        amount: u64,
        min_shares_out: u64,
    ) -> Result<AdapterResult> {
        require!(amount > 0, AdapterError::ZeroDepositAmount);
        require!(
            ctx.accounts.user_token_account.mint == ctx.accounts.adapter_state.underlying_mint,
            AdapterError::TokenMintMismatch
        );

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

        invoke_marginfi_deposit(&ctx, amount)?;

        let asset_share_value = get_asset_share_value(&ctx.accounts.marginfi_bank)?;
        let shares = amount
            .checked_mul(WAD).ok_or(AdapterError::MathOverflow)?
            .checked_div(asset_share_value).ok_or(AdapterError::MathOverflow)?;

        require!(shares >= min_shares_out, AdapterError::SlippageExceeded);

        let pos = &mut ctx.accounts.user_position;
        pos.owner        = ctx.accounts.user.key();
        pos.shares_held  = pos.shares_held.checked_add(shares).ok_or(AdapterError::MathOverflow)?;
        pos.last_updated = Clock::get()?.unix_timestamp;

        let state = &mut ctx.accounts.adapter_state;
        state.total_deposits = state.total_deposits.checked_add(amount).ok_or(AdapterError::MathOverflow)?;
        state.total_shares   = state.total_shares.checked_add(shares).ok_or(AdapterError::MathOverflow)?;

        let current_value = shares_to_value(pos.shares_held, asset_share_value)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(amount, shares, current_value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(DepositEvent { user: ctx.accounts.user.key(), amount_in: amount, shares_out: shares, timestamp: ts });
        Ok(result)
    }

    pub fn withdraw<'info>(ctx: Context<'_, '_, '_, 'info, Withdraw<'info>>,
        shares: u64,
        min_underlying_out: u64,
    ) -> Result<AdapterResult> {
        require!(shares > 0, AdapterError::ZeroWithdrawalAmount);
        require!(ctx.accounts.user_position.shares_held >= shares, AdapterError::InsufficientShares);

        let asset_share_value = get_asset_share_value(&ctx.accounts.marginfi_bank)?;
        let underlying_out = shares_to_value(shares, asset_share_value)?;
        require!(underlying_out >= min_underlying_out, AdapterError::SlippageExceeded);

        invoke_marginfi_withdraw(&ctx, shares)?;

        let bump = ctx.accounts.adapter_state.bump;
        token::transfer(
            CpiContext::new_with_signer(
                ctx.accounts.token_program.to_account_info(),
                Transfer {
                    from:      ctx.accounts.adapter_vault.to_account_info(),
                    to:        ctx.accounts.user_token_account.to_account_info(),
                    authority: ctx.accounts.adapter_state.to_account_info(),
                },
                &[&[ADAPTER_STATE_SEED, &[bump]]],
            ),
            underlying_out,
        )?;

        let pos = &mut ctx.accounts.user_position;
        pos.shares_held  = pos.shares_held.checked_sub(shares).ok_or(AdapterError::InsufficientShares)?;
        pos.last_updated = Clock::get()?.unix_timestamp;
        ctx.accounts.adapter_state.total_shares =
            ctx.accounts.adapter_state.total_shares.saturating_sub(shares);

        let remaining = shares_to_value(pos.shares_held, asset_share_value)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(underlying_out, shares, remaining, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(WithdrawEvent { user: ctx.accounts.user.key(), shares_in: shares, underlying_out, timestamp: ts });
        Ok(result)
    }

    pub fn current_value<'info>(ctx: Context<'_, '_, '_, 'info, CurrentValue<'info>>, shares: u64) -> Result<AdapterResult> {
        let asset_share_value = get_asset_share_value(&ctx.accounts.marginfi_bank)?;
        let value = shares_to_value(shares, asset_share_value)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(0, shares, value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());
        Ok(result)
    }
}

// ─── Helpers ──────────────────────────────────────────────────────────────────

fn get_asset_share_value(bank: &AccountInfo) -> Result<u64> {
    if bank.data_len() >= 272 {
        let data = bank.try_borrow_data()?;
        let bytes: [u8; 8] = data[264..272].try_into().unwrap();
        let raw = u64::from_le_bytes(bytes);
        if raw >= WAD { return Ok(raw); }
    }
    Ok(WAD) // default 1:1
}

fn shares_to_value(shares: u64, asset_share_value: u64) -> Result<u64> {
    shares.checked_mul(asset_share_value)
        .ok_or(error!(AdapterError::MathOverflow))?
        .checked_div(WAD)
        .ok_or(error!(AdapterError::MathOverflow))
}

fn invoke_marginfi_deposit<'info>(
    ctx: &Context<'_, '_, '_, 'info, Deposit<'info>>,
    amount: u64,
) -> Result<()> {
    let mut data = DEPOSIT_DISC.to_vec();
    data.extend_from_slice(&amount.to_le_bytes());
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.marginfi_program.key(),
        accounts: vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.marginfi_group.key(), false),
            solana_program::instruction::AccountMeta::new(ctx.accounts.marginfi_bank.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.user.key(), true),
            solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
        ],
        data,
    };
    solana_program::program::invoke(&ix, &[
        ctx.accounts.marginfi_group.clone(),
        ctx.accounts.marginfi_bank.clone(),
        ctx.accounts.user.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
    ]).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

fn invoke_marginfi_withdraw<'info>(
    ctx: &Context<'_, '_, '_, 'info, Withdraw<'info>>,
    shares: u64,
) -> Result<()> {
    let mut data = WITHDRAW_DISC.to_vec();
    data.extend_from_slice(&shares.to_le_bytes());
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.marginfi_program.key(),
        accounts: vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.marginfi_bank.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.adapter_state.key(), true),
            solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
        ],
        data,
    };
    // adapter_state is a PDA — must use invoke_signed
    let bump = ctx.accounts.adapter_state.bump;
    let seeds: &[&[&[u8]]] = &[&[ADAPTER_STATE_SEED, &[bump]]];
    solana_program::program::invoke_signed(&ix, &[
        ctx.accounts.marginfi_bank.clone(),
        ctx.accounts.adapter_state.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
    ], seeds).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

// ─── Account structs ──────────────────────────────────────────────────────────

#[account]
#[derive(Default)]
pub struct AdapterState {
    pub authority:      Pubkey,
    pub underlying_mint: Pubkey,
    pub marginfi_group: Pubkey,
    pub marginfi_bank:  Pubkey,
    pub total_deposits: u64,
    pub total_shares:   u64,
    pub bump:           u8,
    pub _padding:       [u8; 7],
}
impl AdapterState { pub const LEN: usize = 8 + 32*4 + 8*2 + 1 + 7; }

#[account]
#[derive(Default)]
pub struct UserPosition {
    pub owner:        Pubkey,
    pub shares_held:  u64,
    pub last_updated: i64,
    pub bump:         u8,
    pub _padding:     [u8; 7],
}
impl UserPosition { pub const LEN: usize = 8 + 32 + 8 + 8 + 1 + 7; }

// ─── Contexts ─────────────────────────────────────────────────────────────────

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
    #[account(
        init_if_needed, payer = user, space = UserPosition::LEN,
        seeds = [USER_POSITION_SEED, user.key().as_ref()], bump,
    )]
    pub user_position: Account<'info, UserPosition>,
    #[account(
        mut,
        constraint = user_token_account.owner == user.key() @ AdapterError::InvalidAccountOwner,
    )]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// CHECK: MarginFi group account (passed through to CPI)
    pub marginfi_group: AccountInfo<'info>,
    /// CHECK: MarginFi bank account; data read for share value
    pub marginfi_bank: AccountInfo<'info>,
    /// CHECK: MarginFi V2 program
    pub marginfi_program: UncheckedAccount<'info>,
    #[account(mut)]
    pub user: Signer<'info>,
    pub token_program:  Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Withdraw<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(
        mut,
        seeds = [USER_POSITION_SEED, user.key().as_ref()],
        bump  = user_position.bump,
        constraint = user_position.owner == user.key() @ AdapterError::InvalidAccountOwner,
    )]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// CHECK: MarginFi bank account
    pub marginfi_bank: AccountInfo<'info>,
    /// CHECK: MarginFi V2 program
    pub marginfi_program: UncheckedAccount<'info>,
    pub user: Signer<'info>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct CurrentValue<'info> {
    #[account(seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    /// CHECK: MarginFi bank for asset share value
    pub marginfi_bank: AccountInfo<'info>,
}

#[event]
pub struct DepositEvent  { pub user: Pubkey, pub amount_in: u64, pub shares_out: u64, pub timestamp: i64 }
#[event]
pub struct WithdrawEvent { pub user: Pubkey, pub shares_in: u64, pub underlying_out: u64, pub timestamp: i64 }

# Build Your Own Adapter

This guide walks you through creating a complete yield adapter that integrates with
the Solana Yield Adapter Standard.  By the end you will have a working adapter that
the dispatcher can route to.  Estimated time: ~4 hours for an experienced Anchor developer.

---

## 1. Prerequisites

- Anchor 0.31.1 installed (`anchor --version`)
- Rust stable toolchain (`rustup update stable`)
- Solana CLI 1.18+ (`solana --version`)
- Node 20 + Yarn
- Familiarity with the target protocol's CPI interface (IDL or source)
- Devnet wallet with ≥ 2 SOL

---

## 2. Step-by-Step Guide

### Step 1 — Create the program crate

```bash
mkdir -p programs/my-protocol-adapter/src
```

Create `programs/my-protocol-adapter/Cargo.toml`:

```toml
[package]
name    = "my-protocol-adapter"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib", "lib"]
name = "my_protocol_adapter"

[features]
no-entrypoint = []
testing       = []          # disables mainnet program-ID constraint in tests
cpi           = ["no-entrypoint"]
default       = []

[dependencies]
anchor-lang             = { workspace = true }
anchor-spl              = { workspace = true }
yield-adapter-interface = { path = "../yield-adapter-interface" }
```

Add to the workspace `Cargo.toml` members list:

```toml
"programs/my-protocol-adapter",
```

### Step 2 — Implement the adapter

See the full template in **Section 3** below.  The critical parts are:

1. Three mandatory instructions: `deposit`, `withdraw`, `current_value`
2. Each writes an `AdapterResult` via `set_return_data`
3. Your CPI helper functions call the underlying protocol

### Step 3 — Add to Anchor.toml

```toml
[programs.localnet]
my_protocol_adapter = "MyPr1111111111111111111111111111111111111111"

[programs.devnet]
my_protocol_adapter = "<your deployed program ID>"
```

### Step 4 — Build and sync the program ID

```bash
anchor build
# Anchor prints the generated program ID.  Copy it.
anchor keys list                  # shows all generated IDs
anchor keys sync                  # updates declare_id! and Anchor.toml in one shot
anchor build                      # rebuild with the correct ID
```

### Step 5 — Write tests

Create `tests/my-protocol.spec.ts`.  Follow the pattern in `tests/kamino.spec.ts`:

```typescript
import * as anchor from "@coral-xyz/anchor";
import { Program, web3, BN } from "@coral-xyz/anchor";
import { assert } from "chai";
import type { MyProtocolAdapter } from "../target/types/my_protocol_adapter";
import {
  createTestMint, getOrCreateAta, mintTokens, tokenBalance,
  expectAnchorError, deriveAdapterState, deriveUserPositionAdapter,
} from "./helpers";

const MY_ADAPTER_ID = new web3.PublicKey("MyPr1111111111111111111111111111111111111111");

describe("My Protocol Adapter", () => {
  // ... see Section 4 for full checklist
});
```

### Step 6 — Register with the registry

```typescript
const [adapterMeta] = web3.PublicKey.findProgramAddressSync(
  [Buffer.from("adapter_meta"), MY_ADAPTER_ID.toBuffer()],
  REGISTRY_PROGRAM_ID
);

await registry.methods
  .registerAdapter({
    programId:      MY_ADAPTER_ID,
    name:           "My Protocol USDC",
    description:    "Earns yield by supplying USDC to My Protocol",
    version:        "1.0.0",
    adapterType:    { lendingProtocol: {} },
    underlyingMint: USDC_MINT,
  })
  .accounts({ registryState, adapterMeta, governance: wallet.publicKey,
              systemProgram: web3.SystemProgram.programId })
  .rpc();
```

---

## 3. Adapter Template

```rust
// programs/my-protocol-adapter/src/lib.rs

use anchor_lang::prelude::*;
use anchor_spl::token::{self, Mint, Token, TokenAccount, Transfer};
use yield_adapter_interface::{AdapterResult, AdapterError};

declare_id!("MyPr1111111111111111111111111111111111111111");

// ── Constants ─────────────────────────────────────────────────────────────────

/// Mainnet program ID of the underlying protocol.
pub const PROTOCOL_PROGRAM: &str = "<your-protocol-mainnet-program-id>";

pub const ADAPTER_STATE_SEED: &[u8] = b"my_protocol_adapter_state";  // unique per adapter
pub const USER_POSITION_SEED: &[u8] = b"my_protocol_user_pos";

/// Deposit instruction discriminator — SHA256("global:deposit")[..8]
/// Find this in the protocol IDL or by running:
///   echo -n "global:deposit" | sha256sum | cut -c1-16 | xxd -r -p | od -A n -t u1
const DEPOSIT_DISC:  [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 0];  // replace with real value
const WITHDRAW_DISC: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 0];  // replace with real value

/// Fixed-point scale for exchange rate math (6 decimals = 1_000_000, WAD = 1e9).
/// Match what the underlying protocol uses.
const RATE_SCALE: u64 = 1_000_000;

#[program]
pub mod my_protocol_adapter {
    use super::*;

    /// One-time initialisation.  Call once after deploying the adapter.
    pub fn initialize(
        ctx: Context<InitializeAdapter>,
        protocol_pool: Pubkey,
    ) -> Result<()> {
        let state = &mut ctx.accounts.adapter_state;
        state.authority       = ctx.accounts.authority.key();
        state.underlying_mint = ctx.accounts.underlying_mint.key();
        state.protocol_pool   = protocol_pool;
        state.total_deposits  = 0;
        state.total_shares    = 0;
        state.bump            = ctx.bumps.adapter_state;
        Ok(())
    }

    /// Deposit `amount` of underlying tokens, receive shares.
    /// The dispatcher calls this via CPI and reads the returned AdapterResult.
    pub fn deposit(
        ctx: Context<Deposit>,
        amount: u64,
        min_shares_out: u64,
    ) -> Result<AdapterResult> {
        // ── 1. Input validation ────────────────────────────────────────────
        require!(amount > 0, AdapterError::ZeroDepositAmount);
        require!(
            ctx.accounts.user_token_account.mint == ctx.accounts.adapter_state.underlying_mint,
            AdapterError::TokenMintMismatch
        );

        // ── 2. Move tokens: user → adapter vault ─────────────────────────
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

        // ── 3. CPI to underlying protocol ─────────────────────────────────
        invoke_protocol_deposit(&ctx, amount)?;

        // ── 4. Share accounting ───────────────────────────────────────────
        // Read the protocol's current exchange rate (tokens per share).
        // The exact offset depends on the protocol's on-chain layout.
        let rate = get_exchange_rate(&ctx.accounts.protocol_state_info)?;
        let shares = amount
            .checked_mul(RATE_SCALE).ok_or(AdapterError::MathOverflow)?
            .checked_div(rate).ok_or(AdapterError::MathOverflow)?;

        require!(shares >= min_shares_out, AdapterError::SlippageExceeded);

        // ── 5. Update state ───────────────────────────────────────────────
        let pos = &mut ctx.accounts.user_position;
        pos.owner        = ctx.accounts.user.key();
        pos.shares_held  = pos.shares_held.checked_add(shares).ok_or(AdapterError::MathOverflow)?;
        pos.last_updated = Clock::get()?.unix_timestamp;

        let state = &mut ctx.accounts.adapter_state;
        state.total_deposits = state.total_deposits.checked_add(amount).ok_or(AdapterError::MathOverflow)?;
        state.total_shares   = state.total_shares.checked_add(shares).ok_or(AdapterError::MathOverflow)?;

        // ── 6. Return data (required by dispatcher) ───────────────────────
        let current_value = shares_to_value(pos.shares_held, rate)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(amount, shares, current_value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(DepositEvent { user: ctx.accounts.user.key(), amount_in: amount, shares_out: shares, timestamp: ts });
        Ok(result)
    }

    /// Redeem `shares`, receive underlying tokens.
    pub fn withdraw(
        ctx: Context<Withdraw>,
        shares: u64,
        min_underlying_out: u64,
    ) -> Result<AdapterResult> {
        require!(shares > 0, AdapterError::ZeroWithdrawalAmount);
        require!(ctx.accounts.user_position.shares_held >= shares, AdapterError::InsufficientShares);

        let rate = get_exchange_rate(&ctx.accounts.protocol_state_info)?;
        let underlying_out = shares_to_value(shares, rate)?;
        require!(underlying_out >= min_underlying_out, AdapterError::SlippageExceeded);

        // CPI to protocol
        invoke_protocol_withdraw(&ctx, shares)?;

        // Return tokens to user; adapter_state PDA signs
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

        let remaining = shares_to_value(pos.shares_held, rate)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(underlying_out, shares, remaining, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());

        emit!(WithdrawEvent { user: ctx.accounts.user.key(), shares_in: shares, underlying_out, timestamp: ts });
        Ok(result)
    }

    /// Read-only value snapshot — no state mutation.
    pub fn current_value(ctx: Context<CurrentValue>, shares: u64) -> Result<AdapterResult> {
        let rate = get_exchange_rate(&ctx.accounts.protocol_state_info)?;
        let value = shares_to_value(shares, rate)?;
        let ts = Clock::get()?.unix_timestamp;
        let result = AdapterResult::new(0, shares, value, ts);
        anchor_lang::solana_program::program::set_return_data(&result.try_to_vec().unwrap());
        Ok(result)
    }
}

// ─── Protocol CPI helpers ─────────────────────────────────────────────────────
//
// HOW TO FIND DISCRIMINATORS
// --------------------------
// Method 1 — from the IDL JSON (target/idl/<program>.json):
//   Look for "instructions[n].discriminator" — it is the 8-byte array.
//
// Method 2 — compute manually:
//   sha256("global:<instruction_name>")[..8]
//   e.g. in JS:  Buffer.from(sha256("global:deposit")).slice(0, 8)
//
// Method 3 — from Anchor source:
//   anchor_lang::InstructionData trait auto-generates discriminators; search
//   the protocol's source for `impl anchor_lang::Discriminator`.

fn invoke_protocol_deposit<'info>(
    ctx: &Context<'_, '_, '_, 'info, Deposit<'info>>,
    amount: u64,
) -> Result<()> {
    let mut data = DEPOSIT_DISC.to_vec();
    data.extend_from_slice(&amount.to_le_bytes());

    // Build the account list exactly as the target protocol expects.
    // Check the protocol's IDL accounts array for the deposit instruction.
    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.protocol_program.key(),
        accounts: vec![
            // Example: pool state (writable), user (signer), vault (writable)
            solana_program::instruction::AccountMeta::new(ctx.accounts.protocol_state_info.key(), false),
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.user.key(), true),
            solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
        ],
        data,
    };

    // If your protocol needs the adapter to sign (e.g. it is the depositor),
    // use invoke_signed instead and pass the adapter_state PDA seeds.
    solana_program::program::invoke(&ix, &[
        ctx.accounts.protocol_state_info.clone(),
        ctx.accounts.user.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
    ]).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

fn invoke_protocol_withdraw<'info>(
    ctx: &Context<'_, '_, '_, 'info, Withdraw<'info>>,
    shares: u64,
) -> Result<()> {
    let mut data = WITHDRAW_DISC.to_vec();
    data.extend_from_slice(&shares.to_le_bytes());

    let ix = solana_program::instruction::Instruction {
        program_id: ctx.accounts.protocol_program.key(),
        accounts: vec![
            solana_program::instruction::AccountMeta::new(ctx.accounts.protocol_state_info.key(), false),
            // adapter_state is marked as signer — the adapter PDA must sign
            solana_program::instruction::AccountMeta::new_readonly(ctx.accounts.adapter_state.key(), true),
            solana_program::instruction::AccountMeta::new(ctx.accounts.adapter_vault.key(), false),
        ],
        data,
    };

    // IMPORTANT: adapter_state is a PDA, so always use invoke_signed here.
    // Plain invoke() cannot produce a signature for a PDA.
    let bump = ctx.accounts.adapter_state.bump;
    let seeds: &[&[&[u8]]] = &[&[ADAPTER_STATE_SEED, &[bump]]];
    solana_program::program::invoke_signed(&ix, &[
        ctx.accounts.protocol_state_info.clone(),
        ctx.accounts.adapter_state.to_account_info(),
        ctx.accounts.adapter_vault.to_account_info(),
    ], seeds).map_err(|_| AdapterError::AdapterCpiFailed.into())
}

// ─── Exchange rate helper ─────────────────────────────────────────────────────
//
// Read the protocol's current exchange rate from its on-chain state account.
// The exact byte offset is protocol-specific.
//
// HOW TO FIND THE OFFSET
// ----------------------
// 1. Clone the mainnet account:
//    solana account <state-pubkey> --output json-compact
// 2. Decode the base64 data with the protocol's Rust/TS SDK.
// 3. Note the field name and its byte offset in the struct layout.
// 4. Verify with: solana-account-info --url mainnet-beta <pubkey>
//
// Example: if the protocol stores `exchange_rate: u64` at byte offset 120:
//   let bytes: [u8; 8] = data[120..128].try_into().unwrap();
//   let rate = u64::from_le_bytes(bytes);

fn get_exchange_rate(state: &AccountInfo) -> Result<u64> {
    if state.data_len() >= 128 {
        let data = state.try_borrow_data()?;
        let bytes: [u8; 8] = data[120..128].try_into().unwrap();
        let raw = u64::from_le_bytes(bytes);
        if raw >= RATE_SCALE { return Ok(raw); }
    }
    Ok(RATE_SCALE) // default 1:1 — safe fallback for tests
}

fn shares_to_value(shares: u64, rate: u64) -> Result<u64> {
    shares.checked_mul(rate)
        .ok_or(AdapterError::MathOverflow.into())?
        .checked_div(RATE_SCALE)
        .ok_or(AdapterError::MathOverflow.into())
}

// ─── Account structs ──────────────────────────────────────────────────────────

#[account]
#[derive(Default)]
pub struct AdapterState {
    pub authority:       Pubkey,
    pub underlying_mint: Pubkey,
    pub protocol_pool:   Pubkey,
    pub total_deposits:  u64,
    pub total_shares:    u64,
    pub bump:            u8,
    pub _padding:        [u8; 7],
}
impl AdapterState { pub const LEN: usize = 8 + 32*3 + 8*2 + 1 + 7; }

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
    #[account(init, payer = authority, space = AdapterState::LEN,
              seeds = [ADAPTER_STATE_SEED], bump)]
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
    #[account(init_if_needed, payer = user, space = UserPosition::LEN,
              seeds = [USER_POSITION_SEED, user.key().as_ref()], bump)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut, constraint = user_token_account.owner == user.key()
                                    @ AdapterError::InvalidAccountOwner)]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// CHECK: Protocol state/pool account; data is read for exchange rate.
    pub protocol_state_info: AccountInfo<'info>,
    /// CHECK: Underlying protocol program.
    /// In production, constrain to the known mainnet ID:
    ///   constraint = protocol_program.key().to_string() == PROTOCOL_PROGRAM
    ///       || cfg!(feature = "testing")
    pub protocol_program: UncheckedAccount<'info>,
    #[account(mut)]
    pub user: Signer<'info>,
    pub token_program:  Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Withdraw<'info> {
    #[account(mut, seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    #[account(mut, seeds = [USER_POSITION_SEED, user.key().as_ref()],
              bump = user_position.bump,
              constraint = user_position.owner == user.key() @ AdapterError::InvalidAccountOwner)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub adapter_vault: Account<'info, TokenAccount>,
    /// CHECK: Protocol state account.
    pub protocol_state_info: AccountInfo<'info>,
    /// CHECK: Underlying protocol program.
    pub protocol_program: UncheckedAccount<'info>,
    pub user: Signer<'info>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct CurrentValue<'info> {
    #[account(seeds = [ADAPTER_STATE_SEED], bump = adapter_state.bump)]
    pub adapter_state: Account<'info, AdapterState>,
    /// CHECK: Protocol state for exchange rate.
    pub protocol_state_info: AccountInfo<'info>,
}

// ─── Events ───────────────────────────────────────────────────────────────────

#[event]
pub struct DepositEvent  { pub user: Pubkey, pub amount_in: u64, pub shares_out: u64, pub timestamp: i64 }
#[event]
pub struct WithdrawEvent { pub user: Pubkey, pub shares_in: u64, pub underlying_out: u64, pub timestamp: i64 }
```

---

## 4. Key Rules (must follow or tests will fail)

1. **Always call `set_return_data`** in `deposit`, `withdraw`, and `current_value` — the dispatcher reads this to get the `AdapterResult`.
2. **Use `AdapterResult::new()`** — it stamps the `b"YldAdptr"` discriminator automatically.
3. **Never panic** — use `require!` and `?` propagation.  A panic kills the transaction with a cryptic error.
4. **Validate the token mint** — add `constraint = user_token_account.mint == adapter_state.underlying_mint` to prevent wrong-token attacks.
5. **Use `invoke_signed` when the adapter PDA signs** — if your protocol CPI marks `adapter_state` as `is_signer: true`, you must use `invoke_signed` with the PDA seeds.  Plain `invoke` cannot sign for a PDA and will panic at runtime.
6. **Seed your state PDA uniquely** — use a protocol-specific prefix like `b"my_protocol_adapter_state"` to avoid collisions.
7. **Check slippage** — validate `shares >= min_shares_out` before returning.
8. **Add `testing = []` feature** — put program-ID constraints behind `|| cfg!(feature = "testing")` so localnet tests can pass fake program IDs.

---

## 5. Testing Checklist

Run against a localnet validator before submitting:

- [ ] `initialize` succeeds and stores correct state fields
- [ ] `deposit` with valid amount succeeds; `AdapterResult.discriminator == b"YldAdptr"`
- [ ] `deposit` with `amount = 0` → `ZeroDepositAmount`
- [ ] `deposit` with wrong mint → `TokenMintMismatch`
- [ ] `deposit` with `min_shares_out` too high → `SlippageExceeded`
- [ ] `withdraw` with valid shares succeeds; user receives tokens
- [ ] `withdraw` with more shares than held → `InsufficientShares`
- [ ] `current_value` returns `currentValue > 0` and `interfaceVersion == 1`
- [ ] Integration: dispatcher can route deposit + withdraw through this adapter

---

## 6. Devnet Deployment

See **[Devnet Deployment Guide](./devnet-deployment.md)** for the step-by-step process.

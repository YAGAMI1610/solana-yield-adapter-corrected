# Solana Yield Adapter Standard

Version 1.0 — Interface specification, architecture reference, and security model.

---

## 1. Overview

The Yield Adapter Standard defines a composable, governance-controlled framework for routing yield operations to any on-chain protocol through a single unified API.  All interactions flow through the **Dispatcher**, which verifies adapter approval in the **Registry** before forwarding CPI calls to the selected **Adapter** program.

---

## 2. Architecture

```
                     ┌──────────────────────┐
                     │   Client / dApp       │
                     └──────────┬───────────┘
                                │ deposit / withdraw / current_value
                     ┌──────────▼───────────┐
                     │     DISPATCHER        │
                     │  Disp111...1111       │
                     │                       │
                     │  1. Registry lookup   │
                     │  2. Approval check    │
                     │  3. Reentrancy lock   │
                     │  4. CPI to adapter    │
                     │  5. Read return data  │
                     │  6. Update position   │
                     └──────┬───────┬────────┘
              reads meta    │       │ CPI
         ┌──────────────────┘       └───────────────────────┐
         │                                                    │
┌────────▼────────────┐              ┌───────────────────────▼──────────────┐
│     REGISTRY         │              │          ADAPTER PROGRAM              │
│  Regy111...1111      │              │  (one of: kamino / marginfi /         │
│                       │              │   jupiter / maple / drift)            │
│  • RegistryState PDA  │              │                                       │
│  • AdapterMeta PDAs   │              │  deposit(amount, min_shares_out)      │
│  • Governance auth    │              │  withdraw(shares, min_underlying_out) │
│                       │              │  current_value(shares)                │
│  Only governance can  │              │                                       │
│  register/remove      │              │  Returns AdapterResult via            │
│  adapters             │              │  set_return_data()                    │
└───────────────────────┘              └──────────────────────────────────────┘
```

---

## 3. Interface Definition

### 3.1 AdapterResult

Every adapter instruction returns an `AdapterResult` via Solana's `set_return_data` / `get_return_data` mechanism.

```rust
pub struct AdapterResult {
    pub discriminator:      [u8; 8],  // b"YldAdptr" — magic tag
    pub interface_version:  u8,       // currently 1
    pub underlying_amount:  u64,      // tokens deposited/received (base units)
    pub shares_amount:      u64,      // shares/LP tokens involved
    pub current_value:      u64,      // current value in underlying base units
    pub timestamp:          i64,      // unix timestamp of the operation
}
```

### 3.2 Dispatcher Instructions

| Instruction     | Arguments                              | Returns  |
|-----------------|----------------------------------------|----------|
| `initialize`    | —                                      | `()`     |
| `pause`         | —                                      | `()`     |
| `resume`        | —                                      | `()`     |
| `deposit`       | `amount: u64, min_shares_out: u64`     | `()`     |
| `withdraw`      | `shares: u64, min_underlying_out: u64` | `()`     |
| `current_value` | `shares: u64`                          | `u64`    |

### 3.3 Registry Instructions

| Instruction          | Permission  | Description                        |
|----------------------|-------------|------------------------------------|
| `initialize`         | governance  | Set up registry + authority PDA    |
| `transfer_governance`| governance  | Transfer governance key            |
| `register_adapter`   | governance  | Add new adapter metadata           |
| `update_adapter`     | governance  | Update name/description/version    |
| `pause_adapter`      | governance  | Disable deposits (withdrawals OK)  |
| `resume_adapter`     | governance  | Re-enable deposits                 |
| `remove_adapter`     | governance  | Permanently remove adapter         |
| `pause_registry`     | governance  | Emergency circuit-breaker          |
| `resume_registry`    | governance  | Restore normal operations          |

### 3.4 Adapter Instructions

All adapters implement the three mandatory instructions.  Adapters with queued withdrawal models (e.g. Maple, Drift) may also expose additional protocol-specific instructions.

| Instruction           | Required | Arguments                              | Returns        |
|-----------------------|----------|----------------------------------------|----------------|
| `initialize`          | ✓        | protocol-specific params               | `()`           |
| `deposit`             | ✓        | `amount: u64, min_shares_out: u64`     | `AdapterResult`|
| `withdraw`            | ✓        | `shares: u64, min_underlying_out: u64` | `AdapterResult`|
| `current_value`       | ✓        | `shares: u64`                          | `AdapterResult`|
| `request_withdrawal`  | optional | `shares: u64`                          | `()`           |
| `process_withdrawal`  | optional | —                                      | `AdapterResult`|

---

## 4. Account Model

### 4.1 Registry Accounts

#### `RegistryState` — PDA: `["registry_state"]`
```
governance:     Pubkey   // holds governance power
adapter_count:  u32      // active adapter count
paused:         bool     // global emergency pause
bump:           u8
authority_bump: u8
```

#### `AdapterMeta` — PDA: `["adapter_meta", adapter_program_id]`
```
program_id:      Pubkey         // adapter's deployed program ID
name:            String (≤64)   // human-readable name
description:     String (≤256)  // what the adapter does
version:         String         // semver, e.g. "1.0.0"
adapter_type:    AdapterType    // LendingProtocol | LiquidityPool | CreditFund | InsuranceFund | Custom
status:          AdapterStatus  // Active | Paused | Removed
underlying_mint: Pubkey         // token mint (e.g. USDC)
registered_at:   i64            // unix timestamp
last_updated:    i64            // unix timestamp
bump:            u8
```

### 4.2 Dispatcher Accounts

#### `DispatcherState` — PDA: `["dispatcher_state"]`
```
governance:        Pubkey
registry_program:  Pubkey
paused:            bool
in_flight:         bool    // reentrancy guard
total_deposits:    u64
total_withdrawals: u64
bump:              u8
```

#### `UserPosition` — PDA: `["user_position", user, adapter_program]`
```
owner:            Pubkey
adapter:          Pubkey
mint:             Pubkey
shares_held:      u64
last_deposit_ts:  i64
last_withdraw_ts: i64
initialised:      bool
bump:             u8
```

---

## 5. CPI Flow

### Deposit Flow

```
Client
  │ 1. calls dispatcher::deposit(amount, min_shares_out)
  │    accounts: [dispatcher_state, adapter_meta, adapter_program,
  │               user_position, user_token_account, user,
  │               token_program, system_program,
  │               ...adapter-specific remaining_accounts]
  ▼
Dispatcher
  │ 2. Checks dispatcher not paused
  │ 3. Checks reentrancy guard (in_flight = false)
  │ 4. Reads adapter_meta PDA from registry (via seeds::program)
  │ 5. Verifies adapter_meta.status == Active
  │ 6. Sets in_flight = true
  │ 7. Builds raw instruction: [DEPOSIT_DISCRIMINATOR | amount | min_shares_out]
  │ 8. Invokes adapter program via solana_program::invoke
  │ 9. Reads AdapterResult from get_return_data()
  │ 10. Verifies shares_amount >= min_shares_out (slippage)
  │ 11. Updates UserPosition.shares_held
  │ 12. Updates DispatcherState.total_deposits
  │ 13. Sets in_flight = false
  │ 14. Emits DepositCompleted event
  ▼
Adapter Program
  │ a. Validates accounts
  │ b. Transfers tokens (user → adapter vault)
  │ c. CPI to underlying protocol (Kamino / MarginFi / etc.)
  │ d. Computes shares via exchange rate
  │ e. Updates UserPosition in adapter
  │ f. Calls set_return_data(AdapterResult)
  └──► Returns AdapterResult
```

### Withdraw Flow

Similar to deposit, but:
- Adapter status `Paused` is allowed (exits still work; only deposits blocked)
- Status `Removed` is rejected
- UserPosition.shares_held checked before CPI
- Slippage guard on underlying_amount received

### current_value Flow

Read-only — no state mutation.  Uses `DispatchQuery` context (no user_position, no token accounts).

---

## 6. Security Considerations

### 6.1 Adapter Program ID Verification

The dispatcher derives `adapter_meta` using:
```
seeds = [b"adapter_meta", adapter_program.key()],
seeds::program = dispatcher_state.registry_program,
constraint = adapter_meta.program_id == adapter_program.key()
```

This guarantees: (a) the metadata came from the genuine registry program, (b) the program ID in metadata matches the program actually being invoked.

### 6.2 Reentrancy Protection

`DispatcherState.in_flight` is set to `true` before any CPI and `false` after.  Any re-entrant call from an adapter back into the dispatcher will fail with `AdapterError::Reentrancy`.

### 6.3 Governance Model

The `RegistryState.governance` key is the only account that can mutate adapter status.  Governance transfer is a two-step process — the new key must be set explicitly.  The `governance_authority` PDA is held by the registry program itself; the dispatcher can verify registry approval by deriving this PDA.

### 6.4 Slippage Protection

Both deposit and withdraw accept a minimum-output argument (`min_shares_out` / `min_underlying_out`).  The dispatcher enforces the slippage constraint after reading `AdapterResult`; adapters are also expected to check it independently.

### 6.5 Math Overflow

All arithmetic uses `checked_add`, `checked_sub`, `checked_mul`, `checked_div`.  Overflow results in `AdapterError::MathOverflow`.

### 6.6 Token Mint Validation

Every adapter context includes:
```rust
constraint = user_token_account.mint == adapter_state.underlying_mint
    @ AdapterError::TokenMintMismatch
```
preventing wrong-token attacks.

### 6.7 Account Ownership

All user token accounts are constrained via `owner == user.key()`.  Adapter vaults are PDAs owned by the adapter program.

---

## 7. Error Codes

| Code | Name                    | Description                            |
|------|-------------------------|----------------------------------------|
| 6000 | AdapterNotFound         | Registry has no metadata for this ID   |
| 6001 | AdapterPaused           | Deposits blocked (paused adapter)      |
| 6002 | AdapterRemoved          | Adapter permanently removed            |
| 6003 | NotGovernance           | Caller lacks governance authority      |
| 6004 | AdapterAlreadyRegistered| Duplicate program ID                   |
| 6005 | NameTooLong             | Name > 64 chars                        |
| 6006 | DescriptionTooLong      | Description > 256 chars               |
| 6100 | AdapterProgramMismatch  | Program ID ≠ registry metadata         |
| 6101 | InvalidReturnData       | Bad discriminator or parse error       |
| 6102 | AdapterCpiFailed        | CPI to adapter returned error          |
| 6103 | DispatcherPaused        | Dispatcher in emergency pause          |
| 6200 | ZeroDepositAmount       | amount == 0                            |
| 6201 | ZeroWithdrawalAmount    | shares == 0                            |
| 6202 | InsufficientShares      | User holds fewer shares than requested |
| 6203 | SlippageExceeded        | Output below minimum                   |
| 6204 | ProtocolEmergencyPause  | Underlying protocol paused             |
| 6205 | MathOverflow            | Arithmetic overflow                    |
| 6206 | TokenMintMismatch       | Wrong token sent                       |
| 6207 | PositionNotInitialised  | UserPosition not yet created           |
| 6300 | UnstakeLockupNotExpired | Drift 13-day unstake period not elapsed |
| 6301 | WithdrawalAlreadyQueued | A pending withdrawal request already exists |
| 6302 | NoPendingWithdrawal     | No queued withdrawal found for this user |
| 6400 | Reentrancy              | Re-entrant dispatcher call detected    |
| 6401 | InvalidPda              | PDA derivation mismatch                |
| 6402 | InvalidAccountOwner     | Account owned by wrong program         |
| 6403 | ImmutableFieldModified  | Attempt to modify locked field         |

// programs/yield-adapter-interface/src/lib.rs
use anchor_lang::prelude::*;

declare_id!("HoTNfasrt66Czra3CJNZBY11FGpECZJd8y676YuoK8Vm");

pub const REGISTRY_AUTHORITY_SEED: &[u8] = b"registry_authority";
pub const ADAPTER_META_SEED: &[u8] = b"adapter_meta";
pub const DISPATCHER_STATE_SEED: &[u8] = b"dispatcher_state";
pub const MAX_ADAPTER_NAME_LEN: usize = 64;
pub const MAX_ADAPTER_DESC_LEN: usize = 256;
pub const ADAPTER_RETURN_DISCRIMINATOR: &[u8; 8] = b"YldAdptr";
pub const INTERFACE_VERSION: u8 = 1;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, Default)]
pub struct AdapterResult {
    pub discriminator: [u8; 8],
    pub interface_version: u8,
    pub underlying_amount: u64,
    pub shares_amount: u64,
    pub current_value: u64,
    pub timestamp: i64,
}

impl AdapterResult {
    pub fn new(underlying: u64, shares: u64, value: u64, ts: i64) -> Self {
        Self {
            discriminator: *ADAPTER_RETURN_DISCRIMINATOR,
            interface_version: INTERFACE_VERSION,
            underlying_amount: underlying,
            shares_amount: shares,
            current_value: value,
            timestamp: ts,
        }
    }
    pub fn try_from_return_data(data: &[u8]) -> Result<Self> {
        if data.len() < 8 { return Err(AdapterError::InvalidReturnData.into()); }
        if &data[..8] != ADAPTER_RETURN_DISCRIMINATOR { return Err(AdapterError::InvalidReturnData.into()); }
        AdapterResult::try_from_slice(data).map_err(|_| AdapterError::InvalidReturnData.into())
    }
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, PartialEq, Eq, Debug)]
pub enum AdapterStatus { Active, Paused, Removed }
impl Default for AdapterStatus { fn default() -> Self { AdapterStatus::Active } }

#[derive(AnchorSerialize, AnchorDeserialize, Clone, PartialEq, Eq, Debug)]
pub enum AdapterType { LendingProtocol, LiquidityPool, CreditFund, InsuranceFund, Custom }
impl Default for AdapterType { fn default() -> Self { AdapterType::Custom } }

#[error_code]
pub enum AdapterError {
    #[msg("Adapter not found in registry")] AdapterNotFound,
    #[msg("Adapter is paused; deposits disabled")] AdapterPaused,
    #[msg("Adapter has been removed from registry")] AdapterRemoved,
    #[msg("Caller is not the registry governance authority")] NotGovernance,
    #[msg("Adapter with this program ID is already registered")] AdapterAlreadyRegistered,
    #[msg("Adapter name exceeds maximum length")] NameTooLong,
    #[msg("Adapter description exceeds maximum length")] DescriptionTooLong,
    #[msg("Adapter program ID does not match registered metadata")] AdapterProgramMismatch,
    #[msg("Invalid CPI return data from adapter")] InvalidReturnData,
    #[msg("CPI to adapter program failed")] AdapterCpiFailed,
    #[msg("Dispatcher is paused by governance")] DispatcherPaused,
    #[msg("Deposit amount must be greater than zero")] ZeroDepositAmount,
    #[msg("Withdrawal amount must be greater than zero")] ZeroWithdrawalAmount,
    #[msg("Insufficient shares for the requested withdrawal")] InsufficientShares,
    #[msg("Slippage tolerance exceeded")] SlippageExceeded,
    #[msg("Protocol is in emergency pause")] ProtocolEmergencyPause,
    #[msg("Arithmetic overflow in value calculation")] MathOverflow,
    #[msg("Underlying token mint mismatch")] TokenMintMismatch,
    #[msg("User position account not initialised")] PositionNotInitialised,
    #[msg("Unstake lockup period has not yet expired")] UnstakeLockupNotExpired,
    #[msg("Withdrawal request already pending; cancel before re-queuing")] WithdrawalAlreadyQueued,
    #[msg("No pending withdrawal request found")] NoPendingWithdrawal,
    #[msg("Reentrancy guard triggered")] Reentrancy,
    #[msg("Invalid PDA derivation")] InvalidPda,
    #[msg("Account owner mismatch")] InvalidAccountOwner,
    #[msg("Immutable field modified")] ImmutableFieldModified,
}

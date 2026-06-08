// programs/registry/src/lib.rs
//
// Adapter Registry Program
//
// Maintains a governance-controlled on-chain registry of approved yield adapters.
// Only the governance authority PDA may register, update, pause or remove adapters.
//
// Account model
// ─────────────
//   RegistryState  – global singleton (PDA)
//   AdapterMeta    – one per registered adapter program (PDA keyed by program_id)

use anchor_lang::prelude::*;
use yield_adapter_interface::{
    AdapterStatus, AdapterType, AdapterError,
    REGISTRY_AUTHORITY_SEED, ADAPTER_META_SEED,
    MAX_ADAPTER_NAME_LEN, MAX_ADAPTER_DESC_LEN,
};

declare_id!("5sQuX52gm8dQxrgAZuqmAXJC4ME1qBah7R5TTbAVjfo5");

// ─────────────────────────────────────────────────────────────
//  Program
// ─────────────────────────────────────────────────────────────

#[program]
pub mod registry {
    use super::*;

    /// Initialise the global registry state and establish the governance authority.
    /// Must be called once before any adapters can be registered.
    pub fn initialize(ctx: Context<Initialize>) -> Result<()> {
        let state = &mut ctx.accounts.registry_state;
        state.governance        = ctx.accounts.governance.key();
        state.adapter_count     = 0;
        state.paused            = false;
        state.bump              = ctx.bumps.registry_state;
        state.authority_bump    = ctx.bumps.governance_authority;

        emit!(RegistryInitialised {
            governance: state.governance,
            timestamp:  Clock::get()?.unix_timestamp,
        });
        Ok(())
    }

    /// Transfer governance to a new authority.  Requires signature from current governance.
    pub fn transfer_governance(
        ctx: Context<TransferGovernance>,
        new_governance: Pubkey,
    ) -> Result<()> {
        require!(
            ctx.accounts.governance.key() == ctx.accounts.registry_state.governance,
            AdapterError::NotGovernance
        );
        let old = ctx.accounts.registry_state.governance;
        ctx.accounts.registry_state.governance = new_governance;

        emit!(GovernanceTransferred { old_governance: old, new_governance, timestamp: Clock::get()?.unix_timestamp });
        Ok(())
    }

    /// Register a new adapter.  Only governance may call this.
    pub fn register_adapter(
        ctx: Context<RegisterAdapter>,
        params: RegisterAdapterParams,
    ) -> Result<()> {
        require!(params.name.len() <= MAX_ADAPTER_NAME_LEN,     AdapterError::NameTooLong);
        require!(params.description.len() <= MAX_ADAPTER_DESC_LEN, AdapterError::DescriptionTooLong);

        let meta = &mut ctx.accounts.adapter_meta;
        meta.program_id      = params.program_id;
        meta.name            = params.name.clone();
        meta.description     = params.description.clone();
        meta.adapter_type    = params.adapter_type;
        meta.status          = AdapterStatus::Active;
        meta.underlying_mint = params.underlying_mint;
        meta.registered_at   = Clock::get()?.unix_timestamp;
        meta.last_updated    = meta.registered_at;
        meta.version         = params.version;
        meta.bump            = ctx.bumps.adapter_meta;

        ctx.accounts.registry_state.adapter_count =
            ctx.accounts.registry_state.adapter_count.checked_add(1)
                .ok_or(AdapterError::MathOverflow)?;

        emit!(AdapterRegistered {
            program_id:   meta.program_id,
            name:         meta.name.clone(),
            adapter_type: meta.adapter_type.clone(),
            timestamp:    meta.registered_at,
        });
        Ok(())
    }

    /// Update mutable metadata fields of a registered adapter.
    pub fn update_adapter(
        ctx: Context<UpdateAdapter>,
        params: UpdateAdapterParams,
    ) -> Result<()> {
        let meta = &mut ctx.accounts.adapter_meta;
        require!(meta.status != AdapterStatus::Removed, AdapterError::AdapterRemoved);

        if let Some(name) = params.name {
            require!(name.len() <= MAX_ADAPTER_NAME_LEN, AdapterError::NameTooLong);
            meta.name = name;
        }
        if let Some(desc) = params.description {
            require!(desc.len() <= MAX_ADAPTER_DESC_LEN, AdapterError::DescriptionTooLong);
            meta.description = desc;
        }
        if let Some(ver) = params.version {
            meta.version = ver;
        }
        meta.last_updated = Clock::get()?.unix_timestamp;

        emit!(AdapterUpdated { program_id: meta.program_id, timestamp: meta.last_updated });
        Ok(())
    }

    /// Pause a registered adapter.  New deposits will be rejected; withdrawals still work.
    pub fn pause_adapter(ctx: Context<PauseAdapter>) -> Result<()> {
        let meta = &mut ctx.accounts.adapter_meta;
        require!(meta.status == AdapterStatus::Active, AdapterError::AdapterRemoved);
        meta.status       = AdapterStatus::Paused;
        meta.last_updated = Clock::get()?.unix_timestamp;

        emit!(AdapterPaused { program_id: meta.program_id, timestamp: meta.last_updated });
        Ok(())
    }

    /// Resume a paused adapter.
    pub fn resume_adapter(ctx: Context<ResumeAdapter>) -> Result<()> {
        let meta = &mut ctx.accounts.adapter_meta;
        require!(meta.status == AdapterStatus::Paused, AdapterError::AdapterNotFound);
        meta.status       = AdapterStatus::Active;
        meta.last_updated = Clock::get()?.unix_timestamp;

        emit!(AdapterResumed { program_id: meta.program_id, timestamp: meta.last_updated });
        Ok(())
    }

    /// Permanently remove an adapter from the registry.
    pub fn remove_adapter(ctx: Context<RemoveAdapter>) -> Result<()> {
        let meta = &mut ctx.accounts.adapter_meta;
        require!(meta.status != AdapterStatus::Removed, AdapterError::AdapterRemoved);
        meta.status       = AdapterStatus::Removed;
        meta.last_updated = Clock::get()?.unix_timestamp;

        let state = &mut ctx.accounts.registry_state;
        state.adapter_count = state.adapter_count.saturating_sub(1);

        emit!(AdapterRemoved { program_id: meta.program_id, timestamp: meta.last_updated });
        Ok(())
    }

    /// Pause the entire registry (emergency circuit-breaker).
    pub fn pause_registry(ctx: Context<PauseRegistry>) -> Result<()> {
        ctx.accounts.registry_state.paused = true;
        emit!(RegistryPaused { timestamp: Clock::get()?.unix_timestamp });
        Ok(())
    }

    /// Resume the registry.
    pub fn resume_registry(ctx: Context<ResumeRegistry>) -> Result<()> {
        ctx.accounts.registry_state.paused = false;
        emit!(RegistryResumed { timestamp: Clock::get()?.unix_timestamp });
        Ok(())
    }
}

// ─────────────────────────────────────────────────────────────
//  Account structs
// ─────────────────────────────────────────────────────────────

#[account]
#[derive(Default)]
pub struct RegistryState {
    /// The public key that holds governance power over this registry.
    pub governance:      Pubkey,
    /// Running count of active adapters.
    pub adapter_count:   u32,
    /// Whether the entire registry is emergency-paused.
    pub paused:          bool,
    /// Bump seed for the RegistryState PDA.
    pub bump:            u8,
    /// Bump seed for the governance_authority PDA (used by dispatcher for CPI signer).
    pub authority_bump:  u8,
    pub _padding:        [u8; 5],
}

impl RegistryState {
    // 8 discriminator + fields
    pub const LEN: usize = 8 + 32 + 4 + 1 + 1 + 1 + 5;
}

#[account]
pub struct AdapterMeta {
    /// Program ID of the adapter.
    pub program_id:      Pubkey,
    /// Human-readable name.
    pub name:            String,
    /// Description of what the adapter does.
    pub description:     String,
    /// Semantic version string e.g. "1.0.0".
    pub version:         String,
    /// Category of the adapter.
    pub adapter_type:    AdapterType,
    /// Current lifecycle status.
    pub status:          AdapterStatus,
    /// The token mint this adapter operates on (e.g. USDC).
    pub underlying_mint: Pubkey,
    /// Unix timestamp of initial registration.
    pub registered_at:   i64,
    /// Unix timestamp of last metadata update.
    pub last_updated:    i64,
    /// Bump seed for this PDA.
    pub bump:            u8,
    pub _padding:        [u8; 7],
}

impl AdapterMeta {
    pub const LEN: usize = 8
        + 32                          // program_id
        + 4 + MAX_ADAPTER_NAME_LEN    // name
        + 4 + MAX_ADAPTER_DESC_LEN    // description
        + 4 + 16                      // version (max "255.255.255-alpha")
        + 2                           // adapter_type (enum)
        + 1                           // status (enum)
        + 32                          // underlying_mint
        + 8 + 8                       // timestamps
        + 1 + 7;                      // bump + padding
}

// ─────────────────────────────────────────────────────────────
//  Contexts
// ─────────────────────────────────────────────────────────────

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(
        init,
        payer  = governance,
        space  = RegistryState::LEN,
        seeds  = [b"registry_state"],
        bump,
    )]
    pub registry_state: Account<'info, RegistryState>,

    /// Governance authority PDA – held by this program.
    /// The dispatcher uses it to verify registry approval via CPI.
    /// CHECK: PDA owned by this program; derived deterministically.
    #[account(
        seeds  = [REGISTRY_AUTHORITY_SEED],
        bump,
    )]
    pub governance_authority: UncheckedAccount<'info>,

    #[account(mut)]
    pub governance: Signer<'info>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct TransferGovernance<'info> {
    #[account(
        mut,
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub registry_state: Account<'info, RegistryState>,
    pub governance: Signer<'info>,
}

#[derive(Accounts)]
#[instruction(params: RegisterAdapterParams)]
pub struct RegisterAdapter<'info> {
    #[account(
        mut,
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
        constraint = !registry_state.paused @ AdapterError::AdapterPaused,
    )]
    pub registry_state: Account<'info, RegistryState>,

    #[account(
        init,
        payer = governance,
        space = AdapterMeta::LEN,
        seeds = [ADAPTER_META_SEED, params.program_id.as_ref()],
        bump,
    )]
    pub adapter_meta: Account<'info, AdapterMeta>,

    #[account(mut)]
    pub governance: Signer<'info>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct UpdateAdapter<'info> {
    #[account(
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub registry_state: Account<'info, RegistryState>,

    #[account(
        mut,
        seeds = [ADAPTER_META_SEED, adapter_meta.program_id.as_ref()],
        bump  = adapter_meta.bump,
    )]
    pub adapter_meta: Account<'info, AdapterMeta>,

    pub governance: Signer<'info>,
}

#[derive(Accounts)]
pub struct PauseAdapter<'info> {
    #[account(
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub registry_state: Account<'info, RegistryState>,

    #[account(
        mut,
        seeds = [ADAPTER_META_SEED, adapter_meta.program_id.as_ref()],
        bump  = adapter_meta.bump,
    )]
    pub adapter_meta: Account<'info, AdapterMeta>,

    pub governance: Signer<'info>,
}

#[derive(Accounts)]
pub struct ResumeAdapter<'info> {
    #[account(
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub registry_state: Account<'info, RegistryState>,

    #[account(
        mut,
        seeds = [ADAPTER_META_SEED, adapter_meta.program_id.as_ref()],
        bump  = adapter_meta.bump,
    )]
    pub adapter_meta: Account<'info, AdapterMeta>,

    pub governance: Signer<'info>,
}

#[derive(Accounts)]
pub struct RemoveAdapter<'info> {
    #[account(
        mut,
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub registry_state: Account<'info, RegistryState>,

    #[account(
        mut,
        seeds = [ADAPTER_META_SEED, adapter_meta.program_id.as_ref()],
        bump  = adapter_meta.bump,
    )]
    pub adapter_meta: Account<'info, AdapterMeta>,

    pub governance: Signer<'info>,
}

#[derive(Accounts)]
pub struct PauseRegistry<'info> {
    #[account(
        mut,
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub registry_state: Account<'info, RegistryState>,
    pub governance: Signer<'info>,
}

#[derive(Accounts)]
pub struct ResumeRegistry<'info> {
    #[account(
        mut,
        seeds  = [b"registry_state"],
        bump   = registry_state.bump,
        has_one = governance @ AdapterError::NotGovernance,
    )]
    pub registry_state: Account<'info, RegistryState>,
    pub governance: Signer<'info>,
}

// ─────────────────────────────────────────────────────────────
//  Instruction parameter structs
// ─────────────────────────────────────────────────────────────

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug)]
pub struct RegisterAdapterParams {
    pub program_id:      Pubkey,
    pub name:            String,
    pub description:     String,
    pub version:         String,
    pub adapter_type:    AdapterType,
    pub underlying_mint: Pubkey,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug)]
pub struct UpdateAdapterParams {
    pub name:        Option<String>,
    pub description: Option<String>,
    pub version:     Option<String>,
}

// ─────────────────────────────────────────────────────────────
//  Events
// ─────────────────────────────────────────────────────────────

#[event]
pub struct RegistryInitialised { pub governance: Pubkey, pub timestamp: i64 }

#[event]
pub struct GovernanceTransferred {
    pub old_governance: Pubkey,
    pub new_governance: Pubkey,
    pub timestamp:      i64,
}

#[event]
pub struct AdapterRegistered {
    pub program_id:   Pubkey,
    pub name:         String,
    pub adapter_type: AdapterType,
    pub timestamp:    i64,
}

#[event]
pub struct AdapterUpdated { pub program_id: Pubkey, pub timestamp: i64 }

#[event]
pub struct AdapterPaused  { pub program_id: Pubkey, pub timestamp: i64 }

#[event]
pub struct AdapterResumed { pub program_id: Pubkey, pub timestamp: i64 }

#[event]
pub struct AdapterRemoved { pub program_id: Pubkey, pub timestamp: i64 }

#[event]
pub struct RegistryPaused  { pub timestamp: i64 }

#[event]
pub struct RegistryResumed { pub timestamp: i64 }

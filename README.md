# Solana Yield Adapter Standard

A production-quality unified yield adapter framework for Solana that allows applications to interact with multiple yield protocols through a single, standardised interface.

## Documentation

| Document | Description |
|---|---|
| [Adapter Standard Specification](docs/adapter-standard.md) | Interface definition, account model, error codes, security model |
| [Build Your Own Adapter](docs/build-your-own-adapter.md) | Step-by-step guide with full Rust template and CPI examples |
| [Devnet Deployment Guide](docs/devnet-deployment.md) | How to build, deploy, and register all adapters on devnet |


## Architecture Overview

```
┌─────────────────────────────────────────────────────────────┐
│                     Client Application                       │
└────────────────────────┬────────────────────────────────────┘
                         │ CPI / SDK
┌────────────────────────▼────────────────────────────────────┐
│                    DISPATCHER PROGRAM                        │
│  deposit() / withdraw() / current_value()                   │
│  • Registry lookup & approval check                         │
│  • Reentrancy guard                                         │
│  • Routes CPI to selected adapter                           │
└───────────┬─────────────────────────┬───────────────────────┘
            │ reads                   │ CPI
┌───────────▼───────────┐   ┌────────▼──────────────────────┐
│   REGISTRY PROGRAM    │   │      ADAPTER PROGRAMS          │
│  • AdapterMeta PDAs   │   │  kamino / marginfi / jupiter   │
│  • Governance control │   │  maple / drift                 │
│  • Pause/remove       │   │  deposit/withdraw/value        │
└───────────────────────┘   └───────────────────────────────┘
```

## Project Structure

```
/programs
  yield-adapter-interface/   # Shared types, errors, constants (no entrypoint)
  registry/                  # On-chain adapter registry with governance
  dispatcher/                # Core dispatcher routing program
  kamino-adapter/            # Kamino USDC lending adapter
  marginfi-adapter/          # MarginFi USDC lending adapter
  jupiter-adapter/           # Jupiter Perpetuals LP adapter
  maple-adapter/             # Maple Finance (Syrup) credit adapter
  drift-adapter/             # Drift Insurance Fund adapter

/tests
  helpers.ts                 # Shared test utilities & PDA derivations
  dispatcher.spec.ts
  registry.spec.ts
  kamino.spec.ts
  marginfi.spec.ts
  jupiter.spec.ts
  maple.spec.ts
  drift.spec.ts

/docs
  adapter-standard.md        # Architecture & interface specification
  build-your-own-adapter.md  # Step-by-step guide for new adapters

/scripts
  deploy-registry.ts         # Devnet deployment script
```

## Tech Stack

- **Solana**: 2.2.20
- **Anchor**: 0.31.1
- **Rust** (edition 2021)
- **TypeScript** (tests via ts-mocha)

## Prerequisites

```bash
# Install Rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# Install Solana CLI
sh -c "$(curl -sSfL https://release.solana.com/v2.2.20/install)"

# Install Anchor
cargo install --git https://github.com/coral-xyz/anchor --tag v0.31.1 anchor-cli --locked

# Install Node dependencies
yarn install
```

## Building

```bash
# Build all programs
anchor build

# Build a single program
anchor build -- -p dispatcher
```

## Testing

Tests run against a local mainnet fork. Ensure the validator clones the required mainnet accounts (configured in `Anchor.toml`).

```bash
# Run all tests
anchor test

# Run a specific test suite
anchor test -- --grep "Registry"

# Run with verbose output
RUST_LOG=debug anchor test 2>&1 | tee test.log
```

## Deployment

### Devnet

```bash
# Configure Solana CLI for devnet
solana config set --url devnet

# Deploy registry and initialise
npx ts-node scripts/deploy-registry.ts

# Deploy individual adapters
anchor deploy --program-name kamino_adapter --provider.cluster devnet
```

### Mainnet

Review security checklist in `docs/adapter-standard.md` before mainnet deployment.

```bash
solana config set --url mainnet-beta
anchor deploy --provider.cluster mainnet
```

## Program IDs

| Program              | Localnet / Devnet ID                           |
|----------------------|------------------------------------------------|
| dispatcher           | `Disp1111111111111111111111111111111111111111`  |
| registry             | `Regy1111111111111111111111111111111111111111`  |
| kamino-adapter       | `KamA1111111111111111111111111111111111111111`  |
| marginfi-adapter     | `MrgA1111111111111111111111111111111111111111`  |
| jupiter-adapter      | `JupA1111111111111111111111111111111111111111`  |
| maple-adapter        | `MapA1111111111111111111111111111111111111111`  |
| drift-adapter        | `DrfA1111111111111111111111111111111111111111`  |

> For mainnet deployment, run `anchor keys list` after `anchor build` and update `Anchor.toml` + `declare_id!()` macros.

## Security

- All adapter program IDs are verified against registry PDAs before any CPI
- Reentrancy guard (`in_flight` flag) on the dispatcher state
- Governance-only registry mutations
- Custom `AdapterError` codes for all failure modes
- Extensive `has_one`, `constraint`, and `seeds::program` checks on every account context

See `docs/adapter-standard.md` for full security model.

## License

MIT

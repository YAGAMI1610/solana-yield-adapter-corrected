# Devnet Deployment Guide

Step-by-step instructions for building, deploying, and verifying all adapter programs on Solana devnet.

---

## Prerequisites

```bash
# Verify tool versions
anchor --version      # 0.31.1
solana --version      # 1.18.x
node --version        # 20.x
yarn --version        # 1.22.x

# Set CLI to devnet
solana config set --url devnet
solana config get     # confirm RPC URL is https://api.devnet.solana.com
```

---

## Step 1 — Fund your wallet

```bash
# Check current balance
solana balance

# Airdrop (max 2 SOL per request on devnet; run twice if needed)
solana airdrop 2
solana airdrop 2
solana balance    # should show ~4 SOL
```

You need at least **3 SOL** to deploy all eight programs (registry + dispatcher + 5 adapters + interface).

---

## Step 2 — Build all programs

```bash
# From repo root
yarn install
anchor build

# Confirm all .so files were created
ls -lh target/deploy/*.so
```

Expected output (8 files):
```
dispatcher.so
drift_adapter.so
jupiter_adapter.so
kamino_adapter.so
maple_adapter.so
marginfi_adapter.so
registry.so
yield_adapter_interface.so   # library only, may be absent — that is fine
```

---

## Step 3 — Sync program IDs

After first build, Anchor generates new keypairs under `target/deploy/`.  Sync them:

```bash
anchor keys sync
```

This updates every `declare_id!()` in your Rust source and every entry in `Anchor.toml` to match the generated keypairs.  Then rebuild:

```bash
anchor build
```

---

## Step 4 — Deploy all programs

```bash
anchor deploy --provider.cluster devnet
```

Anchor deploys every program listed under `[programs.devnet]` in `Anchor.toml`.  After it finishes, record the program IDs it prints:

```
Deploying workspace: https://api.devnet.solana.com
Upgrade authority: <your wallet pubkey>
Deploying program "registry"...
Program Id: <REGISTRY_PROGRAM_ID>

Deploying program "dispatcher"...
Program Id: <DISPATCHER_PROGRAM_ID>

Deploying program "kamino_adapter"...
Program Id: <KAMINO_ADAPTER_ID>

... (and so on for all adapters)
```

> **Save these IDs.**  You will need them in Step 6.

---

## Step 5 — Verify deployment

Confirm each program exists on-chain:

```bash
solana program show <REGISTRY_PROGRAM_ID>
solana program show <DISPATCHER_PROGRAM_ID>
solana program show <KAMINO_ADAPTER_ID>
solana program show <MARGINFI_ADAPTER_ID>
solana program show <JUPITER_ADAPTER_ID>
solana program show <MAPLE_ADAPTER_ID>
solana program show <DRIFT_ADAPTER_ID>
```

Each should show:
```
Program Id: <id>
Owner: BPFLoaderUpgradeab1e11111111111111111111111
ProgramData Address: <pda>
Authority: <your wallet>
Last Deployed In Slot: <slot>
Data Length: <size> (0x...)
Balance: <sol>
```

---

## Step 6 — Update `scripts/deploy-registry.ts` with real IDs

Open `scripts/deploy-registry.ts` and replace the placeholder program IDs at the top:

```typescript
// Replace these with the IDs printed in Step 4
const REGISTRY_PROGRAM_ID         = new PublicKey("<REGISTRY_PROGRAM_ID>");
const KAMINO_ADAPTER_PROGRAM_ID   = new PublicKey("<KAMINO_ADAPTER_ID>");
const MARGINFI_ADAPTER_PROGRAM_ID = new PublicKey("<MARGINFI_ADAPTER_ID>");
const JUPITER_ADAPTER_PROGRAM_ID  = new PublicKey("<JUPITER_ADAPTER_ID>");
const MAPLE_ADAPTER_PROGRAM_ID    = new PublicKey("<MAPLE_ADAPTER_ID>");
const DRIFT_ADAPTER_PROGRAM_ID    = new PublicKey("<DRIFT_ADAPTER_ID>");
```

---

## Step 7 — Initialise the registry and register all adapters

```bash
# Make sure ANCHOR_WALLET and ANCHOR_PROVIDER_URL are set
export ANCHOR_PROVIDER_URL=https://api.devnet.solana.com
export ANCHOR_WALLET=~/.config/solana/id.json

yarn ts-node scripts/deploy-registry.ts
```

Expected output:

```
=== Solana Yield Adapter — Devnet Deployment ===
Wallet:   <pubkey>
Program:  <registry pubkey>
Network:  https://api.devnet.solana.com
Balance:  2.xxxx SOL

Initialising registry...
  TX: <signature>
  ✓ Registry initialised

Creating devnet test USDC mint...
  USDC Mint: <mint pubkey>

Registering adapters...
  ✓ Registered: Kamino USDC
    PDA:  <adapter_meta pubkey>
    TX:   <signature>
  ✓ Registered: MarginFi USDC
  ✓ Registered: Jupiter JLP
  ✓ Registered: Maple Syrup
  ✓ Registered: Drift Insurance Fund

=== Registry Deployment Complete ===
registryState:  <pubkey>
governance:     <your wallet>
adapterCount:   5
paused:         false
```

---

## Step 8 — Save deployed addresses

Create `deployed-addresses.json` in the repo root:

```json
{
  "cluster": "devnet",
  "deployedAt": "<ISO timestamp>",
  "programs": {
    "registry":        "<REGISTRY_PROGRAM_ID>",
    "dispatcher":      "<DISPATCHER_PROGRAM_ID>",
    "kaminoAdapter":   "<KAMINO_ADAPTER_ID>",
    "marginfiAdapter": "<MARGINFI_ADAPTER_ID>",
    "jupiterAdapter":  "<JUPITER_ADAPTER_ID>",
    "mapleAdapter":    "<MAPLE_ADAPTER_ID>",
    "driftAdapter":    "<DRIFT_ADAPTER_ID>"
  },
  "pdas": {
    "registryState":       "<PDA>",
    "governanceAuthority": "<PDA>",
    "dispatcherState":     "<PDA>"
  },
  "mints": {
    "testUsdc": "<MINT_PUBKEY>"
  }
}
```

Commit this file to the repo so judges can verify on-chain.

---

## Step 9 — Verify on Solana Explorer

Open each program in Explorer:

```
https://explorer.solana.com/address/<REGISTRY_PROGRAM_ID>?cluster=devnet
https://explorer.solana.com/address/<registryState PDA>?cluster=devnet
```

The registry state account should be visible with its data decoded.

---

## Troubleshooting

| Error | Cause | Fix |
|-------|-------|-----|
| `insufficient funds` | Wallet has < 0.5 SOL | `solana airdrop 2` |
| `Program deploy failed: custom program error: 0x1` | Program already deployed at that ID | `anchor deploy` upgrades automatically; if it fails, run `solana program deploy target/deploy/<name>.so --program-id <keypair>` |
| `Error: Account does not exist` in deploy script | Registry not initialised yet | Run Step 7; the script initialises first |
| `Error processing Instruction 0: custom program error: 0x1774` | AdapterAlreadyRegistered | The script skips already-registered adapters; this is a stale error from a partial run — re-run the script |
| `Transaction too large` | Too many accounts in one TX | This should not happen here; if it does, call `registerAdapter` for each adapter individually |

---

## Re-deployment (after code changes)

```bash
anchor build
anchor deploy --provider.cluster devnet
# Program IDs stay the same (they are determined by the keypair files in target/deploy/)
# No need to re-run the registry script unless you added new adapters
```

---

## Running devnet tests (optional — mainly for CI)

```bash
# Point tests at devnet (slower — uses real RPC)
ANCHOR_PROVIDER_URL=https://api.devnet.solana.com \
ANCHOR_WALLET=~/.config/solana/id.json \
anchor test --skip-build
```

For the submission, running against localnet (`anchor test`) is sufficient as long as the programs are deployed to devnet and `deployed-addresses.json` is present.

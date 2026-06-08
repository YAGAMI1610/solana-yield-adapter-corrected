/**
 * scripts/deploy-registry.ts
 *
 * Deploys and initialises the Adapter Registry on devnet.
 * Run after `anchor build` and `anchor deploy --provider.cluster devnet`.
 *
 * Usage:
 *   npx ts-node scripts/deploy-registry.ts
 *
 * Environment variables:
 *   ANCHOR_WALLET          – path to keypair JSON (default: ~/.config/solana/id.json)
 *   ANCHOR_PROVIDER_URL    – RPC endpoint (default: https://api.devnet.solana.com)
 */

import * as anchor from "@coral-xyz/anchor";
import { Program, AnchorProvider, web3 } from "@coral-xyz/anchor";
import {
  createMint,
  getOrCreateAssociatedTokenAccount,
} from "@solana/spl-token";
import type { Registry } from "../target/types/registry";

// ─── Program IDs (update after mainnet deployment) ────────────────────────────
const REGISTRY_PROGRAM_ID         = new web3.PublicKey("Regy1111111111111111111111111111111111111111");
const KAMINO_ADAPTER_PROGRAM_ID   = new web3.PublicKey("KamA1111111111111111111111111111111111111111");
const MARGINFI_ADAPTER_PROGRAM_ID = new web3.PublicKey("MrgA1111111111111111111111111111111111111111");
const JUPITER_ADAPTER_PROGRAM_ID  = new web3.PublicKey("JupA1111111111111111111111111111111111111111");
const MAPLE_ADAPTER_PROGRAM_ID    = new web3.PublicKey("MapA1111111111111111111111111111111111111111");
const DRIFT_ADAPTER_PROGRAM_ID    = new web3.PublicKey("DrfA1111111111111111111111111111111111111111");

// Mainnet USDC
const USDC_MINT_MAINNET = new web3.PublicKey("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");

async function main() {
  const provider = AnchorProvider.env();
  anchor.setProvider(provider);

  // `wallet.payer` is only available when the wallet is a NodeWallet / Wallet.
  // Cast explicitly so TypeScript is happy and we fail fast if it isn't.
  const wallet = provider.wallet as anchor.Wallet;
  if (!wallet.payer) {
    throw new Error(
      "ANCHOR_WALLET must point to a keypair file – browser wallets are not supported here."
    );
  }
  const payer = wallet.payer;

  const registry = anchor.workspace.Registry as Program<Registry>;

  console.log("=== Solana Yield Adapter — Devnet Deployment ===");
  console.log("Wallet:  ", wallet.publicKey.toBase58());
  console.log("Program: ", registry.programId.toBase58());
  console.log("Network: ", provider.connection.rpcEndpoint);

  // ── Check balance ──────────────────────────────────────────────────────────
  const balance = await provider.connection.getBalance(wallet.publicKey);
  console.log(`Balance: ${(balance / web3.LAMPORTS_PER_SOL).toFixed(4)} SOL`);
  if (balance < 0.5 * web3.LAMPORTS_PER_SOL) {
    console.error("Insufficient balance. Run: solana airdrop 2");
    process.exit(1);
  }

  // ── Derive PDAs ────────────────────────────────────────────────────────────
  const [registryState] = web3.PublicKey.findProgramAddressSync(
    [Buffer.from("registry_state")],
    REGISTRY_PROGRAM_ID
  );
  const [governanceAuthority] = web3.PublicKey.findProgramAddressSync(
    [Buffer.from("registry_authority")],
    REGISTRY_PROGRAM_ID
  );

  console.log("\nPDAs:");
  console.log("  registryState:       ", registryState.toBase58());
  console.log("  governanceAuthority: ", governanceAuthority.toBase58());

  // ── Check if already initialised ──────────────────────────────────────────
  const existing = await provider.connection.getAccountInfo(registryState);
  if (existing) {
    console.log("\n✓ Registry already initialised");
  } else {
    console.log("\nInitialising registry...");
    const tx = await registry.methods
      .initialize()
      .accounts({
        registryState,
        governanceAuthority,
        governance:    wallet.publicKey,
        systemProgram: web3.SystemProgram.programId,
      })
      .rpc({ commitment: "confirmed" });
    console.log("  TX:", tx);
    console.log("  ✓ Registry initialised");
  }

  // ── Create a devnet USDC-like test mint (skip if using mainnet fork) ───────
  let usdcMint: web3.PublicKey;
  const isMainnetFork = provider.connection.rpcEndpoint.includes("mainnet");

  if (isMainnetFork) {
    usdcMint = USDC_MINT_MAINNET;
    console.log("\nUsing mainnet USDC:", usdcMint.toBase58());
  } else {
    console.log("\nCreating devnet test USDC mint...");
    usdcMint = await createMint(
      provider.connection,
      payer,                   // fee-payer keypair
      wallet.publicKey,        // mint authority
      wallet.publicKey,        // freeze authority
      6
    );
    console.log("  USDC Mint:", usdcMint.toBase58());
  }

  // ── Register all adapters ─────────────────────────────────────────────────
  const adapters: Array<{
    programId:      web3.PublicKey;
    name:           string;
    description:    string;
    version:        string;
    adapterType:    Record<string, Record<string, never>>;
    underlyingMint: web3.PublicKey;
  }> = [
    {
      programId:      KAMINO_ADAPTER_PROGRAM_ID,
      name:           "Kamino USDC",
      description:    "Supply USDC to Kamino Finance lending market and earn interest",
      version:        "1.0.0",
      adapterType:    { lendingProtocol: {} },
      underlyingMint: usdcMint,
    },
    {
      programId:      MARGINFI_ADAPTER_PROGRAM_ID,
      name:           "MarginFi USDC",
      description:    "Supply USDC to MarginFi V2 lending protocol",
      version:        "1.0.0",
      adapterType:    { lendingProtocol: {} },
      underlyingMint: usdcMint,
    },
    {
      programId:      JUPITER_ADAPTER_PROGRAM_ID,
      name:           "Jupiter JLP",
      description:    "Provide liquidity to Jupiter Perpetuals JLP pool",
      version:        "1.0.0",
      adapterType:    { liquidityPool: {} },
      underlyingMint: usdcMint,
    },
    {
      programId:      MAPLE_ADAPTER_PROGRAM_ID,
      name:           "Maple Syrup",
      description:    "Supply USDC to Maple Finance institutional credit pools",
      version:        "1.0.0",
      adapterType:    { creditFund: {} },
      underlyingMint: usdcMint,
    },
    {
      programId:      DRIFT_ADAPTER_PROGRAM_ID,
      name:           "Drift Insurance Fund",
      description:    "Stake USDC in Drift Protocol Insurance Fund",
      version:        "1.0.0",
      adapterType:    { insuranceFund: {} },
      underlyingMint: usdcMint,
    },
  ];

  console.log("\nRegistering adapters...");
  for (const adapter of adapters) {
    const [adapterMeta] = web3.PublicKey.findProgramAddressSync(
      [Buffer.from("adapter_meta"), adapter.programId.toBuffer()],
      REGISTRY_PROGRAM_ID
    );

    const alreadyRegistered = await provider.connection.getAccountInfo(adapterMeta);
    if (alreadyRegistered) {
      console.log(`  ✓ Already registered: ${adapter.name}`);
      continue;
    }

    try {
      const tx = await registry.methods
        .registerAdapter(adapter)
        .accounts({
          registryState,
          adapterMeta,
          governance:    wallet.publicKey,
          systemProgram: web3.SystemProgram.programId,
        })
        .rpc({ commitment: "confirmed" });

      console.log(`  ✓ Registered: ${adapter.name}`);
      console.log(`    PDA:  ${adapterMeta.toBase58()}`);
      console.log(`    TX:   ${tx}`);
    } catch (err: unknown) {
      const msg = err instanceof Error ? err.message : String(err);
      console.error(`  ✗ Failed to register ${adapter.name}:`, msg);
    }
  }

  // ── Final summary ─────────────────────────────────────────────────────────
  const stateAccount = await registry.account.registryState.fetch(registryState);
  console.log("\n=== Registry Deployment Complete ===");
  console.log("registryState:  ", registryState.toBase58());
  console.log("governance:     ", stateAccount.governance.toBase58());
  console.log("adapterCount:   ", stateAccount.adapterCount);
  console.log("paused:         ", stateAccount.paused);
  console.log("\nExplorer:");
  console.log(`  https://explorer.solana.com/address/${registryState.toBase58()}?cluster=devnet`);
}

main()
  .then(() => process.exit(0))
  .catch((err) => {
    console.error(err);
    process.exit(1);
  });

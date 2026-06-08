/**
 * tests/helpers.ts
 *
 * Shared utilities for all Anchor tests in the Solana Yield Adapter project.
 * Provides account derivation helpers, mint/token-account setup, and
 * common assertion wrappers.
 */

import * as anchor from "@coral-xyz/anchor";
import {
  Program,
  AnchorProvider,
  BN,
  web3,
  workspace,
} from "@coral-xyz/anchor";
import {
  createMint,
  createAssociatedTokenAccount,
  mintTo,
  getOrCreateAssociatedTokenAccount,
  TOKEN_PROGRAM_ID,
  ASSOCIATED_TOKEN_PROGRAM_ID,
} from "@solana/spl-token";
import { expect } from "chai";

// ─── Re-export convenience ────────────────────────────────────────────────────
export { expect, BN, web3 };

// ─── Well-known program IDs (from Anchor.toml) ───────────────────────────────
export const DISPATCHER_PROGRAM_ID      = new web3.PublicKey("9AaCxTV5xrrJUfnn9Sbrx2VExY9Wk2LiGT6oQS5a2URQ");
export const REGISTRY_PROGRAM_ID        = new web3.PublicKey("5sQuX52gm8dQxrgAZuqmAXJC4ME1qBah7R5TTbAVjfo5");
export const KAMINO_ADAPTER_PROGRAM_ID  = new web3.PublicKey("DV8FbFDSXFi68B96uAxeKPR2opUAnWcnwbepJuTNxfNs");
export const MARGINFI_ADAPTER_PROGRAM_ID= new web3.PublicKey("CF9MeABzWShU3DwFZhqQUujkBkc38BvxSDTUENue1LJG");
export const JUPITER_ADAPTER_PROGRAM_ID = new web3.PublicKey("HA4ae8L8xQWva9oUcEXc8mtsERri1XNt5rwhriUu9PNL");
export const MAPLE_ADAPTER_PROGRAM_ID   = new web3.PublicKey("G2p3thsR4uM6W35gWq7PMz9DZGrksJDTDaK232dCGVpF");
export const DRIFT_ADAPTER_PROGRAM_ID   = new web3.PublicKey("BXKaEmUcffVeDVC18N7qHatySR1EetU7bo9RcMyLfjDt");

// ─── PDA seeds (must mirror Rust constants) ───────────────────────────────────
export const REGISTRY_AUTHORITY_SEED  = Buffer.from("registry_authority");
export const ADAPTER_META_SEED        = Buffer.from("adapter_meta");
export const DISPATCHER_STATE_SEED    = Buffer.from("dispatcher_state");

// ─── PDA derivations ──────────────────────────────────────────────────────────

export function deriveRegistryState(): [web3.PublicKey, number] {
  return web3.PublicKey.findProgramAddressSync(
    [Buffer.from("registry_state")],
    REGISTRY_PROGRAM_ID
  );
}

export function deriveRegistryAuthority(): [web3.PublicKey, number] {
  return web3.PublicKey.findProgramAddressSync(
    [REGISTRY_AUTHORITY_SEED],
    REGISTRY_PROGRAM_ID
  );
}

export function deriveAdapterMeta(programId: web3.PublicKey): [web3.PublicKey, number] {
  return web3.PublicKey.findProgramAddressSync(
    [ADAPTER_META_SEED, programId.toBuffer()],
    REGISTRY_PROGRAM_ID
  );
}

export function deriveDispatcherState(): [web3.PublicKey, number] {
  return web3.PublicKey.findProgramAddressSync(
    [DISPATCHER_STATE_SEED],
    DISPATCHER_PROGRAM_ID
  );
}

export function deriveUserPosition(
  user: web3.PublicKey,
  adapterProgram: web3.PublicKey
): [web3.PublicKey, number] {
  return web3.PublicKey.findProgramAddressSync(
    [Buffer.from("user_position"), user.toBuffer(), adapterProgram.toBuffer()],
    DISPATCHER_PROGRAM_ID
  );
}

export function deriveAdapterState(seed: string, programId: web3.PublicKey): [web3.PublicKey, number] {
  return web3.PublicKey.findProgramAddressSync(
    [Buffer.from(seed)],
    programId
  );
}

export function deriveUserPositionAdapter(
  seed: string,
  user: web3.PublicKey,
  programId: web3.PublicKey
): [web3.PublicKey, number] {
  return web3.PublicKey.findProgramAddressSync(
    [Buffer.from(seed), user.toBuffer()],
    programId
  );
}

// ─── SPL helpers ──────────────────────────────────────────────────────────────

/** Create a fresh SPL mint.  Returns the mint public key. */
export async function createTestMint(
  provider: AnchorProvider,
  decimals = 6
): Promise<web3.PublicKey> {
  return createMint(
    provider.connection,
    (provider.wallet as anchor.Wallet).payer,
    provider.wallet.publicKey,
    provider.wallet.publicKey,
    decimals
  );
}

/** Get-or-create an associated token account and return its public key. */
export async function getOrCreateAta(
  provider: AnchorProvider,
  mint: web3.PublicKey,
  owner: web3.PublicKey
): Promise<web3.PublicKey> {
  const ata = await getOrCreateAssociatedTokenAccount(
    provider.connection,
    (provider.wallet as anchor.Wallet).payer,
    mint,
    owner
  );
  return ata.address;
}

/** Mint `amount` tokens (in base units) to `destination`. */
export async function mintTokens(
  provider: AnchorProvider,
  mint: web3.PublicKey,
  destination: web3.PublicKey,
  amount: number | bigint
): Promise<void> {
  await mintTo(
    provider.connection,
    (provider.wallet as anchor.Wallet).payer,
    mint,
    destination,
    provider.wallet.publicKey,
    amount
  );
}

/** Return the token balance (as a bigint) for a token account. */
export async function tokenBalance(
  provider: AnchorProvider,
  tokenAccount: web3.PublicKey
): Promise<bigint> {
  const info = await provider.connection.getTokenAccountBalance(tokenAccount);
  return BigInt(info.value.amount);
}

/** Airdrop SOL if balance is low.  Handy for test wallets. */
export async function ensureSolBalance(
  provider: AnchorProvider,
  wallet: web3.PublicKey,
  minLamports = 2_000_000_000
): Promise<void> {
  const bal = await provider.connection.getBalance(wallet);
  if (bal < minLamports) {
    const sig = await provider.connection.requestAirdrop(wallet, minLamports);
    await provider.connection.confirmTransaction(sig);
  }
}

/** Sleep for `ms` milliseconds (useful between account init and assertion). */
export async function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

// ─── Assertion helpers ────────────────────────────────────────────────────────

/** Assert a transaction reverts with an Anchor error code. */
export async function expectAnchorError(
  promise: Promise<unknown>,
  errorCode: number | string
): Promise<void> {
  try {
    await promise;
    throw new Error("Expected transaction to fail but it succeeded");
  } catch (err: any) {
    const msg: string = err?.message ?? String(err);
    const code = typeof errorCode === "number"
      ? errorCode.toString()
      : errorCode;
    if (!msg.includes(code)) {
      throw new Error(
        `Expected error containing "${code}" but got:\n${msg}`
      );
    }
  }
}

// ─── AdapterType enum (mirrors Rust) ─────────────────────────────────────────
export const AdapterType = {
  LendingProtocol: { lendingProtocol: {} },
  LiquidityPool:   { liquidityPool:   {} },
  CreditFund:      { creditFund:      {} },
  InsuranceFund:   { insuranceFund:   {} },
  Custom:          { custom:          {} },
} as const;

// ─── Standard deposit amount for tests ───────────────────────────────────────
/** 100 USDC in base units (6 decimals). */
export const DEPOSIT_100_USDC = 100_000_000n;
/** 1_000 USDC in base units. */
export const DEPOSIT_1000_USDC = 1_000_000_000n;
